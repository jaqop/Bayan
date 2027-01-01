//! Software renderer with a dual text engine — EasyTer's proven design,
//! ported:
//!
//! - rows WITHOUT Arabic (prompts, code, TUIs — most of a terminal's life)
//!   render on a strict grid: ASCII batches into runs pinned at col*cell_w,
//!   and every other glyph (Nerd Font icons, powerline separators, box
//!   drawing, CJK) draws per cell, compressed into its box when wider. Cell
//!   backgrounds and glyphs can never drift apart.
//! - rows WITH Arabic shape as whole lines so cosmic-text applies UAX#9
//!   BiDi (mixed directions, LTR islands): correct text outranks column
//!   fidelity for prose. An RTL paragraph (SCP 2, or auto when the first
//!   strong character is Arabic or another RTL letter) sits on the right
//!   edge of the pane. LTR paragraphs, TUI fields, and the alternate
//!   screen stay on the left.
//!
//! Since M7 the unit of drawing is a PANE (a rect + its own Term): tabs can
//! split into side-by-side or stacked panes, each clipped to its rect.
//! Window-level chrome (tab bar, search bar, Claude badge) draws separately.
//!
//! cosmic-text does shaping/BiDi/fallback; gpu.rs presents the quads.

mod bar;
mod cards;
mod compose;
mod diff;
mod metrics;
mod palette;
mod pane;
mod pointer_map;
mod side;
mod text;

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::Term;
use alacritty_terminal::vte::ansi::{Color as AnsiColor, NamedColor};
use cosmic_text::{
    Align, Attrs, Buffer, Color, Direction, Family, FontSystem, Metrics, Shaping, Style,
    SwashCache, SwashContent, Weight, Wrap,
};
use std::time::Instant;

use crate::bidi_ctl::{base_direction_mark, ParagraphDir};
use crate::gpu::Vertex;
use crate::skin::Skin;

#[path = "render_direction.rs"]
mod direction;

#[path = "render_technical.rs"]
mod technical;

#[path = "render_flow.rs"]
mod flow;

// Bayan's first look is Jonathan Blow's scheme, SAMPLED from two captures of
// his editor rather than recalled. Five colours are measured medians, not
// guesses: background #062626, foreground tan #c2b796, and — the pair that
// carries the scheme — TWO greens. The darker grass green #62cc54 is his
// comment colour; the lighter mint #58d1c0 is strings and types. White
// #eefbfa marks keywords. Everything else is a muted derivation, because the
// original uses almost no other hue and loud fillers would break it.
#[cfg(test)]
pub const BG: (u8, u8, u8) = (0x06, 0x26, 0x26);
/// Measured foreground tan. The renderer reads a theme; tests pin this.
#[cfg(test)]
pub const FG: (u8, u8, u8) = (0xc2, 0xb7, 0x96);
pub const DEFAULT_THEME: &str = "بيان (الأزرق)";

/// ESC, spelled out so a raw byte never sits inside a string literal.
const ESC: char = '\u{1b}';

#[cfg(test)]
const PALETTE: [(u8, u8, u8); 16] = [
    (0x06, 0x26, 0x26), // black — MEASURED background
    (0xc0, 0x50, 0x3f), // red — derived; the reference has no red
    (0x62, 0xcc, 0x54), // green — MEASURED, the darker grass green (comments)
    (0xcb, 0xa6, 0x4f), // yellow — derived, kept off the foreground tan
    (0x4f, 0x8f, 0x95), // blue — derived, deliberately quiet
    (0xa9, 0x7f, 0xb0), // magenta — derived
    (0x58, 0xd1, 0xc0), // cyan — MEASURED, the lighter mint (strings, types)
    (0xc2, 0xb7, 0x96), // white — MEASURED foreground tan
    (0x2d, 0x54, 0x50), // bright black
    (0xd9, 0x71, 0x60), // bright red
    (0x7e, 0xe0, 0x6d), // bright green — the grass green, lifted
    (0xdc, 0xc9, 0x8f), // bright yellow
    (0x74, 0xaf, 0xb4), // bright blue
    (0xc4, 0x9e, 0xd0), // bright magenta
    (0x7f, 0xe4, 0xd5), // bright cyan — the mint, lifted
    (0xee, 0xfb, 0xfa), // bright white — MEASURED
];

// (color resolution lives on Renderer: bg/fg/palette are config-themable)

/// A named built-in theme: bg, fg, and the 16 ANSI colors (EasyTer heritage).
#[derive(Clone, Copy)]
pub struct Theme {
    pub name: &'static str,
    pub bg: (u8, u8, u8),
    pub fg: (u8, u8, u8),
    pub palette: [(u8, u8, u8); 16],
}

impl Theme {
    /// The name to show. Two built-in names are Arabic, and stay so in
    /// config.json; every other language gets a name its readers can read.
    pub fn label(&self) -> &'static str {
        theme_label(self.name)
    }
}

pub fn theme_label(name: &str) -> &str {
    match name {
        _ if crate::lang::get().id() == "ar" => name,
        DEFAULT_THEME => "Bayan Blue",
        "أسود مطلق" => "Pure Black",
        _ => name,
    }
}

const fn rgb(v: u32) -> (u8, u8, u8) {
    ((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// Every theme the settings gallery offers: the built-in table, then whatever
/// plugins contributed. One list, so the tiles drawn, the tile clicked and the
/// theme applied are always the same index into the same order.
pub fn gallery() -> Vec<Theme> {
    let mut v = THEMES.to_vec();
    v.extend(crate::plugins::registry().themes.iter().map(plugin_theme));
    v
}

/// A plugin theme. The &'static name field cannot hold a runtime string;
/// the gallery identifies tiles by index and colour, not by name.
fn plugin_theme(p: &crate::plugins::PluginTheme) -> Theme {
    Theme {
        name: "",
        bg: p.bg,
        fg: p.fg,
        palette: p.palette,
    }
}

fn color_overrides(cfg: &crate::config::UserConfig) -> bool {
    cfg.bg.is_some() || cfg.fg.is_some() || cfg.palette.is_some()
}

fn apply_color_overrides(
    mut colors: crate::theme::Colors,
    cfg: &crate::config::UserConfig,
) -> crate::theme::Colors {
    if let Some(c) = cfg.bg.as_deref().and_then(crate::config::parse_hex) {
        colors.bg = c;
    }
    if let Some(c) = cfg.fg.as_deref().and_then(crate::config::parse_hex) {
        colors.fg = c;
    }
    if let Some(p) = &cfg.palette {
        for (slot, hex) in colors.palette.iter_mut().zip(p.iter()) {
            if let Some(c) = crate::config::parse_hex(hex) {
                *slot = c;
            }
        }
    }
    colors.title_bar_dark = crate::theme::title_bar_dark_for(colors.bg);
    colors
}

/// Colours the user pinned: a named scheme, an unknown scheme name (kept on
/// the default scheme, as before), or any hand-set bg/fg/palette. `None`
/// means the system/dark/light pair is in charge.
fn pinned_colors(cfg: &crate::config::UserConfig) -> Option<crate::theme::Colors> {
    let word = crate::theme::is_mode_word(cfg.theme.as_deref());
    let named = if word {
        None
    } else {
        cfg.theme.as_deref().and_then(theme_by_name)
    };
    let unknown = cfg.theme.is_some() && !word && named.is_none();
    if named.is_none() && !unknown && !color_overrides(cfg) {
        return None;
    }
    let base = if let Some(t) = named {
        crate::theme::Colors::from_parts(t.bg, t.fg, t.palette)
    } else if unknown {
        let t = theme_by_name(DEFAULT_THEME).expect("built-in default theme");
        crate::theme::Colors::from_parts(t.bg, t.fg, t.palette)
    } else {
        crate::theme::pair(
            crate::theme::choice_of(cfg.theme.as_deref()),
            cfg.system_apps_light,
        )
    };
    Some(apply_color_overrides(base, cfg))
}

/// True when a Windows theme change may replace the colours and the caption.
pub fn follows_system_theme(cfg: &crate::config::UserConfig) -> bool {
    crate::theme::choice_of(cfg.theme.as_deref()) == crate::theme::ThemeChoice::System
        && pinned_colors(cfg).is_none()
}

/// bg/fg/palette the renderer should show for this config, including the
/// Windows sample in `system_apps_light` when the user is following it.
pub fn resolved_colors(cfg: &crate::config::UserConfig) -> crate::theme::Colors {
    pinned_colors(cfg).unwrap_or_else(|| {
        crate::theme::pair(
            crate::theme::choice_of(cfg.theme.as_deref()),
            cfg.system_apps_light,
        )
    })
}

/// A theme by name (used to resolve the config's `theme` field). Built-ins
/// win; a plugin theme is consulted only if no built-in matches, so a plugin
/// can add but never silently replace a shipped theme.
pub fn theme_by_name(name: &str) -> Option<Theme> {
    let builtin = THEMES.iter().find(|t| t.name == name).copied();
    builtin.or_else(|| crate::plugins::theme_by_name(name).map(plugin_theme))
}

/// The theme presets the settings panel cycles through.
pub const THEMES: &[Theme] = &[
    // Jonathan Blow's editor scheme, known as Naysayer. Its signature is tan
    // text on dark petrol with very few hues: green 0x44b340 (comments),
    // teal 0x2ec09c (strings), 0x8cde94 (types), 0x7ad0c6 (numbers). The
    // remaining ANSI slots are filled with muted neighbours rather than the
    // usual saturated set, so the restraint of the original survives.
    Theme {
        name: "Jonathan Blow",
        bg: rgb(0x062626),
        fg: rgb(0xc2b796),
        palette: [
            rgb(0x062626),
            rgb(0xc0503f),
            rgb(0x62cc54),
            rgb(0xcba64f),
            rgb(0x4f8f95),
            rgb(0xa97fb0),
            rgb(0x58d1c0),
            rgb(0xc2b796),
            rgb(0x2d5450),
            rgb(0xd97160),
            rgb(0x7ee06d),
            rgb(0xdcc98f),
            rgb(0x74afb4),
            rgb(0xc49ed0),
            rgb(0x7fe4d5),
            rgb(0xeefbfa),
        ],
    },
    Theme {
        name: "بيان (الأزرق)",
        bg: rgb(0x141517),
        fg: rgb(0xe6edf3),
        palette: [
            rgb(0x141517),
            rgb(0xff6b6b),
            rgb(0x7ee787),
            rgb(0xe3b341),
            rgb(0x6ca0f6),
            rgb(0xd2a8ff),
            rgb(0x56d4dd),
            rgb(0xe6edf3),
            rgb(0x6e7681),
            rgb(0xff8a8a),
            rgb(0xa2f5b0),
            rgb(0xf2cc60),
            rgb(0x8db4f8),
            rgb(0xe0c1ff),
            rgb(0x7ee0e6),
            rgb(0xffffff),
        ],
    },
    Theme {
        name: "أسود مطلق",
        bg: rgb(0x000000),
        fg: rgb(0xd0d0d0),
        palette: [
            rgb(0x000000),
            rgb(0xff5555),
            rgb(0x50fa7b),
            rgb(0xf1fa8c),
            rgb(0x6ca0f6),
            rgb(0xff79c6),
            rgb(0x8be9fd),
            rgb(0xd0d0d0),
            rgb(0x555555),
            rgb(0xff6e6e),
            rgb(0x69ff94),
            rgb(0xffffa5),
            rgb(0x8db4f8),
            rgb(0xff92df),
            rgb(0xa4ffff),
            rgb(0xffffff),
        ],
    },
    Theme {
        name: "Dracula",
        bg: rgb(0x282a36),
        fg: rgb(0xf8f8f2),
        palette: [
            rgb(0x21222c),
            rgb(0xff5555),
            rgb(0x50fa7b),
            rgb(0xf1fa8c),
            rgb(0xbd93f9),
            rgb(0xff79c6),
            rgb(0x8be9fd),
            rgb(0xf8f8f2),
            rgb(0x6272a4),
            rgb(0xff6e6e),
            rgb(0x69ff94),
            rgb(0xffffa5),
            rgb(0xd6acff),
            rgb(0xff92df),
            rgb(0xa4ffff),
            rgb(0xffffff),
        ],
    },
    Theme {
        name: "Gruvbox",
        bg: rgb(0x282828),
        fg: rgb(0xebdbb2),
        palette: [
            rgb(0x282828),
            rgb(0xcc241d),
            rgb(0x98971a),
            rgb(0xd79921),
            rgb(0x458588),
            rgb(0xb16286),
            rgb(0x689d6a),
            rgb(0xa89984),
            rgb(0x928374),
            rgb(0xfb4934),
            rgb(0xb8bb26),
            rgb(0xfabd2f),
            rgb(0x83a598),
            rgb(0xd3869b),
            rgb(0x8ec07c),
            rgb(0xebdbb2),
        ],
    },
    Theme {
        name: "Nord",
        bg: rgb(0x2e3440),
        fg: rgb(0xd8dee9),
        palette: [
            rgb(0x3b4252),
            rgb(0xbf616a),
            rgb(0xa3be8c),
            rgb(0xebcb8b),
            rgb(0x81a1c1),
            rgb(0xb48ead),
            rgb(0x88c0d0),
            rgb(0xe5e9f0),
            rgb(0x4c566a),
            rgb(0xbf616a),
            rgb(0xa3be8c),
            rgb(0xebcb8b),
            rgb(0x81a1c1),
            rgb(0xb48ead),
            rgb(0x8fbcbb),
            rgb(0xeceff4),
        ],
    },
    Theme {
        name: "Solarized",
        bg: rgb(0x002b36),
        fg: rgb(0x93a1a1),
        palette: [
            rgb(0x073642),
            rgb(0xdc322f),
            rgb(0x859900),
            rgb(0xb58900),
            rgb(0x268bd2),
            rgb(0xd33682),
            rgb(0x2aa198),
            rgb(0xeee8d5),
            rgb(0x586e75),
            rgb(0xcb4b16),
            rgb(0x859900),
            rgb(0x657b83),
            rgb(0x839496),
            rgb(0x6c71c4),
            rgb(0x93a1a1),
            rgb(0xfdf6e3),
        ],
    },
    Theme {
        name: "Tokyo Night",
        bg: rgb(0x1a1b26),
        fg: rgb(0xc0caf5),
        palette: [
            rgb(0x15161e),
            rgb(0xf7768e),
            rgb(0x9ece6a),
            rgb(0xe0af68),
            rgb(0x7aa2f7),
            rgb(0xbb9af7),
            rgb(0x7dcfff),
            rgb(0xa9b1d6),
            rgb(0x414868),
            rgb(0xf7768e),
            rgb(0x9ece6a),
            rgb(0xe0af68),
            rgb(0x7aa2f7),
            rgb(0xbb9af7),
            rgb(0x7dcfff),
            rgb(0xc0caf5),
        ],
    },
    // From the iTerm2-Color-Schemes collection (MIT), as published there.
    Theme {
        name: "Catppuccin Mocha",
        bg: rgb(0x1e1e2e),
        fg: rgb(0xcdd6f4),
        palette: [
            rgb(0x45475a),
            rgb(0xf38ba8),
            rgb(0xa6e3a1),
            rgb(0xf9e2af),
            rgb(0x89b4fa),
            rgb(0xf5c2e7),
            rgb(0x94e2d5),
            rgb(0xbac2de),
            rgb(0x585b70),
            rgb(0xf7aec2),
            rgb(0xc2ecbf),
            rgb(0xfcd682),
            rgb(0xaeccfc),
            rgb(0xf398da),
            rgb(0xb1eae1),
            rgb(0xa6adc8),
        ],
    },
    Theme {
        name: "Catppuccin Latte",
        bg: rgb(0xeff1f5),
        fg: rgb(0x4c4f69),
        palette: [
            rgb(0xbcc0cc),
            rgb(0xd20f39),
            rgb(0x40a02b),
            rgb(0xdf8e1d),
            rgb(0x1e66f5),
            rgb(0xea76cb),
            rgb(0x179299),
            rgb(0x5c5f77),
            rgb(0xacb0be),
            rgb(0xe7103f),
            rgb(0x46b02f),
            rgb(0xe49931),
            rgb(0x3878f6),
            rgb(0xef95d7),
            rgb(0x19a1a8),
            rgb(0x6c6f85),
        ],
    },
    Theme {
        name: "Rosé Pine",
        bg: rgb(0x191724),
        fg: rgb(0xe0def4),
        palette: [
            rgb(0x26233a),
            rgb(0xeb6f92),
            rgb(0x31748f),
            rgb(0xf6c177),
            rgb(0x9ccfd8),
            rgb(0xc4a7e7),
            rgb(0xebbcba),
            rgb(0xe0def4),
            rgb(0x6e6a86),
            rgb(0xeb6f92),
            rgb(0x31748f),
            rgb(0xf6c177),
            rgb(0x9ccfd8),
            rgb(0xc4a7e7),
            rgb(0xebbcba),
            rgb(0xe0def4),
        ],
    },
    Theme {
        name: "Rosé Pine Dawn",
        bg: rgb(0xfaf4ed),
        fg: rgb(0x575279),
        palette: [
            rgb(0xf2e9e1),
            rgb(0xb4637a),
            rgb(0x286983),
            rgb(0xea9d34),
            rgb(0x56949f),
            rgb(0x907aa9),
            rgb(0xd7827e),
            rgb(0x575279),
            rgb(0x9893a5),
            rgb(0xb4637a),
            rgb(0x286983),
            rgb(0xea9d34),
            rgb(0x56949f),
            rgb(0x907aa9),
            rgb(0xd7827e),
            rgb(0x575279),
        ],
    },
    Theme {
        name: "Kanagawa",
        bg: rgb(0x1f1f28),
        fg: rgb(0xdcd7ba),
        palette: [
            rgb(0x090618),
            rgb(0xc34043),
            rgb(0x76946a),
            rgb(0xc0a36e),
            rgb(0x7e9cd8),
            rgb(0x957fb8),
            rgb(0x6a9589),
            rgb(0xc8c093),
            rgb(0x727169),
            rgb(0xe82424),
            rgb(0x98bb6c),
            rgb(0xe6c384),
            rgb(0x7fb4ca),
            rgb(0x938aa9),
            rgb(0x7aa89f),
            rgb(0xdcd7ba),
        ],
    },
    Theme {
        name: "Everforest",
        bg: rgb(0x232a2e),
        fg: rgb(0xd3c6aa),
        palette: [
            rgb(0x7a8478),
            rgb(0xe67e80),
            rgb(0xa7c080),
            rgb(0xdbbc7f),
            rgb(0x7fbbb3),
            rgb(0xd699b6),
            rgb(0x83c092),
            rgb(0xf2efdf),
            rgb(0xa6b0a0),
            rgb(0xf85552),
            rgb(0x8da101),
            rgb(0xdfa000),
            rgb(0x3a94c5),
            rgb(0xdf69ba),
            rgb(0x35a77c),
            rgb(0xfffbef),
        ],
    },
    Theme {
        name: "One Dark",
        bg: rgb(0x21252b),
        fg: rgb(0xabb2bf),
        palette: [
            rgb(0x21252b),
            rgb(0xe06c75),
            rgb(0x98c379),
            rgb(0xe5c07b),
            rgb(0x61afef),
            rgb(0xc678dd),
            rgb(0x56b6c2),
            rgb(0xabb2bf),
            rgb(0x767676),
            rgb(0xe06c75),
            rgb(0x98c379),
            rgb(0xe5c07b),
            rgb(0x61afef),
            rgb(0xc678dd),
            rgb(0x56b6c2),
            rgb(0xabb2bf),
        ],
    },
    Theme {
        name: "One Light",
        bg: rgb(0xfafafa),
        fg: rgb(0x383a42),
        palette: [
            rgb(0x000000),
            rgb(0xde3e35),
            rgb(0x3f953a),
            rgb(0xd2b67c),
            rgb(0x2f5af3),
            rgb(0x950095),
            rgb(0x0184bc),
            rgb(0xbbbbbb),
            rgb(0x000000),
            rgb(0xde3e35),
            rgb(0x3f953a),
            rgb(0xd2b67c),
            rgb(0x2f5af3),
            rgb(0xa00095),
            rgb(0x0184bc),
            rgb(0xffffff),
        ],
    },
    Theme {
        name: "GitHub Dark",
        bg: rgb(0x0d1117),
        fg: rgb(0xf0f6fc),
        palette: [
            rgb(0x2f3742),
            rgb(0xff7b72),
            rgb(0x3fb950),
            rgb(0xd29922),
            rgb(0x58a6ff),
            rgb(0xbe8fff),
            rgb(0x39c5cf),
            rgb(0xf0f6fc),
            rgb(0x656c76),
            rgb(0xffa198),
            rgb(0x56d364),
            rgb(0xe3b341),
            rgb(0x79c0ff),
            rgb(0xd2a8ff),
            rgb(0x56d4dd),
            rgb(0xffffff),
        ],
    },
    Theme {
        name: "GitHub Light",
        bg: rgb(0xffffff),
        fg: rgb(0x1f2328),
        palette: [
            rgb(0x1f2328),
            rgb(0xcf222e),
            rgb(0x116329),
            rgb(0x4d2d00),
            rgb(0x0969da),
            rgb(0x8250df),
            rgb(0x1b7c83),
            rgb(0x59636e),
            rgb(0x393f46),
            rgb(0xa40e26),
            rgb(0x1a7f37),
            rgb(0x633c01),
            rgb(0x218bff),
            rgb(0xa475f9),
            rgb(0x3192aa),
            rgb(0x818b98),
        ],
    },
    Theme {
        name: "Monokai Pro",
        bg: rgb(0x2d2a2e),
        fg: rgb(0xfcfcfa),
        palette: [
            rgb(0x2d2a2e),
            rgb(0xff6188),
            rgb(0xa9dc76),
            rgb(0xffd866),
            rgb(0xfc9867),
            rgb(0xab9df2),
            rgb(0x78dce8),
            rgb(0xfcfcfa),
            rgb(0x727072),
            rgb(0xff6188),
            rgb(0xa9dc76),
            rgb(0xffd866),
            rgb(0xfc9867),
            rgb(0xab9df2),
            rgb(0x78dce8),
            rgb(0xfcfcfa),
        ],
    },
    Theme {
        name: "Ayu Mirage",
        bg: rgb(0x1f2430),
        fg: rgb(0xcccac2),
        palette: [
            rgb(0x171b24),
            rgb(0xed8274),
            rgb(0x87d96c),
            rgb(0xfacc6e),
            rgb(0x6dcbfa),
            rgb(0xdabafa),
            rgb(0x90e1c6),
            rgb(0xc7c7c7),
            rgb(0x686868),
            rgb(0xf28779),
            rgb(0xd5ff80),
            rgb(0xffd173),
            rgb(0x73d0ff),
            rgb(0xdfbfff),
            rgb(0x95e6cb),
            rgb(0xffffff),
        ],
    },
    Theme {
        name: "Night Owl",
        bg: rgb(0x011627),
        fg: rgb(0xd6deeb),
        palette: [
            rgb(0x011627),
            rgb(0xef5350),
            rgb(0x22da6e),
            rgb(0xaddb67),
            rgb(0x82aaff),
            rgb(0xc792ea),
            rgb(0x21c7a8),
            rgb(0xffffff),
            rgb(0x575656),
            rgb(0xef5350),
            rgb(0x22da6e),
            rgb(0xffeb95),
            rgb(0x82aaff),
            rgb(0xc792ea),
            rgb(0x7fdbca),
            rgb(0xffffff),
        ],
    },
    Theme {
        name: "Iceberg",
        bg: rgb(0x161821),
        fg: rgb(0xc6c8d1),
        palette: [
            rgb(0x1e2132),
            rgb(0xe27878),
            rgb(0xb4be82),
            rgb(0xe2a478),
            rgb(0x84a0c6),
            rgb(0xa093c7),
            rgb(0x89b8c2),
            rgb(0xc6c8d1),
            rgb(0x6b7089),
            rgb(0xe98989),
            rgb(0xc0ca8e),
            rgb(0xe9b189),
            rgb(0x91acd1),
            rgb(0xada0d3),
            rgb(0x95c4ce),
            rgb(0xd2d4de),
        ],
    },
    Theme {
        name: "Solarized Light",
        bg: rgb(0xfdf6e3),
        fg: rgb(0x657b83),
        palette: [
            rgb(0x073642),
            rgb(0xdc322f),
            rgb(0x859900),
            rgb(0xb58900),
            rgb(0x268bd2),
            rgb(0xd33682),
            rgb(0x2aa198),
            rgb(0xbbb5a2),
            rgb(0x002b36),
            rgb(0xcb4b16),
            rgb(0x586e75),
            rgb(0x657b83),
            rgb(0x839496),
            rgb(0x6c71c4),
            rgb(0x93a1a1),
            rgb(0xfdf6e3),
        ],
    },
    Theme {
        name: "Gruvbox Light",
        bg: rgb(0xfbf1c7),
        fg: rgb(0x3c3836),
        palette: [
            rgb(0xfbf1c7),
            rgb(0xcc241d),
            rgb(0x98971a),
            rgb(0xd79921),
            rgb(0x458588),
            rgb(0xb16286),
            rgb(0x689d6a),
            rgb(0x7c6f64),
            rgb(0x928374),
            rgb(0x9d0006),
            rgb(0x79740e),
            rgb(0xb57614),
            rgb(0x076678),
            rgb(0x8f3f71),
            rgb(0x427b58),
            rgb(0x3c3836),
        ],
    },
];

/// Arabic counted-noun agreement for lines (see the note on the caller).
fn arabic_lines(n: usize) -> String {
    match n {
        1 => "سطراً واحداً".to_string(),
        2 => "سطرين".to_string(),
        3..=10 => format!("{n} أسطر"),
        _ => format!("{n} سطراً"),
    }
}

/// "1 line", "3 lines": the English counted noun.
fn english_count(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// Same rule, for characters.
fn arabic_chars(n: usize) -> String {
    match n {
        1 => "حرفاً واحداً".to_string(),
        2 => "حرفين".to_string(),
        3..=10 => format!("{n} أحرف"),
        _ => format!("{n} حرفاً"),
    }
}

/// Columns the branch beside a prompt may take.
const MAX_BRANCH: usize = 32;

/// SGR 2 (faint): two thirds of each channel. Widened before the multiply —
/// `u8 * 2` overflows for any channel above 127, which is most foregrounds.
/// Text that is offered, not typed: half way to the background, so it reads as
/// fainter on a light theme too, where [`dim`] would make it darker.
fn faded(fg: (u8, u8, u8), bg: (u8, u8, u8)) -> (u8, u8, u8) {
    let mix = |a: u8, b: u8| ((a as u16 * 9 + b as u16 * 11) / 20) as u8;
    (mix(fg.0, bg.0), mix(fg.1, bg.1), mix(fg.2, bg.2))
}

fn dim((r, g, b): (u8, u8, u8)) -> (u8, u8, u8) {
    let f = |c: u8| (c as u16 * 2 / 3) as u8;
    (f(r), f(g), f(b))
}

/// Bold-as-bright: lift a normal colour to its bright palette equivalent.
/// Named normal colours and indexed 0..=7 map up; bright colours, true
/// colour and the special foreground/background slots are left alone.
fn brightened(color: AnsiColor) -> AnsiColor {
    use NamedColor::*;
    match color {
        AnsiColor::Named(n) => AnsiColor::Named(match n {
            Black => BrightBlack,
            Red => BrightRed,
            Green => BrightGreen,
            Yellow => BrightYellow,
            Blue => BrightBlue,
            Magenta => BrightMagenta,
            Cyan => BrightCyan,
            White => BrightWhite,
            other => other,
        }),
        AnsiColor::Indexed(i) if i < 8 => AnsiColor::Indexed(i + 8),
        other => other,
    }
}

/// How many cells a name takes: a Chinese letter is as wide as two others.
fn cells_of(text: &str) -> usize {
    unicode_width::UnicodeWidthStr::width(text)
}

/// Straight-alpha color for the quad batch.
fn c4((r, g, b): (u8, u8, u8), a: u8) -> [f32; 4] {
    [
        r as f32 / 255.0,
        g as f32 / 255.0,
        b as f32 / 255.0,
        a as f32 / 255.0,
    ]
}

pub const ATLAS_SIZE: u32 = 2048;
/// The widest values the settings steppers show, at the limits config.rs
/// clamps them to: percentages, the contrast ratio, counts.
const STEPPER_WIDEST: [&str; 3] = ["400%", "7.0:1", "900"];
const COUNT_WIDEST: &str = "1000000";

/// uv of the white texel block at the atlas origin: solid quads sample it.
const WHITE_UV: f32 = 1.0 / ATLAS_SIZE as f32;

/// Emit one quad clipped to `clip` (uv adjusted proportionally): a pane's
/// content can never bleed into a neighbouring pane. `layer` is the atlas page.
#[allow(clippy::too_many_arguments)]
fn push_quad(
    out: &mut Vec<Vertex>,
    clip: Rect,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    layer: u32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    color: [f32; 4],
) {
    if w <= 0.0 || h <= 0.0 || color[3] <= 0.0 {
        return;
    }
    let (cx, cy, cw, ch) = clip;
    let (cx0, cy0) = (cx as f32, cy as f32);
    let (cx1, cy1) = ((cx + cw) as f32, (cy + ch) as f32);
    let (x1, y1) = (x + w, y + h);
    let (nx0, ny0) = (x.max(cx0), y.max(cy0));
    let (nx1, ny1) = (x1.min(cx1), y1.min(cy1));
    if nx0 >= nx1 || ny0 >= ny1 {
        return;
    }
    let du = (u1 - u0) / w;
    let dv = (v1 - v0) / h;
    let (mu0, mv0) = (u0 + (nx0 - x) * du, v0 + (ny0 - y) * dv);
    let (mu1, mv1) = (u1 - (x1 - nx1) * du, v1 - (y1 - ny1) * dv);
    let lf = layer as f32;
    let v = |px: f32, py: f32, u: f32, vv: f32| Vertex {
        pos: [px, py],
        uv: [u, vv],
        layer: lf,
        color,
    };
    out.extend_from_slice(&[
        v(nx0, ny0, mu0, mv0),
        v(nx1, ny0, mu1, mv0),
        v(nx0, ny1, mu0, mv1),
        v(nx1, ny0, mu1, mv0),
        v(nx1, ny1, mu1, mv1),
        v(nx0, ny1, mu0, mv1),
    ]);
}

/// One inline image, clipped to its pane. `verts` is empty when the image
/// sits fully outside the clip. The GPU samples `rgba` with these uvs.
pub struct ImageSprite {
    pub cookie: u64,
    pub width: u32,
    pub height: u32,
    pub rgba: std::sync::Arc<[u8]>,
    pub verts: Vec<Vertex>,
}

/// Quads for `snaps`, in pane pixels. `screen_top` is the absolute line of
/// viewport row 0 when the view is not scrolled; `display_offset` moves
/// history down into the pane, and `scroll_px` is smooth scroll's sub-line
/// shift on top of it. The quad is clipped to `clip`.
///
/// Texture coordinates run left to right, so an RTL paragraph does not
/// reverse the pixels. On an RTL row the quad is anchored under the *visual*
/// caret: the logical column is mirrored through the row width, so the image
/// sits where the cursor actually draws (Phase A2). `rtl_of` reports whether
/// an absolute line is an RTL paragraph; `pane_cols` is the row width.
#[allow(clippy::too_many_arguments)]
pub fn image_sprites(
    clip: Rect,
    cell_w: f32,
    cell_h: f32,
    screen_top: u64,
    display_offset: u64,
    scroll_px: i32,
    snaps: &[crate::images::ImageSnap],
    pane_cols: usize,
    rtl_of: &dyn Fn(u64) -> bool,
) -> Vec<ImageSprite> {
    if !(cell_w > 0.0 && cell_h > 0.0) {
        return Vec::new();
    }
    let mut sprites = Vec::new();
    for snap in snaps {
        if snap.cols == 0 || snap.rows == 0 || snap.width == 0 || snap.height == 0 {
            continue;
        }
        let vrow = snap.line as i64 - screen_top as i64 + display_offset as i64;
        let col = if rtl_of(snap.line) {
            pane_cols.saturating_sub(snap.col + snap.cols)
        } else {
            snap.col
        };
        let x = clip.0 as f32 + col as f32 * cell_w;
        let y = clip.1 as f32 + vrow as f32 * cell_h + scroll_px.max(0) as f32;
        let w = snap.shown.0 * cell_w;
        let h = snap.shown.1 * cell_h;
        let mut verts = Vec::new();
        push_quad(
            &mut verts,
            clip,
            x,
            y,
            w,
            h,
            0,
            0.0,
            0.0,
            1.0,
            1.0,
            [1.0, 1.0, 1.0, 1.0],
        );
        // An off-screen image is still sent, with no verts: the GPU keeps
        // its texture while the store holds it, so scrolling back is free.
        sprites.push(ImageSprite {
            cookie: snap.cookie,
            width: snap.width,
            height: snap.height,
            rgba: std::sync::Arc::clone(&snap.rgba),
            verts,
        });
    }
    sprites
}

/// Solid rect (samples the white texel on page 0).
fn push_rect(out: &mut Vec<Vertex>, clip: Rect, x: i32, y: i32, w: i32, h: i32, color: [f32; 4]) {
    push_quad(
        out, clip, x as f32, y as f32, w as f32, h as f32, 0, WHITE_UV, WHITE_UV, WHITE_UV,
        WHITE_UV, color,
    );
}

/// The key of a filled circle in `Atlas::drawn`. No cell holds a NUL.
const DISC: char = '\0';
/// What is left around that circle in its square: its quarters round the
/// corners of something already painted.
const NOTCH: char = '\u{1}';

/// A circle in the atlas. Its quarters round the corners of a rect.
#[derive(Clone, Copy)]
struct Disc {
    r: i32,
    entry: Option<GlyphEntry>,
}

impl Disc {
    /// A rect with rounded corners, the top two only when `bottom` is false.
    /// The pieces never overlap, so a translucent colour stays even. With no
    /// room for the corners they stay square.
    fn fill(
        &self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        (x, y, w, h): Rect,
        bottom: bool,
        color: [f32; 4],
    ) {
        let r = self.r;
        let Some(e) = self.entry.filter(|_| 2 * r <= w && 2 * r <= h) else {
            push_rect(out, clip, x, y, w, h, color);
            return;
        };
        let foot = if bottom { r } else { 0 };
        push_rect(out, clip, x + r, y, w - 2 * r, r, color);
        push_rect(out, clip, x, y + r, w, h - r - foot, color);
        push_rect(out, clip, x + r, y + h - foot, w - 2 * r, foot, color);
        let (um, vm) = ((e.u0 + e.u1) / 2.0, (e.v0 + e.v1) / 2.0);
        for (right, low) in [(false, false), (true, false), (false, true), (true, true)] {
            if low && !bottom {
                break;
            }
            let (cx, u0, u1) = if right {
                (x + w - r, um, e.u1)
            } else {
                (x, e.u0, um)
            };
            let (cy, v0, v1) = if low {
                (y + h - r, vm, e.v1)
            } else {
                (y, e.v0, vm)
            };
            let (cx, cy, side) = (cx as f32, cy as f32, r as f32);
            push_quad(
                out, clip, cx, cy, side, side, e.layer, u0, v0, u1, v1, color,
            );
        }
    }
}

/// Coverage of a circle that fills a `d` by `d` square, 16 samples a pixel:
/// its four quarters are the corners of every rounded card.
fn disc_mask(d: u32) -> Vec<u8> {
    let r = d as f32 / 2.0;
    let at = |i: u32| (i as f32 + 0.5) / 4.0 - r;
    (0..d * d)
        .map(|i| {
            let (x, y) = (i % d * 4, i / d * 4);
            let inside = (0..16)
                .filter(|s| at(x + s % 4).hypot(at(y + s / 4)) <= r)
                .count();
            (inside * 255 / 16) as u8
        })
        .collect()
}

/// Rows a new atlas page holds: 1 MB. A page doubles as it fills, up to
/// ATLAS_SIZE. Ordinary use fills a small part of one.
const FIRST_ROWS: u32 = 128;
const ROW_BYTES: usize = ATLAS_SIZE as usize * 4;

/// Hard ceiling on atlas pages (each at most ATLAS_SIZE² RGBA = 16MB). Reached
/// only after ~tens of thousands of distinct glyphs — then, and only then,
/// the oldest content resets. In practice a session never exceeds 1-2 pages.
pub const MAX_PAGES: u32 = 8;

/// One rasterized glyph's slot in the atlas: which page, and its uv rect.
#[derive(Clone, Copy)]
struct GlyphEntry {
    layer: u32,
    u0: f32,
    v0: f32,
    u1: f32,
    v1: f32,
    w: u32,
    h: u32,
    left: i32,
    top: i32,
    is_color: bool,
}

/// Pixels of one atlas page: `x0..x1`, `y0..y1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasRect {
    pub x0: u32,
    pub y0: u32,
    pub x1: u32,
    pub y1: u32,
}

impl AtlasRect {
    const PAGE: Self = Self {
        x0: 0,
        y0: 0,
        x1: ATLAS_SIZE,
        y1: ATLAS_SIZE,
    };

    fn union(self, other: Self) -> Self {
        Self {
            x0: self.x0.min(other.x0),
            y0: self.y0.min(other.y0),
            x1: self.x1.max(other.x1),
            y1: self.y1.max(other.y1),
        }
    }
}

fn empty_page(rows: u32) -> Vec<u8> {
    vec![0; rows as usize * ROW_BYTES]
}

/// CPU-side glyph atlas: a stack of shelf-packed RGBA pages that GROWS a new
/// page when the current one fills, instead of wiping everything (M10's
/// reset-loses-all became a visible flash with big fonts + emoji + Arabic).
pub struct Atlas {
    /// Each holds the rows in use, not the whole page. See [`FIRST_ROWS`].
    pub pages: Vec<Vec<u8>>,
    /// The part of each CPU page the GPU has not seen, cleared only after the
    /// GPU sync. A page is 16 MB and a glyph is a few hundred bytes, so a new
    /// letter must not send the page.
    dirty: Vec<Option<AtlasRect>>,
    /// Counts every change to a page, for a reader that leaves `dirty` alone.
    pub changes: u64,
    /// bumps on the wholesale reset at MAX_PAGES — one healing redraw
    pub generation: u32,
    map: FastMap<cosmic_text::CacheKey, Option<GlyphEntry>>,
    /// Characters drawn to the cell (`boxdraw`), by cell size.
    drawn: FastMap<(char, u32, u32, u32), GlyphEntry>,
    cur: u32, // page currently being filled
    shelf_x: u32,
    shelf_y: u32,
    shelf_h: u32,
}

impl Atlas {
    /// What to sync, page by page. Recreating the GPU texture also needs the
    /// clean pages, and every page whole.
    pub fn uploads(&self, recreated: bool) -> impl Iterator<Item = (u32, &[u8], AtlasRect)> {
        self.pages
            .iter()
            .zip(&self.dirty)
            .enumerate()
            .filter_map(move |(i, (page, dirty))| {
                let rect = if recreated {
                    Some(AtlasRect::PAGE)
                } else {
                    *dirty
                };
                rect.map(|mut rect| {
                    // the texture's rows below are zero, as they are here
                    rect.y1 = rect.y1.min((page.len() / ROW_BYTES) as u32);
                    (i as u32, page.as_slice(), rect)
                })
            })
    }

    pub fn uploaded(&mut self) {
        self.dirty.fill(None);
    }

    fn new() -> Self {
        let mut a = Atlas {
            pages: vec![empty_page(FIRST_ROWS)],
            dirty: vec![None],
            changes: 0,
            generation: 0,
            map: FastMap::default(),
            drawn: FastMap::default(),
            cur: 0,
            shelf_x: 4,
            shelf_y: 0,
            shelf_h: 4,
        };
        a.write_white_texel();
        a
    }

    /// The white texel lives at (0,0) of page 0 — solid quads sample it.
    fn write_white_texel(&mut self) {
        for y in 0..3u32 {
            for x in 0..3u32 {
                let i = ((y * ATLAS_SIZE + x) * 4) as usize;
                self.pages[0][i..i + 4].copy_from_slice(&[255; 4]);
            }
        }
        self.mark_dirty(0, 0, 0, 3, 3);
    }

    fn mark_dirty(&mut self, page: u32, x: u32, y: u32, w: u32, h: u32) {
        let rect = AtlasRect {
            x0: x,
            y0: y,
            x1: x + w,
            y1: y + h,
        };
        self.changes += 1;
        let dirty = &mut self.dirty[page as usize];
        *dirty = Some(dirty.map_or(rect, |before| before.union(rect)));
    }

    /// Reserve a w×h slot, opening a new page (or resetting at the cap).
    /// Returns (layer, x, y).
    fn alloc(&mut self, w: u32, h: u32) -> Option<(u32, u32, u32)> {
        let pad = 1;
        if w + pad > ATLAS_SIZE || h + pad > ATLAS_SIZE {
            return None; // a single glyph larger than a whole page
        }
        loop {
            if self.shelf_x + w + pad > ATLAS_SIZE {
                self.shelf_y += self.shelf_h + pad;
                self.shelf_x = 0;
                self.shelf_h = 0;
            }
            if self.shelf_y + h + pad <= ATLAS_SIZE {
                break;
            }
            // this page is full: grow a new one (no loss), or reset at the cap
            if self.cur + 1 < self.pages.len() as u32 {
                // After a reset all existing pages are empty and reusable.
                self.cur += 1;
            } else if (self.pages.len() as u32) < MAX_PAGES {
                self.pages.push(empty_page(FIRST_ROWS));
                self.dirty.push(None);
                self.cur = self.pages.len() as u32 - 1;
            } else {
                self.map.clear();
                self.drawn.clear();
                for p in &mut self.pages {
                    p.fill(0);
                }
                self.dirty.fill(Some(AtlasRect::PAGE));
                self.cur = 0;
                self.write_white_texel();
                self.generation = self.generation.wrapping_add(1);
            }
            // Page 0 always reserves the solid-quad sample, including after
            // a reset. Recheck the slot: a near-page-sized glyph may only fit
            // on the next page once this reserved shelf has been skipped.
            self.shelf_x = if self.cur == 0 { 4 } else { 0 };
            self.shelf_y = 0;
            self.shelf_h = if self.cur == 0 { 4 } else { 0 };
        }
        let pos = (self.cur, self.shelf_x, self.shelf_y);
        let page = &mut self.pages[self.cur as usize];
        let rows = self.shelf_y + h;
        if page.len() < rows as usize * ROW_BYTES {
            // a fresh allocation, not `resize`: rows nobody wrote to yet stay
            // untouched memory
            let mut grown = empty_page(rows.next_power_of_two().min(ATLAS_SIZE));
            grown[..page.len()].copy_from_slice(page);
            *page = grown;
        }
        self.shelf_x += w + pad;
        self.shelf_h = self.shelf_h.max(h);
        self.mark_dirty(pos.0, pos.1, pos.2, w, h);
        Some(pos)
    }

    /// The slot of a character `boxdraw` makes for a `w` by `h` cell.
    fn drawn(&mut self, c: char, w: u32, h: u32, thin: u32) -> Option<GlyphEntry> {
        if let Some(e) = self.drawn.get(&(c, w, h, thin)) {
            return Some(*e);
        }
        let mask = match c {
            DISC => disc_mask(w),
            NOTCH => disc_mask(w).into_iter().map(|a| 255 - a).collect(),
            _ => crate::boxdraw::mask(c, w, h, thin)?,
        };
        let (layer, ax, ay) = self.alloc(w, h)?;
        let page = &mut self.pages[layer as usize];
        for (row, line) in (ay..).zip(mask.chunks(w as usize)) {
            let dst = ((row * ATLAS_SIZE + ax) * 4) as usize;
            for (texel, &a) in page[dst..].as_chunks_mut::<4>().0.iter_mut().zip(line) {
                texel.copy_from_slice(&[255, 255, 255, a]);
            }
        }
        let s = ATLAS_SIZE as f32;
        let entry = GlyphEntry {
            layer,
            u0: ax as f32 / s,
            v0: ay as f32 / s,
            u1: (ax + w) as f32 / s,
            v1: (ay + h) as f32 / s,
            w,
            h,
            left: 0,
            top: 0,
            is_color: false,
        };
        self.drawn.insert((c, w, h, thin), entry);
        Some(entry)
    }

    /// Get-or-rasterize a glyph (None = zero-size, e.g. spaces).
    fn entry(
        &mut self,
        fs: &mut FontSystem,
        swash: &mut SwashCache,
        key: cosmic_text::CacheKey,
    ) -> Option<GlyphEntry> {
        if let Some(e) = self.map.get(&key) {
            return *e;
        }
        let entry = swash.get_image_uncached(fs, key).and_then(|img| {
            let (w, h) = (img.placement.width, img.placement.height);
            if w == 0 || h == 0 {
                return None;
            }
            let (layer, ax, ay) = self.alloc(w, h)?;
            let is_color = matches!(img.content, SwashContent::Color);
            let page = &mut self.pages[layer as usize];
            for row in 0..h {
                for col in 0..w {
                    let dst = (((ay + row) * ATLAS_SIZE + ax + col) * 4) as usize;
                    let px: [u8; 4] = match img.content {
                        SwashContent::Mask => {
                            let a = img.data[(row * w + col) as usize];
                            [255, 255, 255, a]
                        }
                        SwashContent::Color => {
                            let s = ((row * w + col) * 4) as usize;
                            [
                                img.data[s],
                                img.data[s + 1],
                                img.data[s + 2],
                                img.data[s + 3],
                            ]
                        }
                        SwashContent::SubpixelMask => {
                            let s = ((row * w + col) * 4) as usize;
                            [255, 255, 255, img.data[s]]
                        }
                    };
                    page[dst..dst + 4].copy_from_slice(&px);
                }
            }
            let s = ATLAS_SIZE as f32;
            Some(GlyphEntry {
                layer,
                u0: ax as f32 / s,
                v0: ay as f32 / s,
                u1: (ax + w) as f32 / s,
                v1: (ay + h) as f32 / s,
                w,
                h,
                left: img.placement.left,
                top: img.placement.top,
                is_color,
            })
        });
        self.map.insert(key, entry);
        entry
    }
}

impl GlyphEntry {
    /// How far down it starts and how high it is when its width is `scale` of
    /// its own. A letter can lose width. An emoji is a picture: narrowed alone,
    /// a round face is drawn as an egg, so its height goes with the width.
    fn fit_height(&self, scale: f32) -> (f32, f32) {
        let h = self.h as f32;
        if self.is_color && scale < 1.0 {
            (h * (1.0 - scale) / 2.0, h * scale)
        } else {
            (0.0, h)
        }
    }
}

/// Emit a shaped buffer's glyphs as atlas quads at (x_off, y_off), with the
/// horizontal compression `scale` (EasyTer's fit — now a free GPU transform).
#[allow(clippy::too_many_arguments)]
fn push_shaped(
    out: &mut Vec<Vertex>,
    fs: &mut FontSystem,
    swash: &mut SwashCache,
    atlas: &mut Atlas,
    buf: &Buffer,
    clip: Rect,
    x_off: f32,
    y_off: i32,
    scale: f32,
    default_fg: (u8, u8, u8),
) {
    for run in buf.layout_runs() {
        for glyph in run.glyphs.iter() {
            let phys = glyph.physical((0.0, 0.0), 1.0);
            let Some(e) = atlas.entry(fs, swash, phys.cache_key) else {
                continue;
            };
            let color = if e.is_color {
                [1.0, 1.0, 1.0, 1.0]
            } else {
                glyph
                    .color_opt
                    .map(|c| c4((c.r(), c.g(), c.b()), c.a()))
                    .unwrap_or_else(|| c4(default_fg, 255))
            };
            let gx = x_off + (phys.x as f32 + e.left as f32) * scale;
            let (down, gh) = e.fit_height(scale);
            let gy = y_off as f32 + run.line_y + phys.y as f32 - e.top as f32 + down;
            push_quad(
                out,
                clip,
                gx,
                gy,
                e.w as f32 * scale,
                gh,
                e.layer,
                e.u0,
                e.v0,
                e.u1,
                e.v1,
                color,
            );
        }
    }
}

/// One tab as the bar renders it.
pub struct TabInfo {
    /// What runs in it ([`crate::menu::tab_icon`]).
    pub icon: char,
    pub title: String,
    pub color: Option<(u8, u8, u8)>,
    pub busy: bool,
    /// a pane in this background tab rang the bell (Claude asking for an
    /// approval): amber beats the green busy dot
    pub attention: bool,
    pub active: bool,
    /// OSC 9;4 progress from the tab's focused pane (Claude Code emits it
    /// while it works): a thin bar along the tab's bottom edge
    pub progress: Option<crate::term::Progress>,
}

/// The smear a cursor leaves when it jumps: its four corners run to the new
/// place, the leading ones first, which is what stretches it. The motion is
/// kitty's: what is left of the way halves ten times in a corner's `decay`.
struct Trail {
    from: Rect,
    at: Instant,
    /// When the next frame of the flight is due.
    next: Instant,
    /// In the frame being built.
    drawn: bool,
}

impl Trail {
    const LIFE: std::time::Duration = std::time::Duration::from_millis(400);
    /// One refresh of a 144 Hz screen.
    const FRAME: std::time::Duration = std::time::Duration::from_micros(6900);
    const DECAY: [f32; 2] = [0.1, 0.35];

    /// The corners after `age`, clockwise from the top left.
    fn corners(from: Rect, to: Rect, age: f32) -> [[f32; 2]; 4] {
        let of = |(x, y, w, h): Rect| {
            let (x, y, w, h) = (x as f32, y as f32, w as f32, h as f32);
            [[x, y], [x + w, y], [x + w, y + h], [x, y + h]]
        };
        let (a, b) = (of(from), of(to));
        let way = [b[0][0] - a[0][0], b[0][1] - a[0][1]];
        let side = [[-1.0, -1.0], [1.0, -1.0], [1.0, 1.0], [-1.0, 1.0f32]];
        let len = (way[0].hypot(way[1]) * 2f32.sqrt()).max(1.0);
        std::array::from_fn(|i| {
            // 1 for the corner in front, 0 for the one behind
            let lead = ((way[0] * side[i][0] + way[1] * side[i][1]) / len + 1.0) / 2.0;
            let decay = Self::DECAY[1] + (Self::DECAY[0] - Self::DECAY[1]) * lead;
            let left = 2f32.powf(-10.0 * age / decay);
            [0, 1].map(|k| b[i][k] + (a[i][k] - b[i][k]) * left)
        })
    }

    /// Where the horizontal line at `y` crosses the quad.
    fn span(corners: &[[f32; 2]; 4], y: f32) -> Option<(f32, f32)> {
        let mut span: Option<(f32, f32)> = None;
        for i in 0..4 {
            let ([x0, y0], [x1, y1]) = (corners[i], corners[(i + 1) % 4]);
            if (y0 <= y) != (y1 <= y) {
                let x = x0 + (x1 - x0) * (y - y0) / (y1 - y0);
                span = Some(span.map_or((x, x), |(lo, hi)| (lo.min(x), hi.max(x))));
            }
        }
        span
    }
}

/// Short label for the cockpit: "42%", "!" for an error, "…" while
/// indeterminate, "⏸" paused.
pub fn progress_label(p: crate::term::Progress) -> String {
    use crate::term::ProgressState::*;
    match p.state {
        Normal => format!("{}%", p.percent),
        Error => format!("! {}%", p.percent),
        Indeterminate => "…".to_string(),
        Paused => format!("⏸ {}%", p.percent),
    }
}

/// A letter's share of the interface's font size: what widths are counted in
/// where measuring would cost a shape on every frame.
const UI_CELL: f32 = 0.586;
/// The widest and the narrowest a tab gets, in [`UI_CELL`]s.
pub const TAB_CELLS: f32 = 26.0;
pub const TAB_MIN_CELLS: f32 = 13.0;
/// Letters of its title that a tab keeps when many share the bar.
const TAB_FLOOR_CELLS: f32 = 4.5;

/// The measures of the bar and the menus, in points. One place, so that the
/// gaps and the corners are the same wherever they are met.
/// The settings card, a child of this module so that it can use the painter.
#[path = "settings.rs"]
pub mod settings;

mod pt {
    pub const BAR: f32 = 44.0;
    /// A tab and a button of the bar.
    pub const TAB_H: f32 = 32.0;
    pub const BUTTON: f32 = 34.0;
    /// Between two tabs, and at the ends of the bar.
    pub const TAB_GAP: f32 = 4.0;
    pub const BAR_END: f32 = 6.0;
    /// From a tab's edge to its icon, and between icon and title.
    pub const TAB_PAD: f32 = 11.0;
    pub const TAB_ICON: f32 = 15.0;
    pub const ICON_GAP: f32 = 8.0;
    /// An icon in a button or a menu.
    pub const ICON: f32 = 16.0;
    /// The square of a tab's close button.
    pub const CLOSE: f32 = 24.0;
    /// The window's margin around the terminal, and the terminal's corners.
    pub const MARGIN: f32 = 8.0;
    /// Corners: a card, and what sits on one.
    pub const CARD_R: f32 = 10.0;
    pub const SMALL_R: f32 = 7.0;
    pub const MENU_ROW: f32 = 34.0;
    pub const MENU_RULE: f32 = 11.0;
    pub const MENU_QUICK: f32 = 56.0;
    pub const MENU_PAD: f32 = 6.0;
    /// From a card's edge to the rows of a list on it.
    pub const PANEL_PAD: f32 = 8.0;
    /// Around what a dialog says.
    pub const CARD_PAD: f32 = 20.0;
}

/// A combining mark must not be cut off its base when a title is ellipsized.
fn is_combining_mark(c: char) -> bool {
    matches!(
        c as u32,
        0x0300..=0x036F
            | 0x064B..=0x065F
            | 0x0670
            | 0x06D6..=0x06DC
            | 0x06DF..=0x06E4
            | 0x06E7..=0x06E8
            | 0x06EA..=0x06ED
            | 0xFE20..=0xFE2F
    )
}

/// Exclusive ends of grapheme clusters: a base plus the marks that sit on it.
fn cluster_ends(chars: &[char]) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        i += 1;
        while i < chars.len() && is_combining_mark(chars[i]) {
            i += 1;
        }
        ends.push(i);
    }
    ends
}

/// Where `title` stops being like the other titles that begin with `kept`, the
/// part of it a narrow tab has room for: a place in its characters, on a
/// cluster's edge. `None` when that part already tells it from the others.
fn differs_after(title: &str, kept: Option<&str>, titles: &[&str]) -> Option<usize> {
    let kept = kept.filter(|kept| !kept.is_empty())?;
    let alike = (titles.iter())
        .filter(|other| **other != title && other.starts_with(kept))
        .map(|other| {
            let same = title.chars().zip(other.chars());
            same.take_while(|(a, b)| a == b).count()
        })
        .max()?;
    let chars: Vec<char> = title.chars().collect();
    // a title the other one goes on from has no end of its own to show
    let ends = cluster_ends(&chars).into_iter();
    (alike < chars.len()).then(|| ends.take_while(|&at| at <= alike).last().unwrap_or(0))
}

/// The proportional font of the interface: the one Windows itself uses. The
/// terminal's monospaced font stays in the terminal. Where it is missing,
/// cosmic-text falls back to a font that has the glyphs.
const UI_FAMILY: &str = "Segoe UI";
/// Its weight for a title: Segoe UI has a semibold, calmer than bold.
const UI_BOLD: u16 = 600;

/// The inbox Windows font for chrome text in a script [`UI_FAMILY`] does not
/// draw. Han characters are shared by four languages that write some of
/// them differently, so their font follows the interface language.
fn ui_family(c: char) -> Option<&'static str> {
    match c as u32 {
        0x0900..=0x0dff => Some("Nirmala UI"), // Devanagari to Sinhala
        0x0e00..=0x0eff | 0x1780..=0x17ff => Some("Leelawadee UI"), // Thai, Lao, Khmer
        0x1200..=0x139f => Some("Ebrima"),     // Ethiopic
        0x1100..=0x11ff | 0x3130..=0x318f | 0xac00..=0xd7af => Some("Malgun Gothic"),
        0x3040..=0x30ff => Some("Yu Gothic UI"), // kana
        0x2e80..=0x9fff | 0xf900..=0xfaff | 0xff00..=0xffef => {
            Some(match crate::lang::get().id() {
                "ja" => "Yu Gothic UI",
                "ko" => "Malgun Gothic",
                "zh-Hant" => "Microsoft JhengHei UI",
                _ => "Microsoft YaHei UI",
            })
        }
        _ => None,
    }
}

/// Byte ranges of `text` and the font family `family` gives each, `None` for
/// the terminal font. Spaces and punctuation stay with the run before them,
/// so the space between two Arabic words is the UI font's space, and a label
/// like "حجم الخط" is one run. After an icon or a flag they do not: those fonts
/// hold nothing else.
fn font_runs<'f>(
    text: &str,
    family: impl Fn(char) -> Option<&'f str>,
) -> Vec<(std::ops::Range<usize>, Option<&'f str>)> {
    let mut runs: Vec<(std::ops::Range<usize>, Option<&str>)> = Vec::new();
    for (i, c) in text.char_indices() {
        let end = i + c.len_utf8();
        let own = family(c);
        let neutral = own.is_none() && !c.is_alphanumeric();
        match runs.last_mut() {
            Some(last)
                if last.1 == own
                    || neutral && !matches!(last.1, Some(SYMBOLS_FAMILY | FLAGS_FAMILY)) =>
            {
                last.0.end = end
            }
            _ => runs.push((i..end, own)),
        }
    }
    runs
}

/// A rect in frame pixels: (x, y, w, h).
pub type Rect = (i32, i32, i32, i32);

pub struct PaletteLayout {
    pub card: Rect,
    pub title: Rect,
    pub query: Rect,
    pub rows: Vec<(usize, Rect)>,
    pub footer: Rect,
    /// Short-window compression of this card (1.0 when it fits). Not the
    /// Windows text-size setting — that is `Renderer::system_text_scale`,
    /// and the two multiply rather than share this field.
    pub text_scale: f32,
}

impl PaletteLayout {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        rect_hit(self.card, x, y)
    }

    pub fn row_at(&self, x: f64, y: f64) -> Option<usize> {
        self.rows
            .iter()
            .find_map(|&(index, r)| rect_hit(r, x, y).then_some(index))
    }

    /// The palette's tabs share the title's place, first at the reading edge.
    pub fn tab(&self, index: usize) -> Rect {
        let (x, y, w, h) = self.title;
        let each = w / crate::PALETTE_TABS.len() as i32;
        let at = crate::lang::lead_x(x, w, index as i32 * each, each);
        (at, y, each, h)
    }

    pub fn tab_hit(&self, index: usize, x: f64, y: f64) -> bool {
        rect_hit(self.tab(index), x, y)
    }
}

/// One underline/strikethrough span on a grid row:
/// (col_start, col_end, style, fg, underline colour).
type Deco = (usize, usize, u8, (u8, u8, u8), (u8, u8, u8));
/// The same span resolved to pixels: (x0, x1, style, fg, underline colour).
type PxDeco = (i32, i32, u8, (u8, u8, u8), (u8, u8, u8));

/// Strikethrough and the underline in its SGR 4:x kind, over [dx0, dx1).
/// Strike is drawn in fg, the underline in its own colour (SGR 58).
#[allow(clippy::too_many_arguments)]
fn push_deco(
    out: &mut Vec<Vertex>,
    clip: Rect,
    dx0: i32,
    dx1: i32,
    y: i32,
    cell_w: f32,
    cell_h: f32,
    (style, fg, ul): (u8, (u8, u8, u8), (u8, u8, u8)),
) {
    let th = (cell_h / 14.0).max(1.0) as i32;
    if style & ST_UNDERLINE != 0 {
        let uy = y + cell_h.round() as i32 - th - 1;
        let c = c4(ul, 255);
        match (style & UL_KIND) >> UL_SHIFT {
            UL_DOUBLE => {
                push_rect(out, clip, dx0, uy, dx1 - dx0, th, c);
                push_rect(out, clip, dx0, uy - 2 * th, dx1 - dx0, th, c);
            }
            kind @ (UL_DOTTED | UL_DASHED) => {
                let (on, off) = if kind == UL_DOTTED {
                    (th, th)
                } else {
                    ((3 * th).max(3), (2 * th).max(2))
                };
                let mut x = dx0;
                while x < dx1 {
                    push_rect(out, clip, x, uy, on.min(dx1 - x), th, c);
                    x += on + off;
                }
            }
            UL_CURLY => {
                // one wave per cell, stepped in th-wide columns
                let amp = th as f32;
                let mid = uy - th;
                let mut x = dx0;
                while x < dx1 {
                    let phase = (x - dx0) as f32 / cell_w.max(1.0) * std::f32::consts::TAU;
                    let dy = (amp * phase.sin()).round() as i32;
                    push_rect(out, clip, x, mid + dy, th.min(dx1 - x), th, c);
                    x += th;
                }
            }
            _ => push_rect(out, clip, dx0, uy, dx1 - dx0, th, c),
        }
    }
    if style & ST_STRIKE != 0 {
        let sy = y + (cell_h * 0.55).round() as i32;
        push_rect(out, clip, dx0, sy, dx1 - dx0, th, c4(fg, 255));
    }
}

/// One row of the shortcuts editor.
pub struct ShortcutRow {
    pub label: String,
    /// display form, "Ctrl+Shift+T"
    pub chord: String,
    /// a non-default binding (drawn in the value green)
    pub custom: bool,
}

/// Clickable regions of the shortcuts editor (draw + hit-test agree).
pub struct ShortcutsLayout {
    pub card: Rect,
    pub rowh: i32,
    /// where the rows are seen; the rest of them is scrolled out of it
    pub view: Rect,
    /// full-width hit strip per action row
    pub rows: Vec<Rect>,
    /// how far the rows can scroll, and how far they are
    pub scroll_max: i32,
    pub scroll: i32,
}

impl ShortcutsLayout {
    /// The row under the pointer, of those in sight.
    pub fn row_at(&self, px: f64, py: f64) -> Option<usize> {
        if !rect_hit(self.view, px, py) {
            return None;
        }
        self.rows.iter().position(|&r| rect_hit(r, px, py))
    }
}

pub struct CloseGuardLayout {
    pub card: Rect,
    pub text: Rect,
    /// Hide the window and keep the programs; empty on a two-button card.
    pub run: Rect,
    /// Do not close.
    pub keep: Rect,
    /// Close, and end what runs.
    pub close: Rect,
}

impl CloseGuardLayout {
    pub fn hit(&self, x: f64, y: f64) -> Option<crate::keep::Answer> {
        use crate::keep::Answer;
        [
            (self.run, Answer::Keep),
            (self.close, Answer::Stop),
            (self.keep, Answer::Cancel),
        ]
        .into_iter()
        .find_map(|(rect, answer)| rect_hit(rect, x, y).then_some(answer))
    }
}

/// The close card's second line when the programs can be kept.
fn keep_note() -> &'static str {
    crate::lang::tr(
        "إن أبقيتها فستعمل حتى تسجّل الخروج من ويندوز.",
        "If kept, they run until you sign out of Windows.",
    )
}

/// Its three buttons, with the keys `keep::card_key` reads.
fn keep_card_labels() -> [String; 3] {
    use crate::lang::tr;
    [
        format!("{} · Enter", tr("إبقاؤها تعمل", "Keep running")),
        format!("{} · Del", tr("إيقافها", "Stop")),
        format!("{} · Esc", tr("إلغاء", "Cancel")),
    ]
}

/// The bell's modes, in the order of their segments.
pub const BELL_SEGMENTS: [crate::config::BellMode; 3] = [
    crate::config::BellMode::Silent,
    crate::config::BellMode::Sound,
    crate::config::BellMode::Attention,
];

/// Most dropdown rows on screen at once; the rest scroll.
pub const MENU_ROWS: usize = 8;

/// Is (px, py) inside a rect?
pub fn rect_hit((rx, ry, rw, rh): Rect, px: f64, py: f64) -> bool {
    px >= rx as f64 && px < (rx + rw) as f64 && py >= ry as f64 && py < (ry + rh) as f64
}

/// One row of the agent cockpit (Ctrl+Shift+D): a tab at a glance.
pub struct CockpitEntry {
    pub title: String,
    /// the kind of shell, or Claude
    pub icon: char,
    /// running command, or the idle directory
    pub status: String,
    pub busy: bool,
    pub attention: bool,
    pub active: bool,
    pub progress: Option<crate::term::Progress>,
}

/// One pane's draw parameters.
pub struct PaneView<'a> {
    pub rect: Rect,
    pub focused: bool,
    /// block / bar / underline (the settings panel's cursor row)
    pub cursor: crate::config::CursorStyle,
    /// blink phase: false = the off half of the blink, draw no cursor
    pub cursor_on: bool,
    /// draw a border (only when the tab actually has multiple panes)
    pub bordered: bool,
    /// Claude mode for THIS pane's content.
    pub claude: bool,
    /// First visible Claude row; older shell scrollback stays logical.
    pub claude_from: Option<i64>,
    /// False when explicit BDSM is honored, or the pane's BiDi mode is
    /// off: cells are already in visual order, so Arabic rows take the
    /// grid path and are not reordered.
    pub reorder: bool,
    /// This pane's reorder mode. `Full` draws no chip; the other two do.
    pub bidi_mode: crate::bidi_ctl::BidiReorder,
    /// SCP paragraph direction for each viewport row (index = row).
    pub line_dir: &'a [ParagraphDir],
    /// The current search hit (focused pane only).
    pub search_match: Option<&'a std::ops::RangeInclusive<alacritty_terminal::index::Point>>,
    /// Every hit in view, the current one among them, in reading order.
    pub search_all: &'a [std::ops::RangeInclusive<alacritty_terminal::index::Point>],
    /// Command blocks: (absolute prompt line, exit code) — gutter lights.
    pub marks: &'a [(usize, Option<i32>)],
    /// Hovered link: viewport row and an exclusive column range. The
    /// underline is drawn through the shaped boxes on an Arabic row, the
    /// same map a click uses.
    pub link_hover: Option<(usize, usize, usize)>,
    /// Status text for that link: scheme and host, then the path. The
    /// drawer forces an LTR paragraph and isolates the path.
    pub link_tip: Option<&'a crate::link::StatusParts>,
    /// Pixels the grid is shifted down inside the pane. Zero draws every
    /// row where it was drawn before this offset existed.
    pub scroll_px: i32,
    /// SCP direction of the history line drawn above the pane. Ignored
    /// when `scroll_px` is zero, so a whole-line frame does not read it.
    pub peek_dir: ParagraphDir,
}

// translucent overlays, EasyTer's colors: selection blue, search amber
const SELECTION_RGBA: ((u8, u8, u8), u32) = ((80, 140, 255), 90);
const SEARCH_RGBA: ((u8, u8, u8), u32) = ((240, 180, 40), 120);

/// Is `point` inside one of `matches`, which are in order and apart?
fn in_a_match(
    matches: &[std::ops::RangeInclusive<alacritty_terminal::index::Point>],
    point: alacritty_terminal::index::Point,
) -> bool {
    let next = matches.partition_point(|m| *m.end() < point);
    matches.get(next).is_some_and(|m| *m.start() <= point)
}
/// Hover underline for a hyperlink. Mint on a dark page. On a light page
/// the mint is 1.75:1, so the underline switches to the light palette's blue.
const LINK_UNDER: (u8, u8, u8) = (0x58, 0xd1, 0xc0);

fn link_underline(page: (u8, u8, u8)) -> (u8, u8, u8) {
    if crate::theme::title_bar_dark_for(page) {
        LINK_UNDER
    } else {
        (0x09, 0x69, 0xda)
    }
}

/// How a command ended, as the colour of its light in the gutter.
fn exit_light(exit: Option<i32>) -> (u8, u8, u8) {
    match exit {
        Some(0) => (0x2e, 0xa0, 0x43),
        Some(_) => (0xcf, 0x22, 0x2e),
        None => (0x6e, 0x76, 0x81),
    }
}

/// The column of a pane's command lights: 3 px in the padding, 2 px clear of the
/// text. With less than 5 px of `room` it moves toward the text.
fn light_rect((px, py, _, ph): Rect, room: i32) -> Rect {
    (px - room.clamp(0, 5), py, 3, ph)
}

/// The row a kept command line covers in `pane`, for the painter and the
/// click alike.
pub(crate) fn sticky_rect(pane: Rect, cell_h: f32) -> Rect {
    (
        pane.0,
        pane.1,
        pane.2,
        (cell_h.round() as i32 + 1).min(pane.3),
    )
}

/// The wave under a misspelled word.
fn spell_underline(page: (u8, u8, u8)) -> (u8, u8, u8) {
    if crate::theme::title_bar_dark_for(page) {
        (0xff, 0x6b, 0x6b)
    } else {
        (0xc6, 0x28, 0x28)
    }
}

/// The red under the pointer on the window's close button, as in Windows.
const CLOSE_HOVER: (u8, u8, u8) = (0xc4, 0x2b, 0x1c);

/// The string the status bar shapes. The host is cut from the left only
/// when it alone is wider than `columns`. The path is cut from the right,
/// then wrapped in LRI…PDI so an RTL letter in it cannot pull the host.
///
/// Isolates are added here, not in the stored parts. `preview` already
/// turned attacker-supplied bidi controls into markers; these two are the
/// terminal's own, and they sit outside the host.
fn status_line_text(parts: &crate::link::StatusParts, columns: usize) -> String {
    let fitted = crate::link::fit_status_bar(parts, columns);
    if fitted.rest.is_empty() {
        fitted.host
    } else {
        format!("{}\u{2066}{}\u{2069}", fitted.host, fitted.rest)
    }
}

pub(crate) fn is_arabic(c: char) -> bool {
    // Extended-B is U+0870..=U+089F. Extended-C (Unicode 15) is
    // U+10EC0..=U+10EFF. Both are Arabic letters the chrome font split
    // and the terminal's Arabic-row test have to see.
    matches!(c as u32,
        0x0600..=0x06FF | 0x0750..=0x077F | 0x0870..=0x089F | 0x08A0..=0x08FF
        | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF | 0x10EC0..=0x10EFF)
}

/// A letter of a right-to-left script: Arabic, Hebrew (with its
/// presentation forms), Syriac, Thaana or NKo. A row holding one takes the
/// BiDi path. Only `is_arabic` picks the Arabic font, which has no Hebrew.
pub(crate) fn is_rtl(c: char) -> bool {
    is_arabic(c)
        || matches!(c as u32,
            0x0590..=0x05FF | 0xFB1D..=0xFB4F | 0x0700..=0x074F | 0x0780..=0x07FF)
}

/// One visible grid cell (wide chars own their spacer's width).
struct CellInfo {
    col: usize,
    w: usize, // 1, or 2 for wide chars (CJK, some emoji)
    c: char,
    // combining marks stored zero-width in the cell (Arabic tashkeel:
    // tanwin, shadda ... ) — dropping them loses the diacritics
    zw: Option<Vec<char>>,
    fg: (u8, u8, u8),
    bg: (u8, u8, u8),
    style: u8,
    /// underline colour (SGR 58), fg when the program set none
    ul: (u8, u8, u8),
}

/// First strong character of a row: `Some(true)` for RTL (AL/R), `Some(false)`
/// for LTR. Digits, ZWJ/ZWNJ, and tashkeel are not strong.
fn strong_paragraph_char(c: char) -> Option<bool> {
    if crate::bidi::is_combining(c) || c.is_numeric() {
        return None;
    }
    match c {
        '\u{200C}' | '\u{200D}' | '\u{200E}' | '\u{200F}' | '\u{FEFF}' => return None,
        _ => {}
    }
    if is_rtl(c) {
        Some(true)
    } else if c.is_alphabetic() {
        Some(false)
    } else {
        None
    }
}

/// Direction of a row's first strong letter. `chars` is each cell's base
/// char followed by its combining marks, in grid order.
fn auto_paragraph_dir(chars: impl IntoIterator<Item = char>) -> ParagraphDir {
    match chars.into_iter().find_map(strong_paragraph_char) {
        Some(true) => ParagraphDir::Rtl,
        Some(false) => ParagraphDir::Ltr,
        None => ParagraphDir::Default,
    }
}

/// Base direction of a row restored from Claude's visual order.
///
/// `dir` was read off the grid, and in visual order the first letter there
/// is the end of an RTL sentence: an Arabic line closing on a Latin word
/// read as LTR. The base the restoration undid is the one to draw with.
/// `Default` when the restored text gives that base by itself, so the row
/// needs no mark and keeps its cache key.
fn restored_dir(visual: &str, restored: &str) -> ParagraphDir {
    let dir = if crate::bidi::line_is_rtl_visual(visual) {
        ParagraphDir::Rtl
    } else {
        ParagraphDir::Ltr
    };
    if auto_paragraph_dir(restored.chars()) == dir {
        ParagraphDir::Default
    } else {
        dir
    }
}

/// Direction of a mouse snapshot's first strong letter, as `draw_pane`
/// reads it for the history row above the viewport: HIDDEN cells count as
/// blanks.
pub(crate) fn snap_paragraph_dir(cells: &[SnapCell]) -> ParagraphDir {
    row_dir(cells.iter().flat_map(|c| {
        let base = if c.flags.intersects(Flags::HIDDEN) {
            ' '
        } else {
            c.c
        };
        std::iter::once(base).chain(c.zw.iter().copied())
    }))
}

/// Direction of a row nothing stamped, from all of its text
/// (`render_direction.rs`). A row of one script is settled by its first
/// letter and its text is not collected.
fn row_dir(chars: impl Iterator<Item = char> + Clone) -> ParagraphDir {
    if chars.clone().any(crate::bidi::is_rtl_script) {
        direction::base(&chars.collect::<String>())
    } else {
        auto_paragraph_dir(chars)
    }
}

/// Direction a row drawn as `dir` hands to the row it wraps into.
fn row_tail(chars: impl Iterator<Item = char> + Clone, dir: ParagraphDir) -> ParagraphDir {
    if dir == ParagraphDir::Ltr && chars.clone().any(crate::bidi::is_rtl_script) {
        direction::tail(&chars.collect::<String>(), dir)
    } else {
        dir
    }
}

/// The per-row direction decision, walked top to bottom over the viewport.
/// `draw_pane` paints with it and the mouse hit-test replays it
/// (`viewport_row_layout`), so a click resolves against the drawn layout.
#[derive(Default)]
struct ParagraphWalk {
    /// Direction of the paragraph a soft wrap is still inside. A wrapped
    /// row does not re-detect from its own first letter.
    open: ParagraphDir,
}

impl ParagraphWalk {
    /// `explicit` is the row's SCP stamp, `continued` whether the row above
    /// soft-wrapped into it, `auto` its first strong letter. Returns the
    /// row's direction, and whether it is the wrapped tail of an RTL
    /// paragraph, which stays on the bidi path with no Arabic letter.
    fn row(
        &mut self,
        explicit: ParagraphDir,
        continued: bool,
        auto: ParagraphDir,
        tail: impl FnOnce(ParagraphDir) -> ParagraphDir,
    ) -> (ParagraphDir, bool) {
        let dir = if explicit != ParagraphDir::Default {
            explicit
        } else if continued && self.open != ParagraphDir::Default {
            self.open
        } else {
            auto
        };
        // Also when the paragraph began above the viewport: the first row on
        // screen that shows a direction gives it to the rows under it.
        if !continued || explicit != ParagraphDir::Default || self.open == ParagraphDir::Default {
            self.open = dir;
        }
        // `error:` and an Arabic sentence that wraps: the rows under it go on
        // with the sentence, not with the label.
        if explicit == ParagraphDir::Default && self.open == ParagraphDir::Ltr {
            self.open = tail(dir);
        }
        (dir, continued && dir == ParagraphDir::Rtl)
    }
}

/// How `draw_pane` lays out viewport row `row`: its paragraph direction,
/// and whether the row takes the bidi path (an RTL letter, or the wrapped
/// tail of an RTL paragraph) when the pane reorders. `explicit` gives each
/// viewport row's SCP stamp, as `PaneView::line_dir` does.
pub fn viewport_row_layout<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    row: usize,
    explicit: impl Fn(usize) -> ParagraphDir,
) -> (ParagraphDir, bool) {
    use alacritty_terminal::index::{Column, Line};
    let off = term.grid().display_offset() as i32;
    let row = row.min(term.screen_lines().saturating_sub(1));
    // the cells draw_pane collects: spacers skipped, HIDDEN drawn blank
    let base_chars = |li: usize| {
        let line = &term.grid()[Line(li as i32 - off)];
        (0..term.columns())
            .map(move |c| &line[Column(c)])
            .filter(|cell| !cell.flags.contains(Flags::WIDE_CHAR_SPACER))
            .map(|cell| {
                let base = if cell.flags.intersects(Flags::HIDDEN) {
                    ' '
                } else {
                    cell.c
                };
                (base, cell.zerowidth())
            })
    };
    let mut walk = ParagraphWalk::default();
    let mut dir = (ParagraphDir::Default, false);
    for li in 0..=row {
        let chars = base_chars(li)
            .flat_map(|(c, zw)| std::iter::once(c).chain(zw.into_iter().flatten().copied()));
        let wrapped = line_wrapped_into(term, li, off);
        dir = walk.row(explicit(li), wrapped, row_dir(chars.clone()), |dir| {
            row_tail(chars, dir)
        });
    }
    let arabic = base_chars(row).any(|(c, _)| is_rtl(c));
    (dir.0, arabic || dir.1)
}

/// The previous grid row ended in a soft wrap, so this viewport row is the
/// same paragraph. `display_offset` is the scroll into history.
pub(crate) fn line_wrapped_into<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    viewport_row: usize,
    display_offset: i32,
) -> bool {
    use alacritty_terminal::index::Line;
    let prev = Line(viewport_row as i32 - display_offset - 1);
    if prev < term.grid().topmost_line() {
        return false;
    }
    term.grid()[prev].wrap_end().is_some()
}

/// Today's alternate-screen / Claude rule on its own; the tests compare
/// [`tui_path`] against it.
#[cfg(test)]
fn is_tui_row(cells: &[CellInfo]) -> bool {
    tui_row(
        cells.len(),
        |i| (cells[i].col, cells[i].w, cells[i].c),
        true,
    )
}

/// Whether a row with Arabic draws as TUI fields instead of one shaped
/// line. The primary screen joins only on Box Drawing: inline TUIs (Gemini
/// CLI, `tree`) draw boxes there, while Powerline glyphs (private use)
/// build shell prompts that must stay one line.
///
/// Text set in columns with blanks (`ls`) keeps them too, except in `prose`:
/// a row of a wrapped paragraph, and the one being typed.
fn tui_path(claude: bool, alt: bool, prose: bool, cells: &[CellInfo]) -> bool {
    tui_path_at(
        cells.len(),
        |i| (cells[i].col, cells[i].w, cells[i].c),
        claude,
        alt,
    ) || (!prose && !claude && !alt && direction::in_columns(cells.len(), |i| cells[i].c))
}

/// [`tui_path`] for a mouse snapshot, so a click follows the drawn path.
pub(crate) fn snap_tui_path(claude: bool, alt: bool, cells: &[SnapCell]) -> bool {
    tui_path_at(
        cells.len(),
        |i| (cells[i].col, cells[i].w, cells[i].c),
        claude,
        alt,
    ) || (!claude && !alt && direction::in_columns(cells.len(), |i| cells[i].c))
}

pub(crate) fn tui_path_at(
    n: usize,
    at: impl Fn(usize) -> (usize, usize, char),
    claude: bool,
    alt: bool,
) -> bool {
    if claude || alt {
        tui_row(n, &at, true)
    } else {
        let beside = |i: usize| (i < n).then(|| at(i).2);
        (0..n).any(|i| {
            matches!(at(i).2, '\u{2500}'..='\u{257f}')
                && !direction::is_quoted(i.checked_sub(1).and_then(beside), beside(i + 1))
        })
    }
}

fn tui_row(n: usize, at: impl Fn(usize) -> (usize, usize, char), prompt_start: bool) -> bool {
    let mut end = n;
    while end > 0 && at(end - 1).2 == ' ' {
        end -= 1;
    }
    if end == 0 {
        return false;
    }
    let mut first_text = None;
    let mut spaces = 0u8;
    let mut gap = false;
    let mut boxy = false;
    let mut prev: Option<(usize, usize)> = None;
    for i in 0..end {
        let (col, w, c) = at(i);
        if first_text.is_none() && c != ' ' {
            first_text = Some(c);
        }
        if c == ' ' {
            spaces = spaces.saturating_add(1);
            if spaces >= 3 {
                return true;
            }
        } else {
            spaces = 0;
        }
        if matches!(c, '\u{2500}'..='\u{259f}' | '\u{e000}'..='\u{f8ff}') {
            boxy = true;
        }
        if let Some((prev_col, prev_w)) = prev {
            if col > prev_col + prev_w + 1 {
                gap = true;
            }
        }
        prev = Some((col, w));
    }
    boxy || gap || (prompt_start && matches!(first_text, Some('>' | '❯' | '›')))
}

/// Where the line number of an editor ends: digits that open the row, a blank,
/// and text in another colour. Shaped with an Arabic line, the number would go
/// to the far end of it. In one colour it is a sentence that opens with a
/// number.
fn gutter(cells: &[CellInfo]) -> Option<usize> {
    let from = cells.iter().position(|c| c.c != ' ')?;
    let digits = cells[from..]
        .iter()
        .take_while(|c| c.c.is_ascii_digit())
        .count();
    let text = cells.get(from + digits + 1)?;
    (digits > 0 && cells[from + digits].c == ' ' && text.c != ' ' && text.fg != cells[from].fg)
        .then_some(from + digits + 1)
}

/// The leftmost glyph's x in a shaped line, when it is left of zero.
fn content_left(buffer: &Buffer) -> f32 {
    buffer
        .layout_runs()
        .flat_map(|run| run.glyphs.iter().map(|g| g.x))
        .fold(0.0_f32, f32::min)
}

/// Horizontal shift that puts an RTL paragraph's rightmost glyph on the
/// pane's right edge. `content_right` is that glyph's x in the shaped
/// buffer (align-left, so it sits near 0). LTR, a TUI field, and the
/// alternate screen pass `align_edge = false` and stay put, but for one
/// case: an RTL line that starts with a number comes out of cosmic-text
/// shifted left of zero by the number's width (`content_left`), where the
/// field's clip would hide it.
fn rtl_edge(
    align_edge: bool,
    paragraph_rtl: bool,
    pane_w: i32,
    (content_left, content_right): (f32, f32),
    scale: f32,
) -> i32 {
    if align_edge && paragraph_rtl {
        (pane_w as f32 - content_right * scale).round().max(0.0) as i32
    } else {
        (-content_left * scale).round().max(0.0) as i32
    }
}

/// The cells of a Claude table row in logical order (`bidi_table.rs`), the
/// blanks after the row included. `None` for any other row. `rule` is where
/// the table's rules have its borders.
fn claude_table(cells: &[CellInfo], rule: &[usize]) -> Option<Vec<usize>> {
    if cells.iter().filter(|c| c.c == '│').count() < 3 {
        return None;
    }
    let mut chars = Vec::with_capacity(cells.len());
    let mut owner = Vec::with_capacity(cells.len());
    for (i, cell) in cells.iter().enumerate() {
        chars.push(cell.c);
        owner.push(Some(i));
        for &mark in cell.zw.iter().flatten() {
            chars.push(mark);
            owner.push(None);
        }
    }
    let order = crate::bidi_table::logical_order(&chars, rule)?;
    Some(order.into_iter().filter_map(|i| owner[i]).collect())
}

impl CellInfo {
    /// The same cell in another column.
    fn at_col(&self, col: usize) -> Self {
        CellInfo {
            col,
            w: self.w,
            c: self.c,
            zw: self.zw.clone(),
            fg: self.fg,
            bg: self.bg,
            style: self.style,
            ul: self.ul,
        }
    }

    fn text_len(&self) -> usize {
        self.c.len_utf8()
            + self
                .zw
                .as_ref()
                .map_or(0, |z| z.iter().map(|c| c.len_utf8()).sum())
    }
    fn push_text(&self, s: &mut String) {
        s.push(self.c);
        if let Some(z) = &self.zw {
            s.extend(z.iter());
        }
    }

    /// `push_text` for a strict grid row, where every cell has its column and
    /// nothing is reordered. A direction mark there (.NET writes one after
    /// each part of an Arabic date) would turn the run right to left and lay
    /// it out far past the pane.
    fn push_grid_text(&self, s: &mut String) {
        s.push(self.c);
        if let Some(z) = &self.zw {
            s.extend(z.iter().filter(|&&c| !is_direction_mark(c)));
        }
    }

    fn with_arabic_digit(&self) -> CellInfo {
        CellInfo {
            c: arabic_digit(self.c),
            zw: self.zw.clone(),
            ..*self
        }
    }
}

fn is_direction_mark(c: char) -> bool {
    matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// An ASCII digit as its Arabic-Indic one, for show; the grid keeps its own.
fn arabic_digit(c: char) -> char {
    match c.to_digit(10) {
        Some(d) => char::from_u32(0x0660 + d).unwrap_or(c),
        None => c,
    }
}

/// `digit_shaping` for one row: always, or beside Arabic letters.
fn shapes_digits(mode: crate::config::DigitShaping, cells: &[CellInfo]) -> bool {
    use crate::config::DigitShaping::*;
    match mode {
        None => false,
        Arabic => true,
        Context => cells.iter().any(|ci| crate::bidi::is_arabic_letter(ci.c)),
    }
}

/// A run's glyphs for box arithmetic, with zero-width letters folded in (see
/// `mouse::fold_empty_letters`). Once per run: `highlight_spans` is per cell.
fn run_spans(run: &cosmic_text::LayoutRun) -> Vec<crate::mouse::GlyphSpan> {
    let glyphs = run
        .glyphs
        .iter()
        .map(|g| crate::mouse::GlyphSpan {
            x: g.x,
            w: g.w,
            start: g.start,
            end: g.end,
            rtl: g.level.is_rtl(),
        })
        .collect();
    crate::mouse::fold_empty_letters(glyphs, run.text)
}

/// The glyphs of a line by the bytes they cover. A row asks for each of its
/// cells, and looking at every glyph every time grew with the square of the
/// row's length.
struct SpanIndex<'a> {
    glyphs: &'a [crate::mouse::GlyphSpan],
    text: &'a str,
    /// `(start, end, glyph, rank)` by start. A glyph without text is left out;
    /// `rank` counts the others in visual order.
    by_start: Vec<(usize, usize, usize, usize)>,
    /// The largest end among `by_start[..=i]`: glyphs can lie inside others.
    max_end: Vec<usize>,
}

impl<'a> SpanIndex<'a> {
    fn new(glyphs: &'a [crate::mouse::GlyphSpan], text: &'a str) -> Self {
        let mut by_start: Vec<_> = glyphs
            .iter()
            .enumerate()
            .filter(|(_, g)| g.start < g.end)
            .enumerate()
            .map(|(rank, (i, g))| (g.start, g.end, i, rank))
            .collect();
        by_start.sort_unstable();
        let max_end = by_start
            .iter()
            .scan(0, |most, g| {
                *most = g.1.max(*most);
                Some(*most)
            })
            .collect();
        Self {
            glyphs,
            text,
            by_start,
            max_end,
        }
    }

    /// The whole of a glyph that stands for one letter: nearly every cell, and
    /// answered without a list. `None` is for [`Self::split`] to work out.
    fn whole(&self, b0: usize, b1: usize) -> Option<(f32, f32)> {
        let i = self.by_start.partition_point(|g| g.0 < b1).checked_sub(1)?;
        let (start, end, glyph, _) = self.by_start[i];
        let alone = i == 0 || self.max_end[i - 1] <= b0;
        let letter = self.text[start..end].chars().next()?;
        let glyph = &self.glyphs[glyph];
        (alone && b0 <= start && end <= b1 && end - start == letter.len_utf8() && glyph.w > 0.0)
            .then_some((glyph.x, glyph.x + glyph.w - glyph.x))
    }

    fn highlight(&self, b0: usize, b1: usize) -> impl Iterator<Item = (f32, f32)> {
        let whole = self.whole(b0, b1);
        let rest = match whole {
            Some(_) => Vec::new(),
            None => self.split(b0, b1),
        };
        whole.into_iter().chain(rest)
    }

    /// `LayoutRun::highlight` with one difference: a glyph that covers several
    /// letters (the lam-alef ligature «لا») splits from the RIGHT when it is
    /// RTL, so its first logical letter gets the right part. cosmic-text 0.19
    /// splits every glyph left to right, which put ل's box over ا: the block
    /// cursor sat on the wrong half and a click there picked the other cell.
    /// `mouse::boxes_for_glyphs` already splits this way. A unit is a base
    /// character plus its combining marks and joiners, as a terminal cell is.
    fn split(&self, b0: usize, b1: usize) -> Vec<(f32, f32)> {
        let before = self.by_start.partition_point(|g| g.0 < b1);
        let mut touched: Vec<(usize, usize)> = (0..before)
            .rev()
            .take_while(|&i| self.max_end[i] > b0)
            .map(|i| self.by_start[i])
            .filter(|g| g.1 > b0)
            .map(|(_, _, glyph, rank)| (rank, glyph))
            .collect();
        touched.sort_unstable();
        let mut out: Vec<(f32, f32)> = Vec::new();
        let mut open: Option<(f32, f32)> = None;
        let mut close = |open: &mut Option<(f32, f32)>| {
            if let Some((lo, hi)) = open.take().filter(|(lo, hi)| hi > lo) {
                out.push((lo, hi - lo));
            }
        };
        let mut parts: Vec<(f32, f32, bool)> = Vec::new();
        let mut last = None;
        for (rank, glyph) in touched {
            // another glyph stands between this one and the one before
            if last.is_some_and(|last| last + 1 != rank) {
                close(&mut open);
            }
            last = Some(rank);
            let glyph = &self.glyphs[glyph];
            let cluster = &self.text[glyph.start..glyph.end];
            let mut units: Vec<(usize, usize)> = Vec::new();
            let mut joined = false;
            for (i, c) in cluster.char_indices() {
                let glue = crate::bidi::is_combining(c)
                    || c == '\u{200d}'
                    || joined
                    || matches!(c as u32, 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F);
                joined = c == '\u{200d}';
                match units.last_mut() {
                    Some(u) if glue => u.1 = i + c.len_utf8(),
                    _ => units.push((i, i + c.len_utf8())),
                }
            }
            let n = units.len().max(1);
            let w = glyph.w / n as f32;
            parts.clear();
            for (k, &(s, e)) in units.iter().enumerate() {
                let slot = if glyph.rtl { n - 1 - k } else { k };
                let (s, e) = (glyph.start + s, glyph.start + e);
                parts.push((glyph.x + w * slot as f32, w, e > b0 && s < b1));
            }
            // visual order inside the glyph, so a span stays contiguous
            parts.sort_by(|a, b| a.0.total_cmp(&b.0));
            for &(x, w, hit) in &parts {
                if hit {
                    open = Some(open.map_or((x, x + w), |(lo, hi)| (lo.min(x), hi.max(x + w))));
                } else {
                    close(&mut open);
                }
            }
        }
        close(&mut open);
        out
    }
}

/// [`SpanIndex::highlight`] for a single question.
fn highlight_spans(
    glyphs: &[crate::mouse::GlyphSpan],
    text: &str,
    b0: usize,
    b1: usize,
) -> Vec<(f32, f32)> {
    SpanIndex::new(glyphs, text).highlight(b0, b1).collect()
}

/// Whether the first glyph over each byte of a line runs right to left.
fn rtl_bytes(run: &cosmic_text::LayoutRun) -> Vec<bool> {
    let mut rtl = vec![false; run.text.len()];
    for g in run.glyphs.iter().rev() {
        rtl[g.start..g.end].fill(g.level.is_rtl());
    }
    rtl
}

/// Left edge and width of the `past`-th cell after a shaped line's text, which
/// grows left from `anchor` when `rtl`. Both edges are rounded, so neighbours
/// share one: a rounded width beside a rounded position leaves a pixel of the
/// pane showing between two cells of the same colour.
fn cell_past_text(anchor: i32, past: usize, cell_w: f32, rtl: bool) -> (i32, i32) {
    let edge = |cells: usize| (cells as f32 * cell_w).round() as i32;
    let (near, far) = (edge(past), edge(past + 1));
    let left = if rtl { anchor - far } else { anchor + near };
    (left, far - near)
}

/// A cursor past the end of a mixed line can attach mid-line: after
/// `.txt` that ends an RTL paragraph, the next glyph is the Arabic that
/// precedes it, and shaped spaces are narrower than a cell. A full-cell
/// block there covers a letter, so narrow it to the free gap — at least
/// 2px, a caret — keeping the edge it attaches to (right for RTL, left
/// for LTR).
fn fit_past_end_cursor(x: i32, w: i32, rtl: bool, letters: &[(i32, i32)]) -> (i32, i32) {
    let (mut lo, mut hi) = (x, x + w);
    for &(l, r) in letters {
        if r - 1 <= lo || l + 1 >= hi {
            continue;
        }
        if rtl {
            lo = lo.max(r.min(hi - 2));
        } else {
            hi = hi.min(l.max(lo + 2));
        }
    }
    (lo, (hi - lo).max(2))
}

/// Raster ink of one laid-out glyph, in the same pixel space as `glyph.x`.
/// The advance box is the pen's slot; Cairo's joined letters draw outside it,
/// so a block sized to the slot covers the next letter's edge and misses
/// its own.
fn glyph_ink(
    atlas: &mut Atlas,
    fs: &mut FontSystem,
    cache: &mut SwashCache,
    glyph: &cosmic_text::LayoutGlyph,
) -> Option<(f32, f32)> {
    let phys = glyph.physical((0.0, 0.0), 1.0);
    let entry = atlas.entry(fs, cache, phys.cache_key)?;
    let w = entry.w as f32;
    if w <= 0.0 {
        return None;
    }
    Some((phys.x as f32 + entry.left as f32, w))
}

fn is_alef(c: char) -> bool {
    matches!(c, 'ا' | 'أ' | 'إ' | 'آ' | 'ٱ')
}

/// «لا» is one joined cluster even when the face emits two glyphs and the
/// alef's bitmap sits on the lam. Fold the pair into one span so the ink
/// is split from the right afterwards: lam on the right half, alef on the
/// left. A lone alef is not a ligature and stays where it was shaped.
fn merge_lam_alef(spans: Vec<crate::mouse::GlyphSpan>, text: &str) -> Vec<crate::mouse::GlyphSpan> {
    let mut out = Vec::with_capacity(spans.len());
    let mut i = 0;
    while i < spans.len() {
        let pair = spans.get(i + 1).and_then(|next| {
            let (a, b) = (&spans[i], next);
            let (first, second) = if a.start <= b.start { (a, b) } else { (b, a) };
            let alef = |span: &crate::mouse::GlyphSpan| {
                text[span.start..span.end]
                    .chars()
                    .find(|c| !crate::bidi::is_combining(*c))
                    .is_some_and(is_alef)
            };
            // Adjacent: «لا» and «لَا», lam's cluster ends where alef's starts.
            let adjacent = first.end == second.start
                && without_trailing_marks(&text[first.start..first.end]).ends_with('ل')
                && alef(second);
            // Contained: Amiri «لاً». Tanween on the alef makes HarfBuzz give
            // the lam bytes (3, 9) and the alef (5, 9), so the ranges share
            // an end and the adjacent test rejects the pair. The alef block
            // then overlaps the lam.
            let contained = second.start > first.start
                && second.end == first.end
                && alef(second)
                && is_lam_alef_cluster(&text[first.start..first.end]);
            (adjacent || contained).then(|| {
                let x = a.x.min(b.x);
                crate::mouse::GlyphSpan {
                    x,
                    w: (a.x + a.w).max(b.x + b.w) - x,
                    start: first.start,
                    end: first.end.max(second.end),
                    rtl: true,
                }
            })
        });
        if let Some(span) = pair {
            out.push(span);
            i += 2;
        } else {
            let g = &spans[i];
            out.push(crate::mouse::GlyphSpan {
                x: g.x,
                w: g.w,
                start: g.start,
                end: g.end,
                rtl: g.rtl,
            });
            i += 1;
        }
    }
    out
}

/// «لا» plus any marks on either letter, and nothing after the alef.
/// «لاً» and «لَا» both match; a longer word does not.
fn is_lam_alef_cluster(text: &str) -> bool {
    let text = without_trailing_marks(text);
    let mut bases = text.chars().filter(|c| !crate::bidi::is_combining(*c));
    bases.next() == Some('ل') && bases.next().is_some_and(is_alef) && bases.next().is_none()
}

/// Drop tashkeel that sits on the last base, so «لَ» still reads as lam.
fn without_trailing_marks(s: &str) -> &str {
    let mut end = s.len();
    while let Some(c) = s[..end].chars().next_back() {
        if !crate::bidi::is_combining(c) {
            break;
        }
        end -= c.len_utf8();
    }
    &s[..end]
}

/// Bases in a cluster. Marks and joiners stay on the letter before them,
/// so «بَ» is one and «لا» is two.
fn cluster_unit_count(cluster: &str) -> usize {
    let mut n = 0usize;
    let mut joined = false;
    for c in cluster.chars() {
        let glue = crate::bidi::is_combining(c)
            || c == '\u{200d}'
            || joined
            || matches!(c as u32, 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F);
        joined = c == '\u{200d}';
        if n == 0 || !glue {
            n += 1;
        }
    }
    n.max(1)
}

/// Cursor rectangle for the byte range. A single letter is the union of
/// its advance (the cell) and its ink, so a thin `l` or alef stays a block
/// and reh/seen still stick out of the cell. A ligature is the ink alone,
/// split from the right by [`highlight_spans`]: «ل» keeps the right half
/// of «لا» and «ا» the left half.
fn ink_cover(
    spans: &[crate::mouse::GlyphSpan],
    inks: &[(usize, usize, f32, f32)],
    text: &str,
    b0: usize,
    b1: usize,
) -> Option<(f32, f32)> {
    let mut adjusted = Vec::with_capacity(spans.len());
    for g in spans {
        let mut lo = f32::MAX;
        let mut hi = f32::MIN;
        for &(start, end, x, w) in inks {
            if end > g.start && start < g.end && w > 0.0 {
                lo = lo.min(x);
                hi = hi.max(x + w);
            }
        }
        let units = cluster_unit_count(&text[g.start..g.end]);
        let (x, w) = if hi > lo && units > 1 {
            (lo, hi - lo)
        } else if hi > lo {
            let left = lo.min(g.x);
            let right = hi.max(g.x + g.w);
            (left, right - left)
        } else {
            (g.x, g.w)
        };
        if w <= 0.0 {
            continue;
        }
        adjusted.push(crate::mouse::GlyphSpan {
            x,
            w,
            start: g.start,
            end: g.end,
            rtl: g.rtl,
        });
    }
    let parts = highlight_spans(&adjusted, text, b0, b1);
    let lo = parts.iter().map(|s| s.0).reduce(f32::min)?;
    let hi = parts.iter().map(|s| s.0 + s.1).reduce(f32::max)?;
    (hi > lo).then_some((lo, hi - lo))
}

/// Claude's prompt uses a logical cursor offset even though its output
/// cells are visual. Resolve that offset through the same permutation.
fn claude_logical_cursor_cell(cells: &[CellInfo], offset: usize) -> Option<usize> {
    // blanks after the text are no part of what Claude reordered
    let len = cells.iter().rposition(|c| c.c != ' ')? + 1;
    let cells = &cells[..len];
    let mut text = String::new();
    let mut owners = Vec::new();
    for cell in cells {
        cell.push_text(&mut text);
        owners.push((cell.col, cell.w));
        if let Some(marks) = &cell.zw {
            owners.extend(marks.iter().map(|_| (cell.col, 0)));
        }
    }
    let (_, order) = crate::bidi::restore_field_map(&text, cells.first()?.col)?;
    let mut logical = 0;
    for source in order {
        let &(col, width) = owners.get(source)?;
        if width > 0 && logical <= offset && offset < logical + width {
            return Some(col);
        }
        logical += width;
    }
    None
}

/// One visible cell, owned, so a mouse hit-test can drop the term lock
/// before shaping. Fields match what `draw_pane` feeds `CellInfo`.
pub struct SnapCell {
    pub col: usize,
    pub w: usize,
    pub c: char,
    pub zw: Vec<char>,
    pub fg: AnsiColor,
    pub bg: AnsiColor,
    pub flags: Flags,
}

impl SnapCell {
    fn of(col: usize, cell: &alacritty_terminal::term::cell::Cell) -> Self {
        Self {
            col,
            w: if cell.flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            },
            c: if cell.flags.intersects(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            },
            zw: cell.zerowidth().map(|z| z.to_vec()).unwrap_or_default(),
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags,
        }
    }
}

/// Cells of one viewport row, in grid order, wide spacers skipped.
pub fn snapshot_row<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    viewport_row: usize,
) -> Vec<SnapCell> {
    let content = term.renderable_content();
    let off = content.display_offset as i32;
    let mut cells = Vec::new();
    for cell in content.display_iter {
        let vrow = cell.point.line.0 + off;
        if vrow != viewport_row as i32 {
            continue;
        }
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        cells.push(SnapCell::of(cell.point.column.0, &cell));
    }
    cells
}

/// Cells of one grid line, including a history line above the viewport.
/// `line` is the grid's own index (`0` is the top of the screen when the
/// view is at the bottom; negative lines are scrollback).
pub fn snapshot_grid_line<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    line: i32,
) -> Vec<SnapCell> {
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line};
    let at = Line(line);
    if at < term.topmost_line() || at > term.bottommost_line() {
        return Vec::new();
    }
    let grid_row = &term.grid()[at];
    let mut cells = Vec::new();
    let mut col = 0;
    while col < term.columns() {
        let cell = &grid_row[Column(col)];
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            col += 1;
            continue;
        }
        cells.push(SnapCell::of(col, cell));
        col += 1;
    }
    cells
}

/// The shaped form of a bidi row: the segments `draw_line_bidi` draws,
/// plus the byte→column map a click needs to invert that shaping.
struct BidiPlan {
    segs: Vec<Seg>,
    /// Base-char bytes of the cursor, in the shaped string. Cleared when
    /// Claude restoration rewrites the line (the old mapping doesn't hold).
    #[cfg(test)]
    cursor_bytes: Option<(usize, usize)>,
    /// `(start, end, grid column)` in the shaped string.
    byte_cols: Vec<(usize, usize, usize)>,
    /// First column not part of the shaped run (trailing blanks).
    first_blank: usize,
}

fn byte_cols_of(text: &str, char_cols: &[usize]) -> Vec<(usize, usize, usize)> {
    let mut out = Vec::new();
    let mut b = 0usize;
    for (i, ch) in text.chars().enumerate() {
        let len = ch.len_utf8();
        let col = char_cols.get(i).copied().unwrap_or(0);
        out.push((b, b + len, col));
        b += len;
    }
    out
}

/// The direction a row is drawn in, and the one it has to be marked with.
/// A piece that was given none (a field of a table, a column) finds its own,
/// and needs no mark where its first letter says the same: the mark would
/// only change its cache key. Claude's rows are restored to the order of
/// their first letter.
fn settled_dir(segs: &[Seg], claude: bool, dir: ParagraphDir) -> (ParagraphDir, ParagraphDir) {
    if dir != ParagraphDir::Default {
        return (dir, dir);
    }
    let chars = segs.iter().flat_map(|s| s.text.chars());
    let first = auto_paragraph_dir(chars.clone());
    let own = if claude { first } else { row_dir(chars) };
    (own, if own == first { dir } else { own })
}

/// Trim trailing spaces and build the rich-text run. Claude's visual order
/// is restored before shaping, and the byte map follows that permutation
/// back to the grid column the program stored.
fn bidi_plan(
    cells: &[CellInfo],
    claude: bool,
    default_fg: (u8, u8, u8),
    cursor_col: Option<usize>,
    dir: ParagraphDir,
    digits: crate::config::DigitShaping,
) -> Option<BidiPlan> {
    let mut end = cells.len();
    while end > 0 && cells[end - 1].c == ' ' {
        end -= 1;
    }
    if end == 0 {
        return None;
    }
    let first_blank = if end < cells.len() {
        cells[end].col
    } else {
        let last = &cells[end - 1];
        last.col + last.w
    };

    // #31 display digit shaping: "arabic" always, "context" only on rows that
    // carry Arabic letters. Display-only — the grid keeps logical ASCII digits,
    // and the conversion is 1:1 per char so the column map still holds.
    let shape_digits = shapes_digits(digits, &cells[..end]);

    let mut segs: Vec<Seg> = Vec::new();
    let mut cur_bytes: Option<(usize, usize)> = None;
    let mut nbytes = 0usize;
    let mut char_cols: Vec<usize> = Vec::new();
    let mut full = String::new();
    for ci in &cells[..end] {
        let mut piece = String::new();
        ci.push_text(&mut piece);
        if shape_digits {
            piece = piece.chars().map(arabic_digit).collect();
        }
        // the cursor covers the base char only; combining marks sit on it
        // but aren't part of the highlight range. Measured after shaping so
        // the byte range matches the displayed (possibly wider) digit.
        if cursor_col == Some(ci.col) {
            let base_len = piece.chars().next().map_or(0, |c| c.len_utf8());
            cur_bytes = Some((nbytes, nbytes + base_len));
        }
        for _ in piece.chars() {
            char_cols.push(ci.col);
        }
        nbytes += piece.len();
        full.push_str(&piece);
        match segs.last_mut() {
            Some(s) if s.fg == ci.fg && s.style == ci.style => s.text.push_str(&piece),
            _ => segs.push(Seg {
                text: piece,
                fg: ci.fg,
                style: ci.style,
            }),
        }
    }
    if segs.is_empty() {
        return None;
    }

    // Claude mode: the cells hold Claude's pre-reversed VISUAL order.
    // Restore logical so cosmic-text's BiDi shows it right. Per-cell
    // colors can't survive the reordering (EasyTer draws these lines in
    // the default FG too), and the cursor byte-mapping no longer holds.
    let mut dir = dir;
    let mut byte_cols = if claude {
        if let Some((fixed, idx)) = crate::bidi::restore_bidi_map(&full) {
            dir = restored_dir(&full, &fixed);
            segs = vec![Seg::plain(fixed.clone(), default_fg)];
            cur_bytes = None;
            let mut out = Vec::new();
            let mut b = 0usize;
            for (i, ch) in fixed.chars().enumerate() {
                let len = ch.len_utf8();
                let col = idx
                    .get(i)
                    .and_then(|&o| char_cols.get(o))
                    .copied()
                    .unwrap_or(0);
                out.push((b, b + len, col));
                b += len;
            }
            out
        } else {
            byte_cols_of(&full, &char_cols)
        }
    } else {
        byte_cols_of(&full, &char_cols)
    };
    // Isolates hide their letters from the first-strong rule, so a Default
    // paragraph keeps the direction the unisolated text had.
    let (order, marked) = settled_dir(&segs, claude, dir);
    dir = marked;
    if let Some(map) = technical::isolate(&mut segs, (!claude).then_some(order), false) {
        dir = order;
        for (start, end, _) in &mut byte_cols {
            map.range(start, end);
        }
        if let Some((start, end)) = &mut cur_bytes {
            map.range(start, end);
        }
    }
    // SCP base direction. Only a non-default direction prepends a mark,
    // so an ordinary Arabic row keeps the cache key it had before SCP.
    // The mark is not a cell; it maps to the first real column so a
    // click on a cluster that absorbed it still hits that cell.
    if let Some(mark) = base_direction_mark(dir) {
        let n = mark.len_utf8();
        let first_col = byte_cols.first().map(|&(_, _, c)| c).unwrap_or(0);
        if let Some(seg) = segs.first_mut() {
            seg.text.insert(0, mark);
        }
        if let Some((a, b)) = cur_bytes.as_mut() {
            *a += n;
            *b += n;
        }
        for (start, end, _) in &mut byte_cols {
            *start += n;
            *end += n;
        }
        byte_cols.insert(0, (0, n, first_col));
    }
    Some(BidiPlan {
        segs,
        #[cfg(test)]
        cursor_bytes: cur_bytes,
        byte_cols,
        first_blank,
    })
}

/// Pixels at 100% scaling, like every size here: 16 is the 12 points Windows
/// Terminal opens with.
pub const DEFAULT_FONT_SIZE: f32 = 16.0;
/// Comfortable reading sizes, before text-scale and DPI multipliers. The old
/// 40-point ceiling made large-print use needlessly difficult; 72 leaves room
/// for presentations and accessibility without allowing an unusable infinity.
pub const MIN_FONT_SIZE: f32 = 8.0;
pub const MAX_FONT_SIZE: f32 = 72.0;

/// Clamp a configured size plus live zoom to the supported point range.
pub fn clamp_font_points(points: f32) -> f32 {
    points.clamp(MIN_FONT_SIZE, MAX_FONT_SIZE)
}
// bundled so connected Arabic works from a fresh clone (same fonts EasyTer
// ships) — bold included, so Arabic bold is a real weight, not a fake
const AMIRI: &[u8] = include_bytes!("../fonts/Amiri-Regular.ttf");
const AMIRI_BOLD: &[u8] = include_bytes!("../fonts/Amiri-Bold.ttf");
// a MONOSPACED Arabic font, so the Arabic-font setting has a terminal-fit
// choice on any PC. Loaded, never imposed: Auto stays the default. Only the
// regular weight ships (~260 KB); bold Arabic in it uses the regular face.
const KAWKAB_MONO: &[u8] = include_bytes!("../fonts/KawkabMono-Regular.ttf");
// the icons prompts and file listers print from Unicode's private area. Which
// picture such a code means is only agreed on by Nerd Fonts, so a terminal
// font without them must not send the search to whatever font claims the code
const SYMBOLS: &[u8] = include_bytes!("../fonts/SymbolsNerdFontMono-Regular.ttf");
const SYMBOLS_FAMILY: &str = "Symbols Nerd Font Mono";
// Windows has no country flags; its emoji font draws two letters
const FLAGS: &[u8] = include_bytes!("../fonts/NotoColorEmoji-flagsonly.ttf");
const FLAGS_FAMILY: &str = "Noto Color Emoji Flags";
// the interface's own icons (`icons.rs`)
const ICONS: &[u8] = include_bytes!("../fonts/BayanIcons.ttf");
const ICONS_FAMILY: &str = "Bayan Icons";

/// The bundled fonts. They stay in the program file: a copy on the heap would
/// be megabytes more in every window.
fn load_bundled(db: &mut cosmic_text::fontdb::Database) {
    for font in [AMIRI, AMIRI_BOLD, KAWKAB_MONO, SYMBOLS, FLAGS, ICONS] {
        db.load_font_source(cosmic_text::fontdb::Source::Binary(std::sync::Arc::new(
            font,
        )));
    }
}

/// The bundled font for a character no installed font can be trusted with.
fn symbol_family(c: char) -> Option<&'static str> {
    match c {
        c if crate::icons::RANGE.contains(&c) => Some(ICONS_FAMILY),
        '\u{e000}'..='\u{f8ff}' | '\u{f0000}'..='\u{f1fff}' => Some(SYMBOLS_FAMILY),
        '\u{1f1e6}'..='\u{1f1ff}' => Some(FLAGS_FAMILY),
        _ => None,
    }
}

/// Does the installed `family` draw `c` itself?
fn family_has(db: &cosmic_text::fontdb::Database, family: &str, c: char) -> bool {
    use cosmic_text::skrifa::{FontRef, MetadataProvider};
    db.faces()
        .find(|f| f.families.iter().any(|(n, _)| n == family))
        .and_then(|f| {
            db.with_face_data(f.id, |data, index| {
                FontRef::from_index(data, index).is_ok_and(|f| f.charmap().map(c).is_some())
            })
        })
        .unwrap_or(false)
}

/// Popular families the font list puts after the bundled ones, when they are
/// installed.
const FONT_CANDIDATES: &[&str] = &[
    "JetBrainsMono Nerd Font",
    "JetBrainsMono Nerd Font Mono",
    "FiraCode Nerd Font",
    "Cascadia Code NF",
    "Cascadia Mono NF",
    "CaskaydiaCove Nerd Font Mono",
    "MesloLGS NF",
    "Iosevka",
    "Consolas",
    "Courier New",
];

/// The terminal font: the user's choice when it is installed or bundled,
/// otherwise the default, which is always there.
fn pick_family(db: &mut cosmic_text::fontdb::Database, preferred: Option<&str>) -> String {
    use crate::bundled_fonts::{load, DEFAULT};
    if let Some(p) = preferred.filter(|p| load(db, p)) {
        return p.to_string();
    }
    load(db, DEFAULT);
    DEFAULT.to_string()
}

#[cfg(test)]
fn base_attrs<'a>() -> Attrs<'a> {
    Attrs::new().family(Family::Name("Consolas"))
}

/// Letters a font must map to count as an Arabic font: beh, ain, heh, yeh
/// and lam-alef's lam. A font with one stray Arabic glyph (a symbol font,
/// a Latin font with a currency sign) does not pass.
const ARABIC_PROBE: [char; 5] = ['ب', 'ع', 'ه', 'ي', 'ل'];

/// Does `face` (raw data + collection index) map every probe letter?
fn data_covers_arabic(data: &[u8], index: u32) -> bool {
    use cosmic_text::skrifa::{FontRef, MetadataProvider};
    FontRef::from_index(data, index).is_ok_and(|f| {
        let cmap = f.charmap();
        ARABIC_PROBE.iter().all(|&c| cmap.map(c).is_some())
    })
}

/// Is `family` installed with at least one face that draws Arabic?
fn face_covers_arabic(db: &cosmic_text::fontdb::Database, family: &str) -> bool {
    db.faces()
        .filter(|f| f.families.iter().any(|(n, _)| n == family))
        .any(|f| db.with_face_data(f.id, data_covers_arabic).unwrap_or(false))
}

/// Does every upright face of `family` draw Arabic? Windows may keep an old
/// version for all users beside a newer one of the user's own, and the name
/// finds either.
fn upright_covers_arabic(db: &cosmic_text::fontdb::Database, family: &str) -> bool {
    face_covers_arabic(db, family)
        && db
            .faces()
            .filter(|f| f.style == Style::Normal && f.families.iter().any(|(n, _)| n == family))
            .all(|f| db.with_face_data(f.id, data_covers_arabic).unwrap_or(false))
}

/// Can the terminal font draw its own Arabic? Two versions of it that disagree
/// give way to the bundled copy, when there is one.
fn settle_own_arabic(db: &mut cosmic_text::fontdb::Database, family: &str) -> bool {
    use crate::bundled_fonts::{replace, FAMILIES};
    if face_covers_arabic(db, family)
        && !upright_covers_arabic(db, family)
        && FAMILIES.iter().any(|f| f.name == family)
    {
        replace(db, family);
    }
    upright_covers_arabic(db, family)
}

/// The Arabic font named in the settings. An installed copy from before the
/// family had Arabic gives way to the bundled one, which has it.
fn load_chosen_arabic(db: &mut cosmic_text::fontdb::Database, family: &str) {
    use crate::bundled_fonts::{load, replace, FAMILIES};
    load(db, family);
    let ours = FAMILIES.iter().find(|f| f.name == family);
    if ours.is_some_and(|f| data_covers_arabic(f.regular(), 0))
        && !upright_covers_arabic(db, family)
    {
        replace(db, family);
    }
}

/// The bundled Arabic for a terminal font without any, made usable: an
/// installed copy of the same name may be a version from before it had Arabic.
fn load_auto_arabic(db: &mut cosmic_text::fontdb::Database) -> &'static str {
    use crate::bundled_fonts::{load, replace, ARABIC};
    load(db, ARABIC);
    if !upright_covers_arabic(db, ARABIC) {
        replace(db, ARABIC);
    }
    ARABIC
}

/// The nearest a face gets to `want`: anywhere along its weight axis, or its
/// own weight without one.
fn reach(own: u16, axis: Option<(u16, u16)>, want: u16) -> u16 {
    match axis {
        Some((min, max)) if min <= max && own != want => want.clamp(min, max),
        _ => own,
    }
}

/// The weight nearest to `want` that `family` can draw. cosmic-text passes
/// over a font with no such face and no weight axis, so a bold of 600 in a
/// font with 400 and 700, or a bold icon, would come from another font.
fn drawable_weight(db: &cosmic_text::fontdb::Database, family: &str, want: u16) -> u16 {
    use cosmic_text::skrifa::{raw::types::Tag, FontRef, MetadataProvider};
    let mut nearest: Option<u16> = None;
    for face in db.faces() {
        if !face.families.iter().any(|(n, _)| n == family) {
            continue;
        }
        let variable = db.with_face_data(face.id, |data, index| {
            let font = FontRef::from_index(data, index).ok()?;
            let axis = font.axes().get_by_tag(Tag::new(b"wght"))?;
            Some((axis.min_value() as u16, axis.max_value() as u16))
        });
        let has = reach(face.weight.0, variable.flatten(), want);
        if has == want {
            return want;
        }
        if nearest.is_none_or(|w: u16| has.abs_diff(want) < w.abs_diff(want)) {
            nearest = Some(has);
        }
    }
    nearest.unwrap_or(want)
}

/// Does `family` have italics, but none for Arabic? Cascadia is so: asked for
/// its italic, an Arabic word would leave the font for any other that has it.
fn italic_lacks_arabic(db: &cosmic_text::fontdb::Database, family: &str) -> bool {
    let mut italics = db
        .faces()
        .filter(|f| f.style != Style::Normal && f.families.iter().any(|(n, _)| n == family))
        .peekable();
    italics.peek().is_some()
        && !italics.any(|f| db.with_face_data(f.id, data_covers_arabic).unwrap_or(false))
}

/// A family name worth listing: not a vertical-writing alias ("@MS Gothic")
/// and not empty.
fn listable_family(name: &str) -> bool {
    !name.is_empty() && !name.starts_with('@')
}

/// Every installed family that draws Arabic, sorted, the bundled ones
/// included. One cmap lookup per face, across every face on the system,
/// so it runs once per process: fonts installed while Bayan runs appear
/// after a restart, as in other Windows apps.
fn arabic_families(db: &cosmic_text::fontdb::Database) -> Vec<String> {
    static CACHE: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let mut out: Vec<String> = db
                .faces()
                .filter(|f| db.with_face_data(f.id, data_covers_arabic).unwrap_or(false))
                .filter_map(|f| f.families.first().map(|(n, _)| n.clone()))
                .filter(|n| listable_family(n))
                .collect();
            out.extend(
                crate::bundled_fonts::FAMILIES
                    .iter()
                    .filter(|f| data_covers_arabic(f.regular(), 0))
                    .map(|f| f.name.to_string()),
            );
            out.sort_by_key(|n| n.to_lowercase());
            out.dedup();
            out
        })
        .clone()
}

/// The font cycler's list: the bundled fonts first, then the known ones that
/// are installed, then every other installed MONOSPACED family
/// alphabetically — so a font the user installs (Ubuntu Mono, Kawkab Mono,
/// Noto Sans Mono…) shows up without Bayan having heard of it.
fn monospace_choices(db: &cosmic_text::fontdb::Database, current: &str) -> Vec<String> {
    let known = FONT_CANDIDATES
        .iter()
        .copied()
        .filter(|c| crate::bundled_fonts::installed(db, c));
    let mut out: Vec<String> = crate::bundled_fonts::FAMILIES
        .iter()
        .map(|f| f.name)
        .chain(known)
        .map(str::to_string)
        .collect();
    let mut rest: Vec<String> = db
        .faces()
        .filter(|f| f.monospaced)
        .filter_map(|f| f.families.first().map(|(n, _)| n.clone()))
        .filter(|n| listable_family(n) && !out.contains(n))
        .collect();
    rest.sort_by_key(|n| n.to_lowercase());
    rest.dedup();
    out.extend(rest);
    if !out.iter().any(|c| c == current) {
        out.insert(0, current.to_string());
    }
    out
}

// text style bits carried per segment (baked into the shaped run)
pub(crate) const ST_BOLD: u8 = 1;
pub(crate) const ST_ITALIC: u8 = 2;
pub(crate) const ST_UNDERLINE: u8 = 4;
pub(crate) const ST_STRIKE: u8 = 8;
/// Underline kind beside ST_UNDERLINE: 0 single, then the SGR 4:x styles.
const UL_SHIFT: u8 = 4;
const UL_KIND: u8 = 0b0111 << UL_SHIFT;
/// Interface text in the terminal's font: a command, a path, a preview.
pub(crate) const ST_MONO: u8 = 0b1000_0000;
const UL_DOUBLE: u8 = 1;
const UL_CURLY: u8 = 2;
const UL_DOTTED: u8 = 3;
const UL_DASHED: u8 = 4;

/// One rich-text segment: text + color + style.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) struct Seg {
    text: String,
    fg: (u8, u8, u8),
    style: u8,
}

impl Seg {
    fn plain(text: impl Into<String>, fg: (u8, u8, u8)) -> Self {
        Seg {
            text: text.into(),
            fg,
            style: 0,
        }
    }
}

/// One shaped run, cached: shaping is the paint loop's dominant cost, and a
/// terminal redraws the same lines almost every frame. (M20 retired M18's
/// parallel rustybuzz path: cosmic-text 0.19 shapes through harfrust with
/// default OpenType features, so calt/liga fire in the ordinary Buffer.)
struct ShapedRun {
    buffer: Buffer,
    natw: f32,
    /// Ink box per cell byte range. Filled for the cursor during a frame and
    /// for the other cells on click. A new `RunKey` (the line changed) starts
    /// empty, so a stale box cannot outlive the text it was measured on.
    ink: std::collections::HashMap<(usize, usize), Option<(f32, f32)>>,
}

/// A run of the grid, shaped. A `Buffer` keeps about 430 bytes a letter, for
/// questions (where is this byte, what does the pointer touch) that a row
/// drawn on the grid never asks.
struct GridRun {
    natw: f32,
    glyphs: Box<[GridGlyph]>,
}

struct GridGlyph {
    key: cosmic_text::CacheKey,
    x: i32,
    y: f32,
    /// Its first byte in the run's text, which says its colour.
    start: u32,
}

/// What a grid run looks like without its colours: output that only changes
/// colour is not shaped again.
#[derive(Clone, PartialEq, Eq, Hash)]
struct GridKey {
    text: String,
    /// Where each style ends, in bytes.
    styles: Vec<(u32, u8)>,
    align_left: bool,
    size: u32,
    ui_text: bool,
}

/// [`CACHE_CHARS`] for grid runs, in two generations as well.
#[derive(Default)]
struct GridRuns {
    hot: std::collections::HashMap<GridKey, GridRun>,
    cold: std::collections::HashMap<GridKey, GridRun>,
    /// Bytes of text in `hot`.
    held: usize,
}

impl GridRuns {
    fn turn_over(&mut self) {
        self.cold = std::mem::take(&mut self.hot);
        self.held = 0;
    }

    fn put(&mut self, key: GridKey, run: GridRun) {
        if self.hot.len() >= CACHE_CAP {
            self.turn_over();
        }
        self.held += key.text.len();
        self.hot.insert(key, run);
    }
}

/// What a frame drew for one bidi row, so a later click can measure ink
/// without shaping the line again. Not read by selection or search.
#[derive(Clone)]
struct RowShape {
    key: RunKey,
    cells: Vec<(usize, usize, usize)>,
    text_x0: i32,
    scale: f32,
}

/// Cache key: the exact rich-text content (text + color + style) + alignment.
type RunKey = (Vec<Seg>, bool, bool, u32, bool);

fn run_chars(key: &RunKey) -> usize {
    key.0.iter().map(|seg| seg.text.chars().count()).sum()
}

/// For maps looked up for every cell or glyph of every frame. Their keys are
/// places on the screen, colours and glyphs, never a program's text.
type FastMap<K, V> = rustc_hash::FxHashMap<K, V>;

type ContrastCache = FastMap<((u8, u8, u8), (u8, u8, u8)), (u8, u8, u8)>;
const CONTRAST_CACHE_CAP: usize = 4096;
/// Visual x, width, logical RTL. One box for nearly every cell, so it is kept
/// in the map: a screen of Arabic had 10,000 lists made and freed per frame.
type CellGeometry = smallvec::SmallVec<[(i32, i32, bool); 1]>;
type RowHit = (i32, i32, usize, bool); // x, width, column, logical RTL
type GridPoint = alacritty_terminal::index::Point;

struct ClaudeDraftRow {
    content: std::ops::Range<usize>,
    wraps_word: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct VisualSelection {
    pub(crate) points: std::collections::BTreeSet<GridPoint>,
    pub(crate) logical: Vec<GridPoint>,
    pub(crate) claude_word_wraps: std::collections::BTreeSet<alacritty_terminal::index::Line>,
}

/// The stored visual range, only while the native selection still matches
/// the snapshot it was built from. One implementation for the pane query
/// and the copy/seed intents that validate under the term lock.
pub(crate) fn validated_visual<'a>(
    native: Option<&alacritty_terminal::selection::Selection>,
    stored: Option<&'a (alacritty_terminal::selection::Selection, VisualSelection)>,
) -> Option<&'a VisualSelection> {
    let (snapshot, visual) = stored?;
    (native == Some(snapshot)).then_some(visual)
}

/// Generational cap: on overflow the hot map becomes the cold one and a
/// fresh hot map starts — the working set survives, stale runs age out
/// without a clear-everything stall (EasyTer's LRU lesson, generational).
const CACHE_CAP: usize = 4096;
/// The same turn-over by text: a shaped letter takes about 430 bytes, so the
/// two maps held over 100 MB of lines nobody sees after a long output. Checked
/// between frames, where what is on screen moves back from the cold map.
const CACHE_CHARS: usize = 24 * 1024;
/// Shaped words kept for the lines that are new. Past this many, a frame starts
/// by dropping those no line asked for since the last time.
const CACHE_WORDS: usize = 4096;

pub struct Renderer {
    /// Presentation-only word wrapping. Packed columns identify the original
    /// viewport cell; the PTY grid and copied text are never rewritten.
    flow_rows: std::collections::HashMap<(Rect, usize), usize>,
    flow_cells: FastMap<(Rect, usize, usize), (usize, usize)>,
    cell_geometry: FastMap<(Rect, usize, usize), CellGeometry>,
    row_hits: FastMap<(Rect, usize), Vec<RowHit>>,
    pane_offsets: std::collections::HashMap<Rect, i32>,
    rtl_rows: std::collections::HashSet<(Rect, usize)>,
    whole_bidi_rows: std::collections::HashMap<(Rect, usize), bool>,
    restored_columns: FastMap<(Rect, usize, usize), (usize, usize)>,
    claude_draft_rows: std::collections::HashMap<(Rect, usize), ClaudeDraftRow>,
    /// Ink union for clicks and the cursor block. Never copied into
    /// `cell_geometry`: selection and search draw one rect per span there,
    /// and a second box on an Arabic cell darkens it twice.
    click_boxes: FastMap<(Rect, usize, usize), (i32, i32, bool)>,
    row_shape: std::collections::HashMap<(Rect, usize), RowShape>,
    /// Cells whose ink was measured since `begin_frame`. A paint measures
    /// the cursor cell only; the rest wait for a click.
    ink_cells: u32,
    mapping_context: Option<(Rect, usize)>,
    /// which caption button the pointer is over (0..2) — hover feedback
    pub hover_caption: Option<usize>,
    /// The button of the search under the pointer.
    pub hover_find: Option<usize>,
    /// pointer over the settings gear
    pub hover_gear: bool,
    /// pointer over the session.json quick-access button
    pub hover_tabs_button: bool,
    /// The side panel's button is under the pointer / the panel is open.
    pub hover_side_button: bool,
    pub side_open: bool,
    /// its width in pixels, 0 while it is closed
    pub side_w: i32,
    /// Optional short cursor trail, read from config when this renderer is
    /// built. A trail change rebuilds through the cursor plan.
    pub cursor_trail: bool,
    trail: Option<Trail>,
    /// The cursor as last drawn, and the pane it was in.
    trail_cursor: Option<(Rect, Rect)>,
    /// Inactive-pane overlay alpha (0..=120), read from config at build.
    /// High Contrast scales it to its own stronger dim. A change rebuilds.
    inactive_dim: u32,
    /// Free pixels to the left of a pane's grid, for the command lights.
    pub(crate) light_room: i32,
    /// Bar/underline cursor thickness percent (100 = historical), read from
    /// config at build. A change rebuilds.
    cursor_thickness: u32,
    /// Cursor colour override, read from config at build. None keeps the
    /// theme-derived colour. A change rebuilds.
    cursor_color_override: Option<(u8, u8, u8)>,
    /// Whether an unfocused pane draws a hollow outline cursor, read from
    /// config at build. A change rebuilds.
    unfocused_cursor_hollow: bool,
    /// Render bold text in the bright palette (bold-as-bright), read from
    /// config at build. A change rebuilds.
    bold_as_bright: bool,
    /// High Contrast cell-text contrast floor, read from config at build
    /// (default 4.5). A change rebuilds and clears the contrast cache.
    min_contrast: f32,
    /// CSS-style weight for bold terminal text (default 700), read from config
    /// at build. A change rebuilds (the shaped-run cache starts fresh).
    bold_weight: u16,
    /// [`drawable_weight`] of `bold_weight`, by family.
    bold_weights: std::cell::RefCell<std::collections::HashMap<String, u16>>,
    /// Display digit shaping (default none), read from config at build. A
    /// change rebuilds. Display-only — the grid keeps logical ASCII digits.
    digit_shaping: crate::config::DigitShaping,
    /// End of the tabs in the last painted bar, shared with menu hit testing.
    tabs_end: i32,
    /// IME composition text, drawn at the focused cursor. winit keeps the
    /// IME's own composition window hidden, so this is the only place
    /// the text being composed shows.
    pub preedit: Option<String>,
    /// The compose box's lines, shaped.
    compose_text: compose::Shaped,
    /// The focused cursor's box from the last frame (x, y, w, h): where
    /// the IME candidate window should sit.
    pub ime_spot: Option<(i32, i32, i32, i32)>,
    /// How wide the administrator mark in the bar is, 0 without one.
    badge_w: i32,
    font_system: FontSystem,
    cache: SwashCache,
    metrics: Metrics,
    terminal_metrics: Metrics,
    terminal_cell_w: f32,
    dpi_scale: f32,
    /// Accessibility text size (1.0 at 100%, up to 2.25). 1.0 when
    /// `follow_system_text_size` is off. Independent of `dpi_scale`.
    system_text_scale: f32,
    /// Windows High Contrast is on. Chrome paints [`Self::chrome`].
    high_contrast: bool,
    /// High Contrast is on and the grid follows it (fg/bg/selection/cursor).
    grid_follows_hc: bool,
    chrome: crate::a11y::ChromeColors,
    /// Every colour the interface is drawn in.
    pub(crate) skin: Skin,
    /// `(fg, bg) -> adjusted fg` for High Contrast cell text. Cleared with
    /// the renderer, so a theme change cannot serve a stale pair.
    contrast_cache: ContrastCache,
    cache_hot: std::collections::HashMap<RunKey, ShapedRun>,
    cache_cold: std::collections::HashMap<RunKey, ShapedRun>,
    /// Characters in `cache_hot`, for [`CACHE_CHARS`].
    hot_chars: usize,
    grid_runs: GridRuns,
    pub atlas: Atlas,
    family: String,
    /// the family Arabic runs in the terminal use; `None` keeps the
    /// terminal font's own Arabic (the behaviour before this setting)
    arabic_family: Option<String>,
    /// What draws Arabic on Auto, when the terminal font has none.
    auto_arabic: Option<&'static str>,
    /// See [`italic_lacks_arabic`].
    arabic_upright: bool,
    /// Window chrome is being drawn (between `use_ui_metrics(true)` and
    /// `(false)`): Arabic in it uses the proportional UI font.
    ui_text: bool,
    // theme (config-overridable; defaults are EasyTer's heritage colors)
    pub bg: (u8, u8, u8),
    fg: (u8, u8, u8),
    palette: [(u8, u8, u8); 16],
    /// ligatures on: ASCII shapes as one run (harfrust forms -> => != ...).
    /// off: ASCII shapes per cell, so no substitutions can occur.
    ligatures: bool,
    /// hide-tab-bar-with-one-tab, resolved per frame by the app (the
    /// renderer can't know the tab count)
    bar_hidden: bool,
    /// the active group's chip at the bar's leading edge (`set_group_chip`)
    group_chip: Option<(String, bool)>,
    pub cell_w: f32,
    pub cell_h: f32,
    /// Pixels from the row being painted to the next.
    row_px: u32,
    /// tab under the pointer, so a truncated title can show the rest
    pub hover_tab: Option<usize>,
    /// Phase 3: the one hover tooltip (target + hover clock). The app
    /// retargets it on mouse move; draw_tip paints it once the delay runs.
    pub tip: Option<crate::tooltip::Tip>,
    /// Phase 4f: tabs on screen, stamped by draw_chrome. One tab hides
    /// the prev/next pair and reclaims its space.
    pub tabs_hidden: usize,
    /// x of the insertion caret for an engaged tab reorder drag (Phase C2)
    pub drag_tab_x: Option<i32>,
    /// rect of the pane a swap drag would drop onto, outlined (Phase C3a)
    pub pane_swap_rect: Option<Rect>,
    /// M44: hint-jump chips `(pane rect, viewport row, logical col, label)`,
    /// set while hints are armed and cleared with them. Empty on a still
    /// frame, so the overlay costs nothing when idle (M14).
    pub hint_chips: Vec<(Rect, usize, usize, String, bool)>,
    /// Pixels the settings ledger's row region is scrolled up. The theme
    /// tile, header, search and footer stay fixed; only the rows below the
    /// theme tile move. Clamped to `settings_scroll_max` by every layout pass.
    pub settings_scroll: i32,
    /// The page of the settings card that is open.
    pub settings_page: usize,
    /// The largest valid `settings_scroll` for the last layout (0 when the
    /// whole page fits). The wheel and page keys clamp against it.
    pub settings_scroll_max: i32,
    /// How far the shortcuts editor is scrolled. Every layout clamps it.
    pub shortcuts_scroll: i32,
    /// Row height and viewport height of the last settings layout, so the
    /// wheel and page keys scroll without laying it out again.
    pub settings_rowh: i32,
    pub settings_view_h: i32,
    /// The one sentence of the side panel's list and its width, and its lines.
    side_sentence: ((String, i32), Vec<String>),
    /// The notes of the settings, broken into lines for a width.
    settings_notes: std::collections::HashMap<(&'static str, i32), Vec<&'static str>>,
    /// UI/UX 2a: alpha of terminal CONTENT backgrounds on a composition
    /// (no-redirection-bitmap) window. 255 = opaque, the historical look.
    /// Chrome, margins and popups never read this.
    pub content_alpha: u8,
    /// fitted tab titles, keyed by (title, avail bits). A still frame must
    /// not re-measure prefixes into the shaped-run cache.
    title_fit: std::collections::HashMap<(String, u32), String>,
    /// The buttons of the confirm card on screen, in the order of its hint,
    /// and the one under the pointer. Empty while no card is drawn.
    card_buttons: Vec<Rect>,
    card_hover: Option<usize>,
}

/// Around the label of a confirm card's button, and between two buttons.
const CARD_BUTTON_PAD: f32 = 16.0;
const CARD_BUTTON_GAP: f32 = 10.0;
/// Around the text of a quote on a card.
const QUOTE_PAD: f32 = 10.0;
/// A dialog's title beside the text under it.
const DIALOG_TITLE: f32 = 1.15;

/// The name under a quick action's icon, beside the menu's other text.
const QUICK_TEXT: f32 = 0.86;

/// What a menu row needs room for ([`Renderer::menu_width`]).
pub struct MenuNeed<'a> {
    pub label: &'a str,
    pub hint: &'a str,
    pub end: MenuEnd,
    pub quick: bool,
}

/// What the top right corner of the terminal shows.
pub enum Corner<'a> {
    Find {
        query: &'a str,
        regex: bool,
        /// `2/17`, or why there is none.
        count: String,
    },
    /// The keys of copy mode.
    Hint(&'a str),
}

/// The buttons of the search: a pattern instead of plain text, the match
/// before, the one after, and close.
pub const FIND_BUTTONS: [char; 4] = [
    crate::icons::REGEX,
    crate::icons::UP,
    crate::icons::DOWN,
    crate::icons::CLOSE,
];

pub struct FindLayout {
    pub card: Rect,
    pub field: Rect,
    /// Empty where the window has no room for it.
    pub buttons: [Rect; FIND_BUTTONS.len()],
}

impl FindLayout {
    /// The button under the pointer, or none of them (`Some(None)`) when it
    /// is on the card. `None` is off the card.
    pub fn hit(&self, px: f64, py: f64) -> Option<Option<usize>> {
        if !rect_hit(self.card, px, py) {
            return None;
        }
        Some(self.buttons.iter().position(|&b| rect_hit(b, px, py)))
    }
}

/// What closes a menu row that has no shortcut.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum MenuEnd {
    Nothing,
    Arrow,
    Colors,
}

/// One row of the palette or the right-click menu: what it does, and the
/// shortcut that does the same (empty when there is none).
pub struct MenuRow {
    pub label: String,
    pub hint: String,
    /// Phase 4a: a group divider — a hairline, never selectable.
    pub separator: bool,
    /// One of the first few actions, side by side with the icon over the
    /// name.
    pub quick: bool,
    /// Phase 4b: a destructive action (Close pane), in the warning ink.
    pub destructive: bool,
    /// From the bundled symbol font ([`crate::menu::icon`]).
    pub icon: Option<char>,
    /// The row opens a menu of its own.
    pub submenu: bool,
    /// It acts on the list and is none of the results the foot line counts.
    pub aside: bool,
    /// A theme's background and four of its colours.
    pub swatch: Option<[(u8, u8, u8); 5]>,
}

impl MenuRow {
    pub(crate) fn shape(&self) -> crate::menu::Shape {
        match (self.separator, self.quick) {
            (true, _) => crate::menu::Shape::Rule,
            (_, true) => crate::menu::Shape::Quick,
            _ => crate::menu::Shape::Row,
        }
    }
}

/// What a card's button does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Main,
    Danger,
    Plain,
}

/// The fill of a button that ends or deletes something, under white.
const DANGER_FILL: (u8, u8, u8) = (0xb9, 0x35, 0x3b);

/// A swatch for a theme's row: its ground, red, green, blue and yellow.
pub fn swatch(bg: (u8, u8, u8), palette: &[(u8, u8, u8); 16]) -> [(u8, u8, u8); 5] {
    [bg, palette[1], palette[2], palette[4], palette[3]]
}

/// Copy for the paste-confirm card. Grouped so `draw_paste_guard` stays
/// under clippy's argument limit.
pub struct PasteCard<'a> {
    pub lines: usize,
    pub chars: usize,
    pub reason: &'a str,
    /// One row per entry. A paste shows one elided row; a plugin command
    /// shows its whole payload, wrapped (R-03). A Lua file uses the same
    /// rows so the card shows the source being approved.
    pub preview: &'a [String],
    /// Replaces the "Paste N lines?" title. Lua approval uses it; a paste
    /// leaves it empty and keeps the original question.
    pub heading: Option<&'a str>,
    /// Replaces the key hint under the preview. `None` keeps the default
    /// "Enter confirm · Esc cancel"; edit mode and editable cards use it.
    pub hint: Option<&'a str>,
}

/// Hint under the command palette. The number is the filtered list the
/// caller is about to draw and index, not a fixed action count.
/// Top-left of a popup of `size` opened at `anchor` inside `frame`. The
/// UI reads right to left, so the menu opens to the LEFT of the pointer and
/// below it, flips right when there is no room on the left, flips up when
/// there is none below, and is finally clamped inside the window.
pub fn menu_origin(anchor: (f64, f64), size: (i32, i32), frame: (i32, i32)) -> (i32, i32) {
    let (ax, ay) = (anchor.0.round() as i32, anchor.1.round() as i32);
    let (w, h) = size;
    let (fw, fh) = frame;
    // Arabic opens to the LEFT of the pointer, English to the right; each
    // flips when there is no room on its side
    let x = if crate::lang::rtl() {
        if ax - w >= 0 {
            ax - w
        } else {
            ax
        }
    } else if ax + w <= fw {
        ax
    } else {
        ax - w
    };
    // with no room below or above, as near the pointer as the window lets it
    let y = if ay + h > fh && ay >= h { ay - h } else { ay };
    (x.clamp(0, (fw - w).max(0)), y.clamp(0, (fh - h).max(0)))
}

/// The anchor [`menu_origin`] turns back into `origin` for a menu `w` wide.
/// A right-to-left menu hangs from its right edge.
pub fn menu_anchor_for(origin: (f64, f64), w: i32) -> (f64, f64) {
    let edge = if crate::lang::rtl() { w as f64 } else { 0.0 };
    (origin.0 + edge, origin.1)
}

/// What the all-tabs button says when `hidden` tabs do not fit in the bar. The
/// button is three cells wide.
/// Widths for tabs that share `room`, each given as its narrowest and the
/// width it wants. The widest give way first, down to one width for all.
fn share_bar(tabs: &[(i32, i32)], room: i32) -> Vec<i32> {
    let at = |cap: i32| tabs.iter().map(move |&(low, want)| want.min(cap).max(low));
    let widest = tabs.iter().map(|t| t.1).max().unwrap_or(0);
    let (mut low, mut high) = (0, widest);
    while low < high {
        let mid = low + (high - low + 1) / 2;
        if at(mid).sum::<i32>() <= room {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    let mut widths: Vec<i32> = at(low).collect();
    if let [only] = &mut widths[..] {
        *only = (*only).min(room);
    }
    widths
}

fn hidden_tabs_badge(hidden: usize) -> String {
    format!("+{}", hidden.min(99))
}

pub(crate) fn palette_hint(count: usize) -> String {
    if count == 0 {
        crate::lang::tr("لا نتائج · Esc إغلاق", "No results · Esc close").to_string()
    } else {
        crate::lang::trf(
            "{n} نتيجة · Enter تشغيل · ↑↓ تنقّل · Esc إغلاق",
            "{n} results · Enter run · ↑↓ move · Esc close",
            &[("n", &count.to_string())],
        )
    }
}

impl Renderer {
    /// `extra_pts` is the live Ctrl+wheel zoom delta on top of the
    /// configured base size. Accessibility state is neutral, so a unit
    /// test does not pick up the machine's High Contrast theme.
    pub fn new(scale: f32, cfg: &crate::config::UserConfig, extra_pts: f32) -> Self {
        Self::with_a11y(scale, cfg, extra_pts, crate::a11y::A11ySnapshot::neutral())
    }

    /// `extra_pts` is the live Ctrl+wheel zoom delta on top of the
    /// configured base size. `a11y` is the last High Contrast / text-size
    /// read. DPI (`scale`) and the text-size multiplier stay separate.
    pub fn with_a11y(
        scale: f32,
        cfg: &crate::config::UserConfig,
        extra_pts: f32,
        a11y: crate::a11y::A11ySnapshot,
    ) -> Self {
        let mut font_system = crate::fonts::take();
        load_bundled(font_system.db_mut());
        let ligatures = cfg.ligatures.unwrap_or(true);
        let family = pick_family(font_system.db_mut(), cfg.font_family.as_deref());
        // only a family that is installed and draws Arabic; a stale name in
        // config.json falls back to Auto instead of to a font without it
        let arabic_family = cfg.arabic_font.clone().filter(|f| {
            load_chosen_arabic(font_system.db_mut(), f);
            face_covers_arabic(font_system.db(), f)
        });
        // Auto: the terminal font's own Arabic, or the bundled monospaced
        // one. Left to the fallback search it would be Segoe UI, whose
        // letters are not made for a grid
        let own_arabic = settle_own_arabic(font_system.db_mut(), &family);
        let auto_arabic = (!own_arabic).then(|| load_auto_arabic(font_system.db_mut()));
        let arabic_upright = italic_lacks_arabic(
            font_system.db(),
            arabic_family.as_deref().or(auto_arabic).unwrap_or(&family),
        );
        // Points are the size at 100% text scale, clamped before either
        // multiplier. Text scale (when followed) and DPI each multiply once.
        let points = clamp_font_points(cfg.font_size.unwrap_or(DEFAULT_FONT_SIZE) + extra_pts);
        let system_text_scale = if cfg.follow_system_text_size() {
            a11y.text_scale
        } else {
            1.0
        };
        let size = crate::a11y::compose_terminal_font_px(
            points,
            a11y.text_scale,
            scale,
            cfg.follow_system_text_size(),
        );
        // #1: the line-height multiplier scales the terminal row height; the
        // grid, scrollbar and selection all derive from this cell, so they
        // stay consistent. The chrome (UI) metrics are separate.
        let metrics = Metrics::new(size, (size * 1.4 * cfg.line_height()).ceil());
        // cell width = the primary monospace font's advance for an ASCII probe
        let mut probe = Buffer::new(&mut font_system, metrics);
        probe.set_wrap(Wrap::None);
        probe.set_size(Some(1000.0), Some(metrics.line_height));
        probe.set_text(
            "M",
            &Attrs::new().family(Family::Name(&family)),
            Shaping::Advanced,
            None,
        );
        probe.shape_until_scroll(&mut font_system, false);
        let cell_w = probe
            .layout_runs()
            .next()
            .map(|r| r.line_w)
            .filter(|w| *w > 1.0)
            .unwrap_or(size * 0.6);
        let colors = resolved_colors(cfg);
        let (mut bg, mut fg, palette) = (colors.bg, colors.fg, colors.palette);
        let theme_skin = Skin::of(bg, fg, &palette);
        // Theme side of the mapping. High Contrast off returns it unchanged.
        let theme_chrome = crate::a11y::ChromeColors {
            tab_bar: theme_skin.frame,
            title_bar: theme_skin.frame,
            title_text: theme_skin.text,
            palette: theme_skin.card,
            palette_text: theme_skin.text,
            palette_sel: theme_skin.sel,
            palette_sel_text: theme_skin.sel_text,
            card: theme_skin.card,
            card_text: theme_skin.text,
            scrollbar: fg,
            focus: theme_skin.accent,
            selection: SELECTION_RGBA.0,
            selection_text: fg,
            cursor: fg,
            muted: theme_skin.dim,
            accent: link_underline(bg),
        };
        let chrome = crate::a11y::map_chrome(a11y.high_contrast, a11y.colors, theme_chrome);
        let grid_follows_hc = a11y.high_contrast && cfg.terminal_follows_high_contrast();
        let grid = crate::a11y::map_terminal(
            a11y.high_contrast,
            cfg.terminal_follows_high_contrast(),
            a11y.colors,
            crate::a11y::TerminalGridColors {
                bg,
                fg,
                selection: SELECTION_RGBA.0,
                selection_text: fg,
                cursor: fg,
            },
        );
        if grid_follows_hc {
            bg = grid.bg;
            fg = grid.fg;
        }
        let skin = if a11y.high_contrast {
            Skin::system(&chrome, bg)
        } else {
            theme_skin
        };
        Self {
            skin,
            flow_rows: std::collections::HashMap::new(),
            flow_cells: FastMap::default(),
            cell_geometry: FastMap::default(),
            row_hits: FastMap::default(),
            pane_offsets: std::collections::HashMap::new(),
            rtl_rows: std::collections::HashSet::new(),
            whole_bidi_rows: std::collections::HashMap::new(),
            restored_columns: FastMap::default(),
            claude_draft_rows: std::collections::HashMap::new(),
            click_boxes: FastMap::default(),
            row_shape: std::collections::HashMap::new(),
            ink_cells: 0,
            mapping_context: None,
            hover_caption: None,
            hover_find: None,
            hover_gear: false,
            hover_tabs_button: false,
            hover_side_button: false,
            side_open: false,
            side_w: 0,
            cursor_trail: cfg.cursor_trail_on(),
            trail: None,
            trail_cursor: None,
            inactive_dim: cfg.inactive_dim_alpha(),
            light_room: 0,
            cursor_thickness: cfg.cursor_thickness_pct(),
            cursor_color_override: cfg.cursor_color_override(),
            unfocused_cursor_hollow: cfg.unfocused_cursor_hollow(),
            bold_as_bright: cfg.bold_as_bright_on(),
            min_contrast: cfg.min_contrast(),
            bold_weight: cfg.bold_weight(),
            bold_weights: Default::default(),
            digit_shaping: cfg.digit_shaping(),
            tabs_end: 0,
            preedit: None,
            compose_text: Default::default(),
            ime_spot: None,
            badge_w: 0,
            font_system,
            cache: SwashCache::new(),
            metrics,
            terminal_metrics: metrics,
            terminal_cell_w: cell_w,
            dpi_scale: scale,
            system_text_scale,
            high_contrast: a11y.high_contrast,
            grid_follows_hc,
            chrome,
            contrast_cache: FastMap::default(),
            cache_hot: std::collections::HashMap::new(),
            cache_cold: std::collections::HashMap::new(),
            hot_chars: 0,
            grid_runs: GridRuns::default(),
            atlas: Atlas::new(),
            family,
            arabic_family,
            auto_arabic,
            arabic_upright,
            bg,
            fg,
            palette,
            ligatures,
            bar_hidden: false,
            group_chip: None,
            ui_text: false,
            cell_w,
            cell_h: metrics.line_height,
            row_px: metrics.line_height.round() as u32,
            hover_tab: None,
            tip: None,
            tabs_hidden: 0,
            hint_chips: Vec::new(),
            settings_scroll: 0,
            settings_page: 0,
            settings_scroll_max: 0,
            shortcuts_scroll: 0,
            settings_rowh: 0,
            settings_view_h: 0,
            side_sentence: Default::default(),
            settings_notes: std::collections::HashMap::new(),
            content_alpha: 255,
            drag_tab_x: None,
            pane_swap_rect: None,
            title_fit: std::collections::HashMap::new(),
            card_buttons: Vec::new(),
            card_hover: None,
        }
    }

    /// Swap the terminal colours without rebuilding the font system.
    /// While High Contrast owns the grid, its background and foreground
    /// stay the system pair; the 16 ANSI colours still follow the theme.
    pub fn set_colors(&mut self, bg: (u8, u8, u8), fg: (u8, u8, u8), palette: [(u8, u8, u8); 16]) {
        if !self.grid_follows_hc {
            self.bg = bg;
            self.fg = fg;
        }
        self.palette = palette;
        if !self.high_contrast {
            self.skin = Skin::of(self.bg, self.fg, &self.palette);
        }
    }

    /// The app resolves "hide the bar with a single tab" each layout pass.
    pub fn set_bar_hidden(&mut self, hidden: bool) {
        self.bar_hidden = hidden;
    }

    /// The active group's chip (label, another group wants attention), or
    /// `None` with one group — then the bar is exactly the old bar. Set
    /// each frame, like `set_bar_hidden`; the tab rects start after it,
    /// so drawing and hit-testing share one geometry.
    pub fn set_group_chip(&mut self, chip: Option<(String, bool)>) {
        self.group_chip = chip;
    }

    /// Where the group chip is drawn, when there is one.
    fn group_chip_rect(&self, width: usize) -> Option<Rect> {
        if self.bar_hidden {
            return None;
        }
        let (label, _) = self.group_chip.as_ref()?;
        // counted, not measured, for the reason `tab_width` gives; +6 is
        // the padding, the icon and the attention dot
        let cells = (cells_of(label) as f32 + 6.0).clamp(9.0, 22.0);
        let (w, h) = ((self.ui_cell_w() * cells) as i32, self.tab_h());
        let oy = self.tab_bar_h().round() as i32;
        let x = self.side_button_end() + self.px(pt::TAB_GAP);
        Some(self.flip((x, (oy - h) / 2, w, h), width))
    }

    /// Is (px, py) on the group chip? The whole bar height counts, so the
    /// chip is as easy to hit as a tab.
    pub fn group_chip_hit(&self, width: usize, px: f64, py: f64) -> bool {
        let oy = self.tab_bar_h() as f64;
        self.group_chip_rect(width)
            .is_some_and(|(x, _, w, _)| px >= x as f64 && px < (x + w) as f64 && py < oy)
    }

    /// The side panel's button, first in the bar.
    pub fn side_button_rect(&self, width: usize) -> Rect {
        self.bar_button(self.px(pt::BAR_END), width)
    }

    pub fn side_button_hit(&self, width: usize, px: f64, py: f64) -> bool {
        !self.bar_hidden && rect_hit(self.side_button_rect(width), px, py)
    }

    fn side_button_end(&self) -> i32 {
        self.px(pt::BAR_END) + self.bar_button_w()
    }

    /// Where the first tab starts, from the bar's start: after the panel's
    /// button, the chip and a gap.
    fn tabs_x0(&self, width: usize) -> i32 {
        let gap = self.px(pt::TAB_GAP);
        self.group_chip_rect(width)
            .map_or(self.side_button_end() + gap, |chip| {
                let (x, _, w, _) = self.flip(chip, width);
                x + w + gap
            })
    }

    pub fn begin_frame(&mut self) {
        if self.hot_chars > CACHE_CHARS {
            self.turn_cache_over();
        }
        if self.grid_runs.held > CACHE_CHARS {
            self.grid_runs.turn_over();
        }
        if self.font_system.shape_run_cache.len() > CACHE_WORDS {
            self.font_system.shape_run_cache.trim(0);
        }
        self.flow_rows.clear();
        self.flow_cells.clear();
        self.cell_geometry.clear();
        self.row_hits.clear();
        self.pane_offsets.clear();
        self.rtl_rows.clear();
        self.whole_bidi_rows.clear();
        self.restored_columns.clear();
        self.claude_draft_rows.clear();
        self.click_boxes.clear();
        self.row_shape.clear();
        self.ink_cells = 0;
        self.mapping_context = None;
        self.ime_spot = None;
    }

    /// The OFF toggle track, moved only as far as needed to clear 3:1
    /// against the card and the groups on it. The ON track already clears it, and the knob still
    /// carries the state.
    fn toggle_off_track(&self) -> (u8, u8, u8) {
        let on_card = crate::a11y::ensure_contrast(self.skin.raise, self.skin.card, 3.0);
        crate::a11y::ensure_contrast(on_card, self.skin.frame, 3.0)
    }

    /// The colour of links on the terminal and in the cards about them.
    fn link_ink(&self) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.accent
        } else {
            crate::a11y::ensure_contrast(link_underline(self.bg), self.skin.sheet, 4.5)
        }
    }

    fn cursor_color(&self) -> (u8, u8, u8) {
        // An explicit user override wins over the theme and High Contrast:
        // it is a deliberate choice, not a default the a11y path should undo.
        if let Some(c) = self.cursor_color_override {
            return c;
        }
        if self.grid_follows_hc {
            self.chrome.cursor
        } else {
            self.fg
        }
    }

    /// The scrollbar's colour, and whether it is drawn solid (High Contrast).
    fn scrollbar_paint(&self) -> ((u8, u8, u8), bool) {
        if self.high_contrast {
            (self.chrome.scrollbar, true)
        } else {
            (self.fg, false)
        }
    }

    /// Set the chrome face to `fit` of its size, for one card or a heading, and hand back the
    /// metrics to restore. `fit` of 1 leaves the current face alone.
    fn apply_panel_fit(&mut self, fit: f32) -> (Metrics, f32, f32) {
        let saved = (self.metrics, self.cell_w, self.cell_h);
        if (fit - 1.0).abs() > 0.001 {
            let px = (self.ui_font_px() * fit).max(1.0);
            let lh = (self.ui_cell_h() * fit).max(1.0);
            self.metrics = Metrics::new(px, lh);
            self.cell_w = (self.ui_cell_w() * fit).max(1.0);
            self.cell_h = lh;
        }
        saved
    }

    fn restore_panel(&mut self, saved: (Metrics, f32, f32)) {
        self.metrics = saved.0;
        self.cell_w = saved.1;
        self.cell_h = saved.2;
    }

    /// High Contrast cell ink. The first pair pays for `ensure_contrast`;
    /// every later cell with the same pair reads the map.
    fn cached_cell_contrast(&mut self, fg: (u8, u8, u8), bg: (u8, u8, u8)) -> (u8, u8, u8) {
        if let Some(hit) = self.contrast_cache.get(&(fg, bg)).copied() {
            return hit;
        }
        if self.contrast_cache.len() > CONTRAST_CACHE_CAP {
            self.contrast_cache.clear();
        }
        let adjusted = crate::a11y::ensure_contrast(fg, bg, self.min_contrast);
        self.contrast_cache.insert((fg, bg), adjusted);
        adjusted
    }

    fn named_rgb(&self, name: NamedColor) -> (u8, u8, u8) {
        use NamedColor::*;
        match name {
            Black | DimBlack => self.palette[0],
            Red | DimRed => self.palette[1],
            Green | DimGreen => self.palette[2],
            Yellow | DimYellow => self.palette[3],
            Blue | DimBlue => self.palette[4],
            Magenta | DimMagenta => self.palette[5],
            Cyan | DimCyan => self.palette[6],
            White | DimWhite => self.palette[7],
            BrightBlack => self.palette[8],
            BrightRed => self.palette[9],
            BrightGreen => self.palette[10],
            BrightYellow => self.palette[11],
            BrightBlue => self.palette[12],
            BrightMagenta => self.palette[13],
            BrightCyan => self.palette[14],
            BrightWhite => self.palette[15],
            Background => self.bg,
            _ => self.fg, // Foreground / BrightForeground / DimForeground
        }
    }

    /// What an OSC 4/10/11/12 query should hear: the colours this renderer
    /// paints with. The cursor is drawn in the foreground colour.
    pub fn query_colors(&self) -> crate::term::QueryColors {
        let mut c = [self.fg; 259];
        for (i, slot) in c.iter_mut().take(256).enumerate() {
            *slot = self.ansi_rgb(AnsiColor::Indexed(i as u8));
        }
        c[257] = self.bg;
        c
    }

    fn ansi_rgb(&self, color: AnsiColor) -> (u8, u8, u8) {
        match color {
            AnsiColor::Named(n) => self.named_rgb(n),
            AnsiColor::Spec(rgb) => (rgb.r, rgb.g, rgb.b),
            AnsiColor::Indexed(i) => match i {
                0..=15 => self.palette[i as usize],
                16..=231 => {
                    let n = i - 16;
                    let f = |c: u8| if c == 0 { 0 } else { 55 + 40 * c };
                    (f(n / 36), f((n % 36) / 6), f(n % 6))
                }
                _ => {
                    let v = 8 + 10 * (i - 232);
                    (v, v, v)
                }
            },
        }
    }

    /// Test-only: what a drawn row reads, left to right.
    #[cfg(test)]
    pub(crate) fn visual_row<T>(&self, pane: Rect, row: usize, t: &Term<T>) -> String {
        use alacritty_terminal::index::{Column, Line};
        let mut cells: Vec<(i32, String)> = Vec::new();
        for col in 0..t.columns() {
            let cell = &t.grid()[Line(row as i32)][Column(col)];
            let mut s = cell.c.to_string();
            s.extend(cell.zerowidth().into_iter().flatten());
            let (r, c) = (self.flow_cells.get(&(pane, row, col)).copied()).unwrap_or((row, col));
            let x = match self
                .cell_geometry
                .get(&(pane, r, c))
                .and_then(|g| g.iter().map(|b| b.0).min())
            {
                Some(x) => x,
                None if cell.c == ' ' => continue,
                None => (col as f32 * self.cell_w).round() as i32,
            };
            cells.push((x, s));
        }
        cells.sort_by_key(|c| c.0);
        cells
            .into_iter()
            .map(|c| c.1)
            .collect::<String>()
            .trim()
            .to_string()
    }

    /// The interface language changed: the same Han text may now need another
    /// font (see [`ui_family`]), so no shaped run is reused.
    pub fn language_changed(&mut self) {
        self.cache_hot.clear();
        self.cache_cold.clear();
        self.hot_chars = 0;
        self.font_system.shape_run_cache = Default::default();
        self.grid_runs = GridRuns::default();
    }

    /// Debug (BAYAN_ATLAS_RESET): force the real allocation path through its
    /// page cap once per renderer, before drawing any quads for this frame.
    pub fn stress_reset_atlas(&mut self) {
        if self.atlas.generation != 0 {
            return;
        }
        while self.atlas.generation == 0 {
            let _ = self.atlas.alloc(ATLAS_SIZE - 1, ATLAS_SIZE - 1);
        }
        eprintln!(
            "Bayan atlas reset probe: {} pages, generation {}",
            self.atlas.pages.len(),
            self.atlas.generation
        );
    }

    /// Debug (BAYAN_ATLAS_STRESS): draw a big grid of large distinct glyphs
    /// to force the atlas past one page, then a line of ASCII whose glyphs
    /// were rasterized into page 0 first — if paging is correct both render.
    pub fn stress_atlas(&mut self, out: &mut Vec<Vertex>, fw: usize, fh: usize) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let mut y = self.tab_bar_h() as i32 + 4;
        // many CJK glyphs at a big scale chew through page space fast
        for base in 0x4E00u32..0x4E00 + 900 {
            if y > fh as i32 - 40 {
                break;
            }
            let mut line = String::new();
            for k in 0..41 {
                if let Some(c) = char::from_u32(base + k * 20) {
                    line.push(c);
                }
            }
            let seg = [Seg::plain(line, self.fg)];
            self.draw_run(&seg, false, out, whole, 4.0, y, 1.0);
            y += self.cell_h as i32;
        }
        // page count now > 1; this ASCII line's glyphs live on page 0
        let tag = [Seg {
            text: "ATLAS PAGE OK — الصفحة تعمل".into(),
            fg: (0x7e, 0xe7, 0x87),
            style: ST_BOLD,
        }];
        self.draw_run(&tag, false, out, whole, 4.0, fh as i32 - 30, 1.0);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod align_tests {
    use super::*;

    /// RTL-base lines must pin to the LEFT once aligned, matching the grid.
    /// (Unaligned, cosmic-text pushes them to the buffer's right edge — the
    /// bug that made Arabic output invisible in M1's first run.)
    #[test]
    fn rtl_lines_pin_left_when_aligned() {
        let mut fs = FontSystem::new();
        fs.db_mut().load_font_data(AMIRI.to_vec());
        let mut b = Buffer::new(&mut fs, Metrics::new(15.0, 21.0));
        b.set_wrap(Wrap::None);
        b.set_size(Some(800.0), Some(21.0));
        b.set_text("مرحبا", &base_attrs(), Shaping::Advanced, Some(Align::Left));
        b.shape_until_scroll(&mut fs, false);
        let run = b.layout_runs().next().unwrap();
        let first_x = run.glyphs.iter().map(|g| g.x as i32).min().unwrap();
        assert!(
            first_x < 5,
            "RTL line starts at x={first_x}, expected pinned to the left edge"
        );
    }
}

#[cfg(test)]
pub(crate) mod cache_tests;

#[cfg(test)]
mod paragraph_align;

#[cfg(test)]
mod direction_tests;

#[cfg(test)]
mod startup_probe {
    use super::*;
    use std::time::Instant;

    #[test]
    fn measure_startup_costs() {
        let t0 = Instant::now();
        let mut fs = FontSystem::new();
        let t_fontsystem = t0.elapsed();
        let t1 = Instant::now();
        fs.db_mut().load_font_data(AMIRI.to_vec());
        let t_amiri = t1.elapsed();
        let t2 = Instant::now();
        let fam = pick_family(fs.db_mut(), None);
        let t_pick = t2.elapsed();
        let t3 = Instant::now();
        let mut b = Buffer::new(&mut fs, Metrics::new(15.0, 21.0));
        b.set_size(Some(100.0), Some(21.0));
        b.set_text(
            "M",
            &Attrs::new().family(Family::Name(&fam)),
            Shaping::Advanced,
            None,
        );
        b.shape_until_scroll(&mut fs, false);
        let t_first_shape = t3.elapsed();
        eprintln!("PROBE FontSystem::new = {:?}", t_fontsystem);
        eprintln!("PROBE load amiri      = {:?}", t_amiri);
        eprintln!(
            "PROBE pick_family     = {:?} (faces: {})",
            t_pick,
            fs.db().faces().count()
        );
        eprintln!("PROBE first shape     = {:?}", t_first_shape);
    }
}
