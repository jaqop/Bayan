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

/// Hard ceiling on atlas pages (each is ATLAS_SIZE² RGBA = 16MB). Reached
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

/// CPU-side glyph atlas: a stack of shelf-packed RGBA pages that GROWS a new
/// page when the current one fills, instead of wiping everything (M10's
/// reset-loses-all became a visible flash with big fonts + emoji + Arabic).
pub struct Atlas {
    pub pages: Vec<Vec<u8>>,
    /// The part of each CPU page the GPU has not seen, cleared only after the
    /// GPU sync. A page is 16 MB and a glyph is a few hundred bytes, so a new
    /// letter must not send the page.
    dirty: Vec<Option<AtlasRect>>,
    /// Counts every change to a page, for a reader that leaves `dirty` alone.
    pub changes: u64,
    /// bumps on the wholesale reset at MAX_PAGES — one healing redraw
    pub generation: u32,
    map: std::collections::HashMap<cosmic_text::CacheKey, Option<GlyphEntry>>,
    /// Characters drawn to the cell (`boxdraw`), by cell size.
    drawn: std::collections::HashMap<(char, u32, u32), GlyphEntry>,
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
                rect.map(|rect| (i as u32, page.as_slice(), rect))
            })
    }

    pub fn uploaded(&mut self) {
        self.dirty.fill(None);
    }

    fn new() -> Self {
        let mut a = Atlas {
            pages: vec![vec![0; (ATLAS_SIZE * ATLAS_SIZE * 4) as usize]],
            dirty: vec![None],
            changes: 0,
            generation: 0,
            map: std::collections::HashMap::new(),
            drawn: std::collections::HashMap::new(),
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
                self.pages
                    .push(vec![0; (ATLAS_SIZE * ATLAS_SIZE * 4) as usize]);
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
        self.shelf_x += w + pad;
        self.shelf_h = self.shelf_h.max(h);
        self.mark_dirty(pos.0, pos.1, pos.2, w, h);
        Some(pos)
    }

    /// The slot of a character `boxdraw` makes for a `w` by `h` cell.
    fn drawn(&mut self, c: char, w: u32, h: u32) -> Option<GlyphEntry> {
        if let Some(e) = self.drawn.get(&(c, w, h)) {
            return Some(*e);
        }
        let mask = match c {
            DISC => disc_mask(w),
            NOTCH => disc_mask(w).into_iter().map(|a| 255 - a).collect(),
            _ => crate::boxdraw::mask(c, w, h)?,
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
        self.drawn.insert((c, w, h), entry);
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
            let gy = y_off as f32 + run.line_y + phys.y as f32 - e.top as f32;
            push_quad(
                out,
                clip,
                gx,
                gy,
                e.w as f32 * scale,
                e.h as f32,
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
    auto_paragraph_dir(cells.iter().flat_map(|c| {
        let base = if c.flags.intersects(Flags::HIDDEN) {
            ' '
        } else {
            c.c
        };
        std::iter::once(base).chain(c.zw.iter().copied())
    }))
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
        let auto = auto_paragraph_dir(
            base_chars(li)
                .flat_map(|(c, zw)| std::iter::once(c).chain(zw.into_iter().flatten().copied())),
        );
        dir = walk.row(explicit(li), line_wrapped_into(term, li, off), auto);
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
fn tui_path(claude: bool, alt: bool, cells: &[CellInfo]) -> bool {
    tui_path_at(
        cells.len(),
        |i| (cells[i].col, cells[i].w, cells[i].c),
        claude,
        alt,
    )
}

/// [`tui_path`] for a mouse snapshot, so a click follows the drawn path.
pub(crate) fn snap_tui_path(claude: bool, alt: bool, cells: &[SnapCell]) -> bool {
    tui_path_at(
        cells.len(),
        |i| (cells[i].col, cells[i].w, cells[i].c),
        claude,
        alt,
    )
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
        (0..n).any(|i| matches!(at(i).2, '\u{2500}'..='\u{257f}'))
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

/// `LayoutRun::highlight` with one difference: a glyph that covers several
/// letters (the lam-alef ligature «لا») splits from the RIGHT when it is
/// RTL, so its first logical letter gets the right part. cosmic-text 0.19
/// splits every glyph left to right, which put ل's box over ا: the block
/// cursor sat on the wrong half and a click there picked the other cell.
/// `mouse::boxes_for_glyphs` already splits this way. A unit is a base
/// character plus its combining marks and joiners, as a terminal cell is.
fn highlight_spans(
    glyphs: &[crate::mouse::GlyphSpan],
    text: &str,
    b0: usize,
    b1: usize,
) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = Vec::new();
    let mut open: Option<(f32, f32)> = None;
    let mut parts: Vec<(f32, f32, bool)> = Vec::new();
    for glyph in glyphs {
        // This runs for every cell of the row, over every glyph of it.
        if glyph.start < glyph.end && (glyph.end <= b0 || glyph.start >= b1) {
            if let Some((lo, hi)) = open.take().filter(|(lo, hi)| hi > lo) {
                out.push((lo, hi - lo));
            }
            continue;
        }
        let cluster = &text[glyph.start..glyph.end];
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
            } else if let Some((lo, hi)) = open.take() {
                if hi > lo {
                    out.push((lo, hi - lo));
                }
            }
        }
    }
    if let Some((lo, hi)) = open {
        if hi > lo {
            out.push((lo, hi - lo));
        }
    }
    out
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
    let auto = auto_paragraph_dir(segs.iter().flat_map(|s| s.text.chars()));
    if let Some(map) = technical::isolate(&mut segs) {
        if dir == ParagraphDir::Default {
            dir = auto;
        }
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

type ContrastCache = std::collections::HashMap<((u8, u8, u8), (u8, u8, u8)), (u8, u8, u8)>;
const CONTRAST_CACHE_CAP: usize = 4096;
type CellGeometry = Vec<(i32, i32, bool)>; // visual x, width, logical RTL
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

pub struct Renderer {
    /// Presentation-only word wrapping. Packed columns identify the original
    /// viewport cell; the PTY grid and copied text are never rewritten.
    flow_rows: std::collections::HashMap<(Rect, usize), usize>,
    flow_cells: std::collections::HashMap<(Rect, usize, usize), (usize, usize)>,
    cell_geometry: std::collections::HashMap<(Rect, usize, usize), CellGeometry>,
    row_hits: std::collections::HashMap<(Rect, usize), Vec<RowHit>>,
    pane_offsets: std::collections::HashMap<Rect, i32>,
    rtl_rows: std::collections::HashSet<(Rect, usize)>,
    whole_bidi_rows: std::collections::HashMap<(Rect, usize), bool>,
    restored_columns: std::collections::HashMap<(Rect, usize, usize), (usize, usize)>,
    claude_draft_rows: std::collections::HashMap<(Rect, usize), ClaudeDraftRow>,
    /// Ink union for clicks and the cursor block. Never copied into
    /// `cell_geometry`: selection and search draw one rect per span there,
    /// and a second box on an Arabic cell darkens it twice.
    click_boxes: std::collections::HashMap<(Rect, usize, usize), (i32, i32, bool)>,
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
            flow_cells: std::collections::HashMap::new(),
            cell_geometry: std::collections::HashMap::new(),
            row_hits: std::collections::HashMap::new(),
            pane_offsets: std::collections::HashMap::new(),
            rtl_rows: std::collections::HashSet::new(),
            whole_bidi_rows: std::collections::HashMap::new(),
            restored_columns: std::collections::HashMap::new(),
            claude_draft_rows: std::collections::HashMap::new(),
            click_boxes: std::collections::HashMap::new(),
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
            contrast_cache: std::collections::HashMap::new(),
            cache_hot: std::collections::HashMap::new(),
            cache_cold: std::collections::HashMap::new(),
            hot_chars: 0,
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

    /// The unit the interface is laid out in: a wide letter of its font.
    fn ui_cell_w(&self) -> f32 {
        self.ui_font_px() * UI_CELL
    }

    fn ui_cell_h(&self) -> f32 {
        crate::a11y::compose_ui_line_px(
            crate::a11y::UI_LINE_PX,
            self.system_text_scale,
            self.dpi_scale,
        )
    }

    /// Chrome face size. Terminal zoom does not move this; the system text
    /// size and the monitor DPI both do, as separate multipliers.
    pub fn ui_font_px(&self) -> f32 {
        crate::a11y::compose_ui_font_px(
            crate::a11y::UI_FONT_PX,
            self.system_text_scale,
            self.dpi_scale,
        )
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

    pub fn use_ui_metrics(&mut self, active: bool) {
        self.metrics = if active {
            Metrics::new(self.ui_font_px(), self.ui_cell_h())
        } else {
            self.terminal_metrics
        };
        self.cell_w = if active {
            self.ui_cell_w()
        } else {
            self.terminal_cell_w
        };
        self.cell_h = self.metrics.line_height;
        self.ui_text = active;
    }

    fn finish_pane_layout(&mut self, pane_rect: Rect) {
        self.row_hits.retain(|(pane, _), _| *pane != pane_rect);
        for (&(pane, row, col), spans) in &self.cell_geometry {
            if pane != pane_rect {
                continue;
            }
            self.row_hits
                .entry((pane, row))
                .or_default()
                .extend(spans.iter().map(|&(x, w, rtl)| (x, w, col, rtl)));
        }
        for ((pane, _), spans) in &mut self.row_hits {
            if *pane == pane_rect {
                spans.sort_unstable();
                spans.dedup();
            }
        }
    }

    /// One shaped span, so a test can click a column `hit_cell` returns
    /// without drawing a frame.
    #[cfg(test)]
    pub(crate) fn plant_hit(&mut self, pane: Rect, row: usize, x: i32, width: i32, col: usize) {
        self.row_hits
            .entry((pane, row))
            .or_default()
            .push((x, width, col, false));
    }

    pub fn hit_cell(
        &self,
        pane: Rect,
        row: usize,
        x: f64,
    ) -> Option<(usize, alacritty_terminal::index::Side)> {
        use alacritty_terminal::index::Side;
        let contains = |bx: i32, bw: i32| bx as f64 <= x && x < (bx + bw) as f64;
        let advance_contains = |col: usize| {
            self.cell_geometry
                .get(&(pane, row, col))
                .is_some_and(|spans| spans.iter().any(|&(bx, bw, _)| contains(bx, bw)))
        };
        // Ink that also covers its own cell wins over a neighbor's ink that
        // merely reaches in («م» must not take the left of «ك»). Ink that
        // sticks out of its cell is what a click there hits (reh's overhang).
        let mut inks = Vec::new();
        for (&(p, r, col), &(bx, bw, rtl)) in &self.click_boxes {
            if p == pane && r == row && contains(bx, bw) {
                inks.push((bx, bw, col, rtl));
            }
        }
        let on_own_cell = inks.iter().copied().filter(|hit| advance_contains(hit.2));
        let (left, width, col, rtl) =
            if let Some(hit) = on_own_cell.min_by_key(|hit| (hit.1, hit.2)) {
                hit
            } else if let Some(hit) = inks.iter().copied().min_by_key(|hit| (hit.1, hit.2)) {
                hit
            } else {
                self.row_hits.get(&(pane, row)).and_then(|spans| {
                    spans
                        .iter()
                        .take_while(|s| s.0 as f64 <= x)
                        .filter(|s| contains(s.0, s.1))
                        .min_by_key(|s| (s.1, s.2))
                        .copied()
                })?
            };
        let right_half = x >= left as f64 + width as f64 / 2.0;
        Some((
            col,
            if right_half ^ rtl {
                Side::Right
            } else {
                Side::Left
            },
        ))
    }

    /// Find the next point in screen order, translating reflowed cells back
    /// to their grid coordinates. At a hard line edge the cursor stays put.
    /// Use native grid motion when neither side of the step is shaped.
    pub(crate) fn visual_horizontal_target<T: alacritty_terminal::event::EventListener>(
        &self,
        pane: Rect,
        term: &Term<T>,
        right: bool,
    ) -> Option<alacritty_terminal::index::Point> {
        use alacritty_terminal::index::{Column, Line, Point};

        let point = term.vi_mode_cursor.point;
        let off = term.grid().display_offset() as i32;
        if self.pane_offsets.get(&pane) != Some(&off) {
            return None;
        }
        let source_row = usize::try_from(point.line.0 + off).ok()?;
        let (row, col) = self
            .flow_cells
            .get(&(pane, source_row, point.column.0))
            .copied()
            .unwrap_or((source_row, point.column.0));
        // Pick one position per grid cell, even if shaping gave it several
        // spans. This makes walking left and walking right reversible.
        let canonical = |row, (x, w, col, rtl)| {
            self.cell_geometry
                .get(&(pane, row, col))
                .and_then(|spans| spans.first())
                == Some(&(x, w, rtl))
        };
        let source_point = |row, col| {
            let (row, col) = self
                .flow_rows
                .get(&(pane, row))
                .map_or((row, col), |cols| (col / cols, col % cols));
            Point::new(Line(row as i32 - off), Column(col))
        };
        let spans = self.row_hits.get(&(pane, row));
        let painted = if let Some(spans) = spans {
            let at = spans
                .iter()
                .position(|&span| span.2 == col && canonical(row, span))?;
            let next = if right {
                spans[at + 1..].iter().find(|&&span| canonical(row, span))
            } else {
                spans[..at].iter().rev().find(|&&span| canonical(row, span))
            };
            if let Some(&(_, _, col, _)) = next {
                return Some(source_point(row, col));
            }
            true
        } else {
            let edge = if right {
                term.columns().saturating_sub(1)
            } else {
                0
            };
            if col != edge {
                return None;
            }
            false
        };

        let forward = right != (painted && self.rtl_rows.contains(&(pane, row)));
        let boundary = row + usize::from(forward);
        if !line_wrapped_into(term, boundary, off) {
            return painted.then_some(point);
        }
        let adjacent = row as i32 + if forward { 1 } else { -1 };
        if adjacent - off < term.topmost_line().0 || adjacent >= term.screen_lines() as i32 {
            return painted.then_some(point);
        }
        if let Ok(adjacent_row) = usize::try_from(adjacent) {
            if let Some(spans) = self.row_hits.get(&(pane, adjacent_row)) {
                let mut spans = spans.iter().filter(|&&span| canonical(adjacent_row, span));
                let entry = if right {
                    spans.next()
                } else {
                    spans.next_back()
                };
                if let Some(&(_, _, col, _)) = entry {
                    return Some(source_point(adjacent_row, col));
                }
            }
        }
        let col = if forward {
            0
        } else {
            term.columns().saturating_sub(1)
        };
        painted.then_some(Point::new(Line(adjacent - off), Column(col)))
    }

    /// Map the two drag boundaries into the actual drawn cell order. A
    /// wrapped RTL paragraph is traversed from the right edge of each row.
    /// Unshaped selections keep the native grid selection path.
    pub(crate) fn mouse_drag_cells<T: alacritty_terminal::event::EventListener>(
        &self,
        pane: Rect,
        term: &Term<T>,
        start: (GridPoint, alacritty_terminal::index::Side),
        end: (GridPoint, alacritty_terminal::index::Side),
    ) -> Option<VisualSelection> {
        use alacritty_terminal::index::{Column, Line, Point, Side};

        let off = term.grid().display_offset() as i32;
        if self.pane_offsets.get(&pane) != Some(&off) {
            return None;
        }
        let normalize = |(mut point, mut side): (GridPoint, Side)| {
            if point.line < term.topmost_line()
                || point.line.0 >= term.screen_lines() as i32
                || point.column.0 >= term.columns()
            {
                return None;
            }
            if point.column.0 > 0
                && term.grid()[point.line][point.column]
                    .flags
                    .contains(Flags::WIDE_CHAR_SPACER)
            {
                point.column -= 1;
                side = Side::Right;
            }
            Some((point, side))
        };
        let (start, end) = (normalize(start)?, normalize(end)?);
        let key = |row| {
            if row == -1 {
                crate::scroll::PEEK_ROW
            } else {
                row as usize
            }
        };
        let display_row = |point: GridPoint| {
            let row = point.line.0 + off;
            self.flow_cells
                .get(&(pane, key(row), point.column.0))
                .map_or(row, |&(row, _)| row as i32)
        };
        let start_row = display_row(start.0);
        let end_row = display_row(end.0);
        let first = start_row.min(end_row);
        let last = start_row.max(end_row);
        if first < -1
            || last >= term.screen_lines() as i32
            || !(first..=last).any(|row| self.row_hits.contains_key(&(pane, key(row))))
        {
            return None;
        }

        let in_claude_draft =
            (first..=last).all(|row| self.claude_draft_rows.contains_key(&(pane, key(row))));
        let mut claude_word_wraps = std::collections::BTreeSet::new();
        let mut cells = Vec::new();
        let mut bounds = [None, None];
        for row in first..=last {
            let render_row = key(row);
            let line = Line(row - off);
            if line < term.topmost_line() {
                return None;
            }
            let mut spans = self
                .row_hits
                .get(&(pane, render_row))
                .cloned()
                .unwrap_or_default();
            let packed_cols = self.flow_rows.get(&(pane, render_row));
            if !self.whole_bidi_rows.contains_key(&(pane, render_row)) && packed_cols.is_none() {
                let mapped: std::collections::HashSet<_> =
                    spans.iter().map(|&(_, _, col, _)| col).collect();
                for col in 0..term.columns() {
                    let cell = &term.grid()[line][Column(col)];
                    if !mapped.contains(&col)
                        && !cell
                            .flags
                            .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                    {
                        let x = pane.0 + (col as f32 * self.cell_w).round() as i32;
                        spans.push((x, 0, col, false));
                    }
                }
            }
            if in_claude_draft {
                let draft = &self.claude_draft_rows[&(pane, render_row)];
                spans.retain(|&(_, _, col, _)| draft.content.contains(&col));
                if row < last && draft.wraps_word {
                    claude_word_wraps.insert(line);
                }
            }
            spans.sort_unstable();
            let row_rtl = self.whole_bidi_rows.contains_key(&(pane, render_row))
                && self.rtl_rows.contains(&(pane, render_row));
            if row_rtl {
                spans.reverse();
            }
            let mut seen = std::collections::HashSet::new();
            for (_, _, col, rtl) in spans {
                if !seen.insert(col) {
                    continue;
                }
                let (source_line, source_col) = packed_cols.map_or((line, col), |cols| {
                    (Line((col / cols) as i32 - off), col % cols)
                });
                let point = Point::new(source_line, Column(source_col));
                let order = self
                    .restored_columns
                    .get(&(pane, render_row, col))
                    .copied()
                    .unwrap_or((source_col, 0));
                for (slot, (endpoint, side)) in bounds.iter_mut().zip([start, end]) {
                    if endpoint == point {
                        let after = (side == Side::Right) ^ rtl ^ row_rtl;
                        *slot = Some(cells.len() + usize::from(after));
                    }
                }
                cells.push((point, order));
            }
        }
        let [Some(start), Some(end)] = bounds else {
            return None;
        };
        let selected = &mut cells[start.min(end)..start.max(end)];
        selected.sort_unstable_by_key(|(point, order)| (point.line, *order));
        let logical: Vec<_> = selected.iter().map(|&(point, _)| point).collect();
        Some(VisualSelection {
            points: logical.iter().copied().collect(),
            logical,
            claude_word_wraps,
        })
    }

    /// A whole shaped row can sit against either edge of the pane. Clicks
    /// beyond its ink resolve to the nearest painted cell and its outer side.
    pub(crate) fn shaped_selection_hit(
        &self,
        pane: Rect,
        row: usize,
        x: f64,
    ) -> Option<(usize, alacritty_terminal::index::Side)> {
        use alacritty_terminal::index::Side;
        self.hit_cell(pane, row, x).or_else(|| {
            if !self.whole_bidi_rows.contains_key(&(pane, row)) {
                return None;
            }
            let &(left, width, col, rtl) =
                self.row_hits.get(&(pane, row))?.iter().min_by(|a, b| {
                    let distance = |&(left, width, _, _): &RowHit| {
                        (left as f64 - x).max(x - (left + width) as f64).max(0.0)
                    };
                    distance(a).total_cmp(&distance(b))
                })?;
            let right = x >= left as f64 + width as f64 / 2.0;
            Some((col, if right ^ rtl { Side::Right } else { Side::Left }))
        })
    }

    /// A reflowed row can contain cells from adjacent grid rows. Return the
    /// original source point for selection, links, and mouse reports.
    pub fn flow_hit(
        &self,
        pane: Rect,
        row: usize,
        x: f64,
    ) -> Option<(usize, usize, alacritty_terminal::index::Side)> {
        use alacritty_terminal::index::Side;
        let cols = *self.flow_rows.get(&(pane, row))?;
        let (col, side) = self.hit_cell(pane, row, x).or_else(|| {
            let spans = self.row_hits.get(&(pane, row))?;
            let &(left, width, col, rtl) = spans.iter().min_by_key(|s| {
                if x < s.0 as f64 {
                    (s.0 as f64 - x) as i64
                } else {
                    (x - (s.0 + s.1) as f64).max(0.0) as i64
                }
            })?;
            let right = x >= left as f64 + width as f64 / 2.0;
            Some((col, if right ^ rtl { Side::Right } else { Side::Left }))
        })?;
        Some((col / cols, col % cols, side))
    }

    /// The primary family actually in use (post-fallback) — what the
    /// settings panel displays.
    pub fn family(&self) -> &str {
        &self.family
    }

    /// Installed candidates for the settings panel's font cycler. Always
    /// contains the current family so the cycle has a starting point.
    pub fn font_choices(&self) -> Vec<String> {
        monospace_choices(self.font_system.db(), &self.family)
    }

    /// Installed families that draw Arabic, for the Arabic-font cycler.
    pub fn arabic_font_choices(&self) -> Vec<String> {
        arabic_families(self.font_system.db())
    }

    /// The Arabic font in use, or `None` for Auto.
    pub fn arabic_family(&self) -> Option<&str> {
        self.arabic_family.as_deref()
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

    fn turn_cache_over(&mut self) {
        self.cache_cold = std::mem::take(&mut self.cache_hot);
        self.hot_chars = 0;
    }

    /// Get-or-shape a run. Hits are the common case: a terminal repaints
    /// the same content nearly every frame, and shaping is the expensive
    /// part of the CPU renderer (the honest 80% of what wgpu would buy).
    fn ensure_shaped(&mut self, segs: &[Seg], align_left: bool) -> RunKey {
        self.ensure_shaped_dir(segs, align_left, false)
    }

    /// `force_ltr` passes [`Direction::LeftToRight`] into cosmic-text, so
    /// `BidiInfo` gets paragraph level 0 instead of detecting it from the
    /// first strong character. Terminal rows stay on auto.
    fn ensure_shaped_dir(&mut self, segs: &[Seg], align_left: bool, force_ltr: bool) -> RunKey {
        let key: RunKey = (
            segs.to_vec(),
            align_left,
            force_ltr,
            self.metrics.font_size.to_bits(),
            self.ui_text,
        );
        if self.cache_hot.contains_key(&key) {
            return key;
        }
        if let Some(run) = self.cache_cold.remove(&key) {
            self.hot_chars += run_chars(&key);
            self.cache_hot.insert(key.clone(), run);
            return key;
        }
        let ui_text = self.ui_text;
        let mono = Attrs::new().family(Family::Name(self.family.as_str()));
        let base = if ui_text {
            Attrs::new().family(Family::Name(UI_FAMILY))
        } else {
            mono.clone()
        };
        // terminal rows: Arabic runs in the chosen Arabic font, if any
        let term_arabic = self
            .arabic_family
            .as_deref()
            .or(self.auto_arabic)
            .filter(|_| !ui_text);
        let arabic_upright = self.arabic_upright && !ui_text;
        let bold_w = |family: &str| {
            if ui_text && family == UI_FAMILY {
                return UI_BOLD;
            }
            let mut known = self.bold_weights.borrow_mut();
            if let Some(&w) = known.get(family) {
                return w;
            }
            let w = drawable_weight(self.font_system.db(), family, self.bold_weight);
            known.insert(family.to_string(), w);
            w
        };
        let (db, primary) = (self.font_system.db(), self.family.as_str());
        let rich: Vec<(&str, Attrs)> = segs
            .iter()
            .flat_map(|s| {
                // 0.19 Attrs is no longer Copy — clone the base per span
                fn style<'a>(b: &Attrs<'a>, s: &Seg, bold: &dyn Fn() -> u16) -> Attrs<'a> {
                    let mut a = b.clone().color(Color::rgb(s.fg.0, s.fg.1, s.fg.2));
                    if s.style & ST_BOLD != 0 {
                        a = a.weight(Weight(bold()));
                    }
                    if s.style & ST_ITALIC != 0 {
                        a = a.style(Style::Italic);
                    }
                    a
                }
                // Window chrome: Arabic runs in the proportional UI font.
                // The terminal font's Arabic (Cascadia Code) is monospaced,
                // so every letter is stretched to a full cell — fine on the
                // grid, ugly in a menu. Other scripts get their Windows UI
                // font the same way. Terminal rows never take this path.
                let runs = if s.text.is_ascii() {
                    vec![(0..s.text.len(), None)]
                } else {
                    font_runs(&s.text, |c| match symbol_family(c) {
                        Some(f) => (!family_has(db, primary, c)).then_some(f),
                        None if s.style & ST_MONO != 0 => None,
                        None if ui_text => ui_family(c),
                        None => term_arabic
                            .or((arabic_upright && s.style & ST_ITALIC != 0).then_some(primary))
                            .filter(|_| is_arabic(c)),
                    })
                };
                runs.into_iter()
                    .map(|(r, family)| {
                        let a = match family {
                            Some(f) => {
                                let a =
                                    style(&Attrs::new().family(Family::Name(f)), s, &|| bold_w(f));
                                if arabic_upright && s.text[r.clone()].contains(is_arabic) {
                                    a.style(Style::Normal)
                                } else {
                                    a
                                }
                            }
                            None if s.style & ST_MONO != 0 => style(&mono, s, &|| bold_w(primary)),
                            None if ui_text => style(&base, s, &|| UI_BOLD),
                            None => style(&base, s, &|| bold_w(primary)),
                        };
                        (&s.text[r], a)
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut buffer = Buffer::new(&mut self.font_system, self.metrics);
        buffer.set_wrap(Wrap::None);
        buffer.set_size(Some(1_000_000.0), Some(self.cell_h));
        if force_ltr {
            buffer.set_direction(Direction::LeftToRight);
        }
        let align = if align_left { Some(Align::Left) } else { None };
        buffer.set_rich_text(rich, &base, Shaping::Advanced, align);
        buffer.shape_until_scroll(&mut self.font_system, false);
        let natw = buffer
            .layout_runs()
            .map(|r| r.line_w)
            .fold(0.0_f32, f32::max);
        if self.cache_hot.len() >= CACHE_CAP {
            self.turn_cache_over();
        }
        self.hot_chars += run_chars(&key);
        self.cache_hot.insert(
            key.clone(),
            ShapedRun {
                buffer,
                natw,
                ink: std::collections::HashMap::new(),
            },
        );
        key
    }

    /// Draw what the first frame will hold into nothing: the bar and the plain
    /// letters. The first use of a font reads and shapes it, which costs more
    /// than the rest of that frame, and the thread that builds the renderer has
    /// the time while the shell starts.
    pub fn warm(&mut self, width: usize) {
        let tabs = ["admin", "bayan"].map(|title| TabInfo {
            icon: crate::icons::TERMINAL,
            title: title.into(),
            color: None,
            busy: false,
            attention: false,
            active: title == "admin",
            progress: None,
        });
        let out = &mut Vec::new();
        self.use_ui_metrics(true);
        self.draw_chrome(out, width, 1, &tabs, None, None);
        self.use_ui_metrics(false);
        let seg = [Seg::plain("PS C:\\Users\\admin> ", self.fg)];
        self.draw_run(&seg, true, out, (0, 0, i32::MAX, i32::MAX), 0.0, 0, 1.0);
    }

    /// Width of the tab holding `title`: the title plus its icon, status dot
    /// and close button, clamped between TAB_MIN_CELLS and TAB_CELLS. Counted
    /// in cells rather than measured, because measuring here would cost a
    /// shape on every frame.
    pub fn tab_width(&self, title: &str) -> i32 {
        let around = pt::TAB_GAP + pt::TAB_PAD + pt::TAB_ICON + pt::ICON_GAP + pt::CLOSE + 8.0;
        let cell = self.ui_cell_w();
        let w = cell * cells_of(title) as f32 + around * self.dpi_scale;
        w.clamp(cell * TAB_MIN_CELLS, cell * TAB_CELLS) as i32
    }

    /// The narrowest a tab gets when there are many: its icon and a few
    /// letters, and for the one on screen its close button too.
    fn tab_floor(&self, active: bool) -> i32 {
        let around = pt::TAB_GAP + pt::TAB_PAD * 2.0 + pt::TAB_ICON + pt::ICON_GAP;
        let close = if active { pt::CLOSE } else { 0.0 };
        (self.ui_cell_w() * TAB_FLOOR_CELLS) as i32 + self.px(around + close)
    }

    /// Height of the tab bar in pixels — pane content starts below it.
    /// Zero while hidden (single tab + the hide_single_tab setting).
    pub fn tab_bar_h(&self) -> f32 {
        if self.bar_hidden {
            0.0
        } else {
            (self.ui_cell_h() + 18.0 * self.dpi_scale).max(pt::BAR * self.dpi_scale)
        }
    }

    /// The interface language changed: the same Han text may now need another
    /// font (see [`ui_family`]), so no shaped run is reused.
    pub fn language_changed(&mut self) {
        self.cache_hot.clear();
        self.cache_cold.clear();
        self.hot_chars = 0;
    }

    /// Width of the widest of `labels`, bold as an active segment draws, plus
    /// room so the text never touches the 1px border — which High Contrast
    /// paints pure black, where a muted label would drop under 4.5:1.
    fn segment_width(&mut self, labels: &[&str]) -> i32 {
        let mut widest = 0;
        for t in labels {
            let seg = [Seg {
                text: (*t).into(),
                fg: (0, 0, 0),
                style: ST_BOLD,
            }];
            widest = widest.max(self.ui_width(&seg));
        }
        widest + 16
    }

    /// Width of a run in the chrome's own font and size. A click asks for a
    /// panel's layout while the terminal metrics are in force, and must get
    /// the rects the panel was drawn with.
    fn ui_width(&mut self, segs: &[Seg]) -> i32 {
        let drawing_chrome = self.ui_text;
        if !drawing_chrome {
            self.use_ui_metrics(true);
        }
        let w = self.measure(segs, true).ceil() as i32;
        if !drawing_chrome {
            self.use_ui_metrics(false);
        }
        w
    }

    /// The horizontal scale that fits a one-line sentence into `room` pixels.
    fn squeeze(&mut self, segs: &[Seg], room: i32) -> f32 {
        let w = self.measure(segs, true);
        (room.max(1) as f32 / w.max(1.0)).min(1.0)
    }

    /// Natural width of a run (shaping it into the cache if new).
    fn measure(&mut self, segs: &[Seg], align_left: bool) -> f32 {
        let key = self.ensure_shaped(segs, align_left);
        self.cache_hot[&key].natw
    }

    /// Shape (cached) and emit a run's glyph quads at (x, y), optionally
    /// compressed horizontally, clipped to `clip`. Returns the natural width.
    #[allow(clippy::too_many_arguments)]
    fn draw_run(
        &mut self,
        segs: &[Seg],
        align_left: bool,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x: f32,
        y: i32,
        scale: f32,
    ) -> f32 {
        let key = self.ensure_shaped(segs, align_left);
        self.draw_key(key, out, clip, x, y, scale)
    }

    /// Draw an already shaped run; returns its natural width.
    fn draw_key(
        &mut self,
        key: RunKey,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x: f32,
        y: i32,
        scale: f32,
    ) -> f32 {
        let Renderer {
            cache_hot,
            font_system,
            cache,
            atlas,
            fg,
            ..
        } = self;
        let run = &cache_hot[&key];
        push_shaped(
            out,
            font_system,
            cache,
            atlas,
            &run.buffer,
            clip,
            x,
            y,
            scale,
            *fg,
        );
        run.natw
    }

    /// Foreground, background, style bits for one cell. Shared with the
    /// mouse hit-test: both have to shape the identical run or a click
    /// resolves against a different layout than the one on screen.
    fn cell_paint(
        &self,
        fg: AnsiColor,
        bg: AnsiColor,
        flags: Flags,
    ) -> ((u8, u8, u8), (u8, u8, u8), u8) {
        // Bold-as-bright lifts the eight normal colours (named or indexed
        // 0..=7) to their bright equivalents; true colour is left alone.
        let fg = if self.bold_as_bright && flags.intersects(Flags::BOLD) {
            brightened(fg)
        } else {
            fg
        };
        let mut fg = self.ansi_rgb(fg);
        let mut bg = self.ansi_rgb(bg);
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let mut style = 0u8;
        if flags.intersects(Flags::BOLD) {
            style |= ST_BOLD;
        }
        if flags.intersects(Flags::ITALIC) {
            style |= ST_ITALIC;
        }
        if flags.intersects(Flags::ALL_UNDERLINES) {
            style |= ST_UNDERLINE;
            let kind = if flags.contains(Flags::DOUBLE_UNDERLINE) {
                UL_DOUBLE
            } else if flags.contains(Flags::UNDERCURL) {
                UL_CURLY
            } else if flags.contains(Flags::DOTTED_UNDERLINE) {
                UL_DOTTED
            } else if flags.contains(Flags::DASHED_UNDERLINE) {
                UL_DASHED
            } else {
                0
            };
            style |= kind << UL_SHIFT;
        }
        if flags.intersects(Flags::STRIKEOUT) {
            style |= ST_STRIKE;
        }
        if flags.intersects(Flags::DIM) {
            fg = dim(fg);
        }
        (fg, bg, style)
    }

    /// Ink box of one cell. A cache hit does not rasterize. A miss rasterizes
    /// only the glyphs that belong to this cell (both halves of «لا»), and
    /// counts the cell in `ink_cells`.
    fn ink_box(&mut self, key: &RunKey, b0: usize, b1: usize) -> Option<(f32, f32)> {
        if let Some(hit) = self
            .cache_hot
            .get(key)
            .and_then(|run| run.ink.get(&(b0, b1)))
        {
            return *hit;
        }
        self.ink_cells += 1;
        let cover = self.measure_cell_ink(key, b0, b1);
        if let Some(run) = self.cache_hot.get_mut(key) {
            run.ink.insert((b0, b1), cover);
        }
        cover
    }

    fn measure_cell_ink(&mut self, key: &RunKey, b0: usize, b1: usize) -> Option<(f32, f32)> {
        let extracted: Vec<(String, Vec<cosmic_text::LayoutGlyph>)> = {
            let buffer = &self.cache_hot.get(key)?.buffer;
            buffer
                .layout_runs()
                .map(|run| (run.text.to_string(), run.glyphs.to_vec()))
                .collect()
        };
        let mut cover: Option<(f32, f32)> = None;
        for (text, glyphs) in &extracted {
            let raw: Vec<_> = glyphs
                .iter()
                .map(|glyph| crate::mouse::GlyphSpan {
                    x: glyph.x,
                    w: glyph.w,
                    start: glyph.start,
                    end: glyph.end,
                    rtl: glyph.level.is_rtl(),
                })
                .collect();
            let spans = merge_lam_alef(crate::mouse::fold_empty_letters(raw, text), text);
            let relevant: Vec<_> = spans
                .iter()
                .filter(|g| g.start < b1 && b0 < g.end)
                .copied()
                .collect();
            if relevant.is_empty() {
                continue;
            }
            let mut inks = Vec::new();
            for glyph in glyphs {
                let overlaps = relevant
                    .iter()
                    .any(|g| glyph.start < g.end && g.start < glyph.end);
                if !overlaps {
                    continue;
                }
                if let Some((x, w)) = glyph_ink(
                    &mut self.atlas,
                    &mut self.font_system,
                    &mut self.cache,
                    glyph,
                ) {
                    inks.push((glyph.start, glyph.end, x, w));
                }
            }
            let Some((x, w)) = ink_cover(&spans, &inks, text, b0, b1) else {
                continue;
            };
            cover = Some(match cover {
                Some((left, width)) => {
                    let right = (left + width).max(x + w);
                    let left = left.min(x);
                    (left, right - left)
                }
                None => (x, w),
            });
        }
        cover
    }

    /// Round both edges the way the cell quads do. Rounding the width alone
    /// leaves the block a pixel narrower than the cell. A ligature half is
    /// already ink-only, so this must not grow it back to the advance.
    fn snap_ink_box(&self, text_x0: i32, scale: f32, x: f32, w: f32) -> (i32, i32) {
        let left = text_x0 + (x * scale).round() as i32;
        let right = text_x0 + ((x + w) * scale).round() as i32;
        (left, (right - left).max(2))
    }

    /// Measure ink for every cell of a row the last frame shaped, and store
    /// the boxes where clicks read them. Selection never sees this map.
    /// Cached per shaped line: a second click does not rasterize again.
    pub fn warm_row_ink(&mut self, pane: Rect, row: usize) {
        let pending = self.row_shape.get(&(pane, row)).is_some_and(|shape| {
            shape
                .cells
                .iter()
                .any(|(col, _, _)| !self.click_boxes.contains_key(&(pane, row, *col)))
        });
        if !pending {
            return;
        }
        let shape = self.row_shape[&(pane, row)].clone();
        for (col, b0, b1) in shape.cells {
            let Some((x, w)) = self.ink_box(&shape.key, b0, b1) else {
                continue;
            };
            let (left, iw) = self.snap_ink_box(shape.text_x0, shape.scale, x, w);
            let rtl = self
                .cell_geometry
                .get(&(pane, row, col))
                .and_then(|spans| spans.first())
                .map(|span| span.2)
                .unwrap_or(false);
            self.click_boxes.insert((pane, row, col), (left, iw, rtl));
        }
    }

    /// A row containing Arabic: shape the WHOLE line so cosmic-text applies
    /// UAX#9 BiDi (mixed directions, LTR islands). Compressed to the pane
    /// when overflowing; the cursor resolves THROUGH the shaped layout.
    ///
    /// `align_edge`: an RTL paragraph (SCP, or the first strong character)
    /// is drawn flush with the right edge of `pane_w`. TUI fields and the
    /// alternate screen pass false and keep the left origin.
    #[allow(clippy::too_many_arguments)]
    fn draw_line_bidi(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x0: i32,
        y: i32,
        pane_w: i32,
        cells: &[CellInfo],
        claude: bool,
        cursor_col: Option<usize>,
        dir: ParagraphDir,
        hover: Option<(usize, usize)>,
        align_edge: bool,
    ) -> Option<(i32, i32)> {
        let shown: Vec<CellInfo>;
        let cells = if shapes_digits(self.digit_shaping, cells) {
            shown = cells.iter().map(CellInfo::with_arabic_digit).collect();
            &shown[..]
        } else {
            cells
        };
        let mut end = cells.len();
        // Spaces consumed by a soft wrap are part of the paragraph. Give
        // them painted spans so a drag crossing the break can select them.
        let keep_wrap_spaces = self
            .mapping_context
            .and_then(|key| self.whole_bidi_rows.get(&key))
            == Some(&true);
        if !keep_wrap_spaces {
            while end > 0 && cells[end - 1].c == ' ' {
                end -= 1;
            }
        }
        let mut segs: Vec<Seg> = Vec::new();
        let mut cur_bytes: Option<(usize, usize)> = None;
        let mut cell_bytes = Vec::new();
        let mut nbytes = 0usize;
        // underline/strikethrough spans as BYTE ranges of the shaped text:
        // on a BiDi row the pixels come from the layout, never from columns
        let mut decos: Vec<Deco> = Vec::new();
        for ci in &cells[..end] {
            if cursor_col == Some(ci.col) {
                cur_bytes = Some((nbytes, nbytes + ci.c.len_utf8()));
            }
            let b0 = nbytes;
            nbytes += ci.text_len();
            cell_bytes.push((ci.col, b0, nbytes));
            if ci.style & (ST_UNDERLINE | ST_STRIKE) != 0 {
                match decos.last_mut() {
                    Some((_, e, st, fg, ul))
                        if *e == b0 && *st == ci.style && *fg == ci.fg && *ul == ci.ul =>
                    {
                        *e = nbytes;
                    }
                    _ => decos.push((b0, nbytes, ci.style, ci.fg, ci.ul)),
                }
            }
            match segs.last_mut() {
                Some(s) if s.fg == ci.fg && s.style == ci.style => ci.push_text(&mut s.text),
                _ => {
                    let mut s = String::new();
                    ci.push_text(&mut s);
                    segs.push(Seg {
                        text: s,
                        fg: ci.fg,
                        style: ci.style,
                    });
                }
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
        if claude {
            let full: String = segs.iter().map(|s| s.text.as_str()).collect();
            let content = full.trim_end_matches(' ');
            if let Some((mut fixed, mut order)) =
                crate::bidi::restore_field_map(content, cells[0].col)
            {
                dir = restored_dir(content, &fixed);
                // Soft-wrap blanks belong after the restored words and
                // must not influence the inference of the row direction.
                let trailing = &full[content.len()..];
                fixed.push_str(trailing);
                order.extend(order.len()..order.len() + trailing.len());
                let owners: Vec<_> = cells[..end]
                    .iter()
                    .flat_map(|ci| std::iter::repeat_n(ci, 1 + ci.zw.as_ref().map_or(0, Vec::len)))
                    .collect();
                if let Some((pane, row)) = self.mapping_context {
                    let field_start = cells[0].col;
                    for (rank, &index) in order.iter().enumerate() {
                        self.restored_columns
                            .entry((pane, row, owners[index].col))
                            .or_insert((field_start, rank));
                    }
                }
                segs.clear();
                cell_bytes.clear();
                decos.clear();
                nbytes = 0;
                for (c, i) in fixed.chars().zip(order) {
                    let ci = owners[i];
                    let b0 = nbytes;
                    nbytes += c.len_utf8();
                    cell_bytes.push((ci.col, b0, nbytes));
                    if ci.style & (ST_UNDERLINE | ST_STRIKE) != 0 {
                        decos.push((b0, nbytes, ci.style, ci.fg, ci.ul));
                    }
                    match segs.last_mut() {
                        Some(s) if s.fg == ci.fg && s.style == ci.style => s.text.push(c),
                        _ => segs.push(Seg {
                            text: c.to_string(),
                            fg: ci.fg,
                            style: ci.style,
                        }),
                    }
                }
                cur_bytes = None;
            }
        }
        // same rule as bidi_plan: isolation keeps a Default paragraph's direction
        let auto = auto_paragraph_dir(segs.iter().flat_map(|s| s.text.chars()));
        if let Some(map) = technical::isolate(&mut segs) {
            if dir == ParagraphDir::Default {
                dir = auto;
            }
            for (_, start, finish) in &mut cell_bytes {
                map.range(start, finish);
            }
            for (start, finish, _, _, _) in &mut decos {
                map.range(start, finish);
            }
            if let Some((start, finish)) = &mut cur_bytes {
                map.range(start, finish);
            }
            nbytes = segs.iter().map(|seg| seg.text.len()).sum();
        }
        if let Some(mark) = base_direction_mark(dir) {
            let n = mark.len_utf8();
            segs[0].text.insert(0, mark);
            nbytes += n;
            for (_, start, finish) in &mut cell_bytes {
                *start += n;
                *finish += n;
            }
            for (start, finish, _, _, _) in &mut decos {
                *start += n;
                *finish += n;
            }
            if let Some((start, finish)) = cur_bytes.as_mut() {
                *start += n;
                *finish += n;
            }
        }
        // A base and its tashkeel occupy one terminal cell. Coalesce them
        // before highlighting, so overlays never darken the same cell twice.
        cell_bytes.sort_unstable();
        let mut merged: Vec<(usize, usize, usize)> = Vec::new();
        for (col, start, finish) in cell_bytes {
            if let Some(last) = merged.last_mut().filter(|last| last.0 == col) {
                last.1 = last.1.min(start);
                last.2 = last.2.max(finish);
            } else {
                merged.push((col, start, finish));
            }
        }
        let cell_bytes = merged;
        let background_by_col: std::collections::HashMap<_, _> = cells[..end]
            .iter()
            .filter(|c| c.bg != self.bg)
            .map(|c| (c.col, c.bg))
            .collect();
        // shape unconstrained (cached), then compress to the pane on overflow.
        // Align-left keeps glyph x near 0. An RTL paragraph is then shifted
        // so its rightmost glyph lands on the pane's right edge; the shaped
        // run itself does not change, so lam-alef and tashkeel stay put
        // relative to each other.
        let natw = self.measure(&segs, true);
        let mut scale = if natw > pane_w as f32 {
            pane_w as f32 / natw
        } else {
            1.0
        };
        let key = self.ensure_shaped(&segs, true);
        let mut mapped_cursor = None;
        let (paragraph_rtl, content_left, content_right) = {
            let buffer = &self.cache_hot[&key].buffer;
            let paragraph_rtl = buffer.layout_runs().next().is_some_and(|run| run.rtl);
            let content_right = buffer
                .layout_runs()
                .flat_map(|run| run.glyphs.iter().map(|g| g.x + g.w))
                .fold(0.0_f32, f32::max);
            (paragraph_rtl, content_left(buffer), content_right)
        };
        // Keep Claude's inverse trailing blank inside the shaped field.
        // A right-aligned paragraph already has that room on its left.
        let claude_reserve = if !align_edge
            && claude
            && paragraph_rtl
            && cells[end..].iter().any(|c| c.bg != self.bg)
        {
            self.cell_w.round() as i32
        } else {
            0
        };
        // Where the cells after the text (the cursor waiting at a prompt,
        // inverse blanks) attach: the edge of the LOGICALLY last cell, on
        // the side its direction grows toward. cosmic's past-the-end
        // `cursor_position` reads the VISUALLY last glyph instead, so on
        // `... - total` in an RTL paragraph, or `... مع العربية` in an LTR
        // one, the end cursor landed on top of a letter. Claude rows keep
        // the old anchor: their cell order is restored, not logical.
        let last_col = cells[end - 1].col;
        let end_geom: Option<(f32, bool)> = if claude {
            self.cache_hot[&key]
                .buffer
                .layout_runs()
                .filter_map(|run| {
                    run.cursor_position(&cosmic_text::Cursor::new(0, nbytes))
                        .map(|x| (x, run.rtl))
                })
                .last()
        } else {
            cell_bytes
                .iter()
                .find(|cb| cb.0 == last_col)
                .and_then(|&(_, b0, b1)| {
                    self.cache_hot[&key].buffer.layout_runs().find_map(|run| {
                        let spans = highlight_spans(&run_spans(&run), run.text, b0, b1);
                        let lo = spans.iter().map(|s| s.0).reduce(f32::min)?;
                        let hi = spans.iter().map(|s| s.0 + s.1).reduce(f32::max)?;
                        let rtl = run
                            .glyphs
                            .iter()
                            .find(|g| g.start <= b0 && b0 < g.end)
                            .is_some_and(|g| g.level.is_rtl());
                        Some((if rtl { lo } else { hi }, rtl))
                    })
                })
        };
        // Blanks after the text are trailing neutrals: UAX#9 gives them the
        // paragraph's direction, not the last letter's, so they start from
        // the line's visual end. `C:\>مرحبا` followed by spaces grows right
        // of the whole line, not left from the Arabic's logical end into
        // the prompt. Only the cell right after the text keeps `end_geom`:
        // with no blank before it, it is the next letter's slot.
        let para_end: Option<(f32, bool)> = if claude {
            end_geom
        } else {
            let run = self.cache_hot[&key].buffer.layout_runs().next();
            run.and_then(|run| {
                let edges = run.glyphs.iter();
                if paragraph_rtl {
                    edges.map(|g| g.x).reduce(f32::min)
                } else {
                    edges.map(|g| g.x + g.w).reduce(f32::max)
                }
            })
            .map(|x| (x, paragraph_rtl))
        };
        let end_for = |trailing: bool| if trailing { para_end } else { end_geom };
        // An RTL end grows LEFT. Typing Arabic at a shell prompt
        // (`$ الامر`) leaves the cursor there, and when the row starts at
        // the pane edge it mapped outside the clip and vanished. Shift the
        // text right just enough to show it. Rows with room on the left
        // (TUI fields, Claude's `> `) keep their place: the shift is only
        // what the clip would hide.
        let text_end_col = last_col + cells[end - 1].w;
        let cursor_end = cursor_col.and_then(|col| end_for(col > text_end_col));
        // How far the end cursor hangs past the anchor, and how far left of
        // the clip that puts it when the line is drawn at `x0 + edge`.
        let deficit = |scale: f32, edge: i32| -> i32 {
            match (cursor_col, cursor_end) {
                (Some(col), Some((end_x, true))) if col >= text_end_col => {
                    let need = ((col - text_end_col + 1) as f32 * self.cell_w).round() as i32;
                    (clip.0 - (x0 + edge + (end_x * scale).round() as i32 - need)).max(0)
                }
                _ => 0,
            }
        };
        let mut edge = rtl_edge(
            align_edge,
            paragraph_rtl,
            pane_w,
            (content_left, content_right),
            scale,
        );
        let mut cursor_reserve = deficit(scale, edge);
        // The cursor grew off the left of the clip. Shrink until the flush
        // line and that cursor both fit, then measure the deficit again:
        // a shorter line sits further right, so the cursor usually comes
        // back inside without a second shove.
        if cursor_reserve > 0 {
            let reserve = claude_reserve.max(cursor_reserve);
            let drawn = edge + reserve + (content_right * scale).round() as i32;
            if drawn > pane_w {
                scale = ((pane_w - reserve).max(1) as f32 / natw).min(scale);
                edge = rtl_edge(
                    align_edge,
                    paragraph_rtl,
                    pane_w,
                    (content_left, content_right),
                    scale,
                );
                cursor_reserve = deficit(scale, edge);
            }
        }
        let reserve = claude_reserve.max(cursor_reserve);
        let text_x0 = x0 + edge + reserve;
        let mut backgrounds = Vec::new();
        // drawn letter boxes, so a cursor past the text can avoid them
        let blank_cols: std::collections::HashSet<usize> = cells[..end]
            .iter()
            .filter(|c| c.c == ' ')
            .map(|c| c.col)
            .collect();
        let mut letters: Vec<(i32, i32)> = Vec::new();
        for run in self.cache_hot[&key].buffer.layout_runs() {
            let glyphs = run_spans(&run);
            for &(col, b0, b1) in &cell_bytes {
                let rtl = !claude
                    && run
                        .glyphs
                        .iter()
                        .find(|g| g.start <= b0 && b0 < g.end)
                        .is_some_and(|g| g.level.is_rtl());
                for (hx, hw) in highlight_spans(&glyphs, run.text, b0, b1) {
                    let left = text_x0 + (hx * scale).round() as i32;
                    let right = text_x0 + ((hx + hw) * scale).round() as i32;
                    let bounds = (left, (right - left).max(1), rtl);
                    if !blank_cols.contains(&col) {
                        letters.push((left, right));
                    }
                    if let Some(&bg) = background_by_col.get(&col) {
                        backgrounds.push((bounds.0, bounds.1, bg));
                    }
                    if hover.is_some_and(|(start, finish)| col >= start && col < finish) {
                        let th = (self.cell_h / 14.0).max(1.0) as i32;
                        push_rect(
                            out,
                            clip,
                            left,
                            y + self.cell_h.round() as i32 - th,
                            bounds.1,
                            th,
                            c4(link_underline(self.bg), 255),
                        );
                    }
                    if let Some((pane, row)) = self.mapping_context {
                        self.cell_geometry
                            .entry((pane, row, col))
                            .or_default()
                            .push(bounds);
                    }
                    if cursor_col == Some(col) {
                        mapped_cursor = Some((bounds.0, bounds.1));
                    }
                }
            }
        }
        let x_at = |col: usize, trailing: bool| {
            end_for(trailing).map(|(x, rtl)| {
                let anchor = text_x0 + (x * scale).round() as i32;
                let (x, width) = cell_past_text(anchor, col - text_end_col, self.cell_w, rtl);
                (x, width, rtl)
            })
        };
        for ci in cells[end..].iter().filter(|ci| ci.bg != self.bg) {
            if let Some((x, width, rtl)) = x_at(ci.col, true) {
                backgrounds.push((x, width, ci.bg));
                if let Some((pane, row)) = self.mapping_context {
                    self.cell_geometry
                        .entry((pane, row, ci.col))
                        .or_default()
                        .push((x, width, rtl));
                }
            }
        }
        if let Some(col) = cursor_col.filter(|col| *col >= text_end_col) {
            if let Some((x, width, rtl)) = x_at(col, col > text_end_col) {
                mapped_cursor = Some(fit_past_end_cursor(x, width, rtl, &letters));
            }
        }
        // A single letter's block is the union of its cell and its ink, so
        // reh and seen stick out and a thin `l` or alef does not shrink into
        // a bar. Lam-alef stays an ink split. The cell past the text is
        // unchanged: on 22bc5d66 that cursor already sits at the logical end.
        //
        // Only the cursor cell is measured while painting. The other cells
        // wait for a click (`warm_row_ink`), and the box goes to `click_boxes`,
        // never to `cell_geometry`. Selection and search draw one rect per
        // span of `cell_geometry`; a second box there darkens the cell twice.
        if !claude {
            if let Some(col) = cursor_col.filter(|col| *col < text_end_col) {
                if let Some(&(_, b0, b1)) = cell_bytes.iter().find(|cell| cell.0 == col) {
                    if let Some((x, w)) = self.ink_box(&key, b0, b1) {
                        let (left, iw) = self.snap_ink_box(text_x0, scale, x, w);
                        mapped_cursor = Some((left, iw));
                        if let Some((pane, row)) = self.mapping_context {
                            let rtl = self
                                .cell_geometry
                                .get(&(pane, row, col))
                                .and_then(|spans| spans.first())
                                .map(|span| span.2)
                                .unwrap_or(false);
                            self.click_boxes.insert((pane, row, col), (left, iw, rtl));
                        }
                    }
                }
            }
            // moved, not cloned: this runs for every bidi row every frame
            if let Some((pane, row)) = self.mapping_context {
                self.row_shape.insert(
                    (pane, row),
                    RowShape {
                        key,
                        cells: cell_bytes,
                        text_x0,
                        scale,
                    },
                );
            }
        }
        backgrounds.sort_unstable();
        backgrounds.dedup();
        for (left, width, bg) in backgrounds {
            push_rect(
                out,
                clip,
                left,
                y,
                width,
                self.cell_h.ceil() as i32,
                self.content_bg(bg),
            );
        }
        self.draw_run(&segs, true, out, clip, text_x0 as f32, y, scale);
        // decorations through the shaped layout: each byte span becomes the
        // (possibly several, possibly reordered) glyph rects it occupies
        if !decos.is_empty() {
            let key = self.ensure_shaped(&segs, true);
            let mut rects: Vec<PxDeco> = Vec::new();
            for run in self.cache_hot[&key].buffer.layout_runs() {
                let glyphs = run_spans(&run);
                for &(b0, b1, style, fg, ul) in &decos {
                    for (hx, hw) in highlight_spans(&glyphs, run.text, b0, b1) {
                        let dx0 = text_x0 + (hx * scale).round() as i32;
                        let dx1 = text_x0 + ((hx + hw) * scale).round() as i32;
                        rects.push((dx0, dx1, style, fg, ul));
                    }
                }
            }
            for (dx0, dx1, style, fg, ul) in rects {
                let (cw, ch) = (self.cell_w, self.cell_h);
                push_deco(out, clip, dx0, dx1, y, cw, ch, (style, fg, ul));
            }
        }
        if mapped_cursor.is_some() {
            return mapped_cursor;
        }
        if let Some((b0, b1)) = cur_bytes {
            let key = self.ensure_shaped(&segs, true);
            for run in self.cache_hot[&key].buffer.layout_runs() {
                // 0.19: highlight yields per-segment rects — merge to one
                let merged = highlight_spans(&run_spans(&run), run.text, b0, b1)
                    .into_iter()
                    .fold(None, |acc, (x, w)| {
                        Some(match acc {
                            None => (x, x + w),
                            Some((lo, hi)) => (x.min(lo), (x + w).max(hi)),
                        })
                    });
                if let Some((lo, hi)) = merged {
                    return Some((
                        text_x0 + (lo * scale).round() as i32,
                        (((hi - lo) * scale).ceil() as i32).max(2),
                    ));
                }
            }
        }
        None
    }

    /// Logical grid column under a pane-local pixel, for a row that takes
    /// the bidi path: the caller asks `viewport_row_layout` for that and for
    /// `dir`. A grid row's `x / cell_w` column is already the stored cell.
    ///
    /// The shaped run is the one `draw_line_bidi` just cached, so the glyph
    /// under the pointer and the glyph on screen are the same box. Claude
    /// rows go through `restore_bidi_map` first: the display is restored
    /// logical order, the column we report is still Claude's grid column.
    #[allow(clippy::too_many_arguments)]
    pub fn logical_column_for(
        &mut self,
        cells: &[SnapCell],
        x_in_pane: f32,
        pane_w: i32,
        claude: bool,
        dir: ParagraphDir,
        grid_cols: usize,
        align_edge: bool,
    ) -> Option<usize> {
        let infos: Vec<CellInfo> = cells
            .iter()
            .map(|c| {
                let (fg, bg, style) = self.cell_paint(c.fg, c.bg, c.flags);
                CellInfo {
                    col: c.col,
                    w: c.w,
                    c: c.c,
                    zw: if c.zw.is_empty() {
                        None
                    } else {
                        Some(c.zw.clone())
                    },
                    fg,
                    bg,
                    style,
                    ul: fg,
                }
            })
            .collect();
        let plan = bidi_plan(&infos, claude, self.fg, None, dir, self.digit_shaping)?;
        let natw = self.measure(&plan.segs, true);
        let scale = if natw > pane_w as f32 {
            pane_w as f32 / natw
        } else {
            1.0
        };
        let key = self.ensure_shaped(&plan.segs, true);
        let (paragraph_rtl, content, glyphs) = {
            let buffer = &self.cache_hot[&key].buffer;
            let paragraph_rtl = buffer.layout_runs().next().is_some_and(|run| run.rtl);
            let content_right = buffer
                .layout_runs()
                .flat_map(|run| run.glyphs.iter().map(|g| g.x + g.w))
                .fold(0.0_f32, f32::max);
            let mut glyphs = Vec::new();
            for run in buffer.layout_runs() {
                glyphs.extend(run_spans(&run));
            }
            (paragraph_rtl, (content_left(buffer), content_right), glyphs)
        };
        let origin = rtl_edge(align_edge, paragraph_rtl, pane_w, content, scale) as f32;
        let mut boxes = crate::mouse::boxes_for_glyphs(&glyphs, scale, |byte| {
            crate::mouse::col_for_byte(&plan.byte_cols, byte)
        });
        for b in &mut boxes {
            b.x0 += origin;
            b.x1 += origin;
        }
        let last = grid_cols.saturating_sub(1);
        let fallback = cells.first().map(|c| c.col).unwrap_or(0).min(last);
        Some(crate::mouse::column_for_click(
            x_in_pane,
            &boxes,
            self.cell_w,
            plan.first_blank,
            last,
            fallback,
        ))
    }

    /// A row without Arabic (prompts, code, TUIs): strict grid placement.
    /// ASCII batches into runs pinned at col*cell_w; every other glyph draws
    /// per cell, compressed into its box when wider.
    fn draw_line_grid(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x0: i32,
        y: i32,
        cells: &[CellInfo],
        hover: Option<(usize, usize)>,
    ) {
        let shown: Vec<CellInfo>;
        let cells = if shapes_digits(self.digit_shaping, cells) {
            shown = cells.iter().map(CellInfo::with_arabic_digit).collect();
            &shown[..]
        } else {
            cells
        };
        for ci in cells.iter().filter(|c| c.bg != self.bg) {
            let left = x0 + (ci.col as f32 * self.cell_w).round() as i32;
            let right = x0 + ((ci.col + ci.w) as f32 * self.cell_w).round() as i32;
            push_rect(
                out,
                clip,
                left,
                y,
                right - left,
                self.cell_h.ceil() as i32,
                self.content_bg(ci.bg),
            );
        }
        let n = cells.len();
        let mut i = 0;
        // underline/strikethrough decorations: (col_start, col_end, style, fg)
        let mut decos: Vec<Deco> = Vec::new();
        let mut note_deco = |ci: &CellInfo| {
            if ci.style & (ST_UNDERLINE | ST_STRIKE) == 0 {
                return;
            }
            match decos.last_mut() {
                Some((_, end, st, fg, ul))
                    if *end == ci.col && *st == ci.style && *fg == ci.fg && *ul == ci.ul =>
                {
                    *end = ci.col + ci.w;
                }
                _ => decos.push((ci.col, ci.col + ci.w, ci.style, ci.fg, ci.ul)),
            }
        };
        while i < n {
            let ci = &cells[i];
            // batch a contiguous ASCII run as ONE shaped buffer so the shaper
            // forms programming ligatures (-> => != >= ...). Only when
            // ligatures are enabled; otherwise every cell shapes alone below.
            if self.ligatures && ci.c.is_ascii() {
                let col0 = ci.col;
                let mut segs: Vec<Seg> = Vec::new();
                let mut expect = ci.col;
                let mut j = i;
                while j < n {
                    let cj = &cells[j];
                    if !cj.c.is_ascii() || cj.col != expect {
                        break;
                    }
                    note_deco(cj);
                    match segs.last_mut() {
                        Some(s) if s.fg == cj.fg && s.style == cj.style => {
                            cj.push_grid_text(&mut s.text)
                        }
                        _ => {
                            let mut s = String::new();
                            cj.push_grid_text(&mut s);
                            segs.push(Seg {
                                text: s,
                                fg: cj.fg,
                                style: cj.style,
                            });
                        }
                    }
                    expect = cj.col + cj.w;
                    j += 1;
                }
                // trailing blanks paint nothing (bg rects are separate)
                while let Some(s) = segs.last_mut() {
                    while s.text.ends_with(' ') {
                        s.text.pop();
                    }
                    if s.text.is_empty() {
                        segs.pop();
                    } else {
                        break;
                    }
                }
                if !segs.is_empty() {
                    self.draw_run(
                        &segs,
                        false,
                        out,
                        clip,
                        x0 as f32 + col0 as f32 * self.cell_w,
                        y,
                        1.0,
                    );
                }
                i = j;
            } else {
                // one cell, shaped alone: no adjacent context for the shaper
                // to ligate (ligatures off), and exotic glyphs (icons, box
                // drawing, CJK) get pinned to their box, compressed if wider
                note_deco(ci);
                // to the same pixels as the cell's background
                let left = x0 + (ci.col as f32 * self.cell_w).round() as i32;
                let right = x0 + ((ci.col + ci.w) as f32 * self.cell_w).round() as i32;
                let (w, h) = ((right - left).max(0) as u32, self.row_px);
                let drawn = (crate::boxdraw::covers(ci.c) && ci.zw.is_none())
                    .then(|| self.atlas.drawn(ci.c, w, h))
                    .flatten();
                // a cell too large for a drawn shape takes the font's
                if let Some(e) = drawn {
                    push_quad(
                        out,
                        clip,
                        left as f32,
                        y as f32,
                        w as f32,
                        h as f32,
                        e.layer,
                        e.u0,
                        e.v0,
                        e.u1,
                        e.v1,
                        c4(ci.fg, 255),
                    );
                } else if ci.c != ' ' {
                    let mut s = String::new();
                    ci.push_grid_text(&mut s);
                    // A lone Arabic letter is an RTL paragraph. Shaped with
                    // no alignment it sits at the far end of the 1_000_000 px
                    // buffer and the clip throws it away, so `bidi.mode = off`
                    // (and explicit BDSM, which also takes this path) drew
                    // nothing. Pin it to the cell: storage order, left to
                    // right, no reordering across cells. LTR glyphs already
                    // start at 0 either way and keep the old alignment.
                    let align_left = s.chars().any(is_rtl);
                    let seg = [Seg {
                        text: s,
                        fg: ci.fg,
                        style: ci.style,
                    }];
                    let natw = self.measure(&seg, align_left);
                    // An icon is as wide as it is high. Prompts leave a space
                    // after one, so it may use that instead of being squeezed.
                    // Past the last column there is none: the pane ends.
                    let end = x0 as f32 + (ci.col + ci.w + 1) as f32 * self.cell_w;
                    let roomy = symbol_family(ci.c) == Some(SYMBOLS_FAMILY)
                        && end <= (clip.0 + clip.2) as f32 + 0.5
                        && cells
                            .get(i + 1)
                            .is_none_or(|next| next.c == ' ' || next.col > ci.col + ci.w);
                    let boxw = (ci.w + usize::from(roomy)) as f32 * self.cell_w;
                    let scale = if natw > boxw + 0.5 { boxw / natw } else { 1.0 };
                    self.draw_run(
                        &seg,
                        align_left,
                        out,
                        clip,
                        x0 as f32 + ci.col as f32 * self.cell_w,
                        y,
                        scale,
                    );
                }
                i += 1;
            }
        }
        // decoration lines over the text (underline hugs the cell bottom)
        for (c0, c1, style, fg, ul) in decos {
            let dx0 = x0 + (c0 as f32 * self.cell_w).round() as i32;
            let dx1 = x0 + (c1 as f32 * self.cell_w).round() as i32;
            let (cw, ch) = (self.cell_w, self.cell_h);
            push_deco(out, clip, dx0, dx1, y, cw, ch, (style, fg, ul));
        }
        // Grid rows are column-exact, so the hover underline is too. These
        // cells can be one piece of a row, and the link stand in another.
        let ends = cells.first().zip(cells.last());
        if let Some(((h0, h1), (first, last))) = hover.zip(ends) {
            let (h0, h1) = (h0.max(first.col), h1.min(last.col + last.w));
            if h1 > h0 {
                let dx0 = x0 + (h0 as f32 * self.cell_w).round() as i32;
                let dx1 = x0 + (h1 as f32 * self.cell_w).round() as i32;
                let th = (self.cell_h / 14.0).max(1.0) as i32;
                let uy = y + self.cell_h.round() as i32 - th - 1;
                push_rect(
                    out,
                    clip,
                    dx0,
                    uy,
                    (dx1 - dx0).max(1),
                    th,
                    c4(link_underline(self.bg), 255),
                );
            }
        }
    }

    /// TUIs position separate labels and borders by terminal columns. Keep
    /// those anchors while shaping each text field (including Arabic) together.
    #[allow(clippy::too_many_arguments)]
    fn draw_line_tui(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x0: i32,
        y: i32,
        cells: &[CellInfo],
        claude: bool,
        boxed: bool,
        cursor_col: Option<usize>,
        dir: ParagraphDir,
        hover: Option<(usize, usize)>,
    ) -> Option<(i32, i32)> {
        let own_bg = self.bg;
        let at = |i: usize| crate::claude_rows::FieldCell {
            col: cells[i].col,
            w: cells[i].w,
            c: cells[i].c,
            plain: cells[i].bg == own_bg,
        };
        let split = crate::claude_rows::TuiSplit::new(cells.len(), at, claude, boxed);
        // The caret stands at its place in the text, not over the letter there.
        let logical_caret = split.logical_prompt || boxed;
        let mut i = 0;
        let mut cursor = None;
        while i < cells.len() {
            let start = i;
            let (end, text) = split.piece(i, cells.len(), at);
            i = end;
            if !text {
                self.draw_line_grid(out, clip, x0, y, &cells[start..end], hover);
                self.note_grid_geometry(x0, &cells[start..end]);
                continue;
            }
            let field = &cells[start..i];
            if field.iter().any(|c| is_rtl(c.c)) {
                let left = (field[0].col as f32 * self.cell_w).round() as i32;
                let last = &field[field.len() - 1];
                let right = ((last.col + last.w) as f32 * self.cell_w).round() as i32;
                let field_left = (x0 + left).max(clip.0);
                let field_right = (x0 + right).min(clip.0 + clip.2);
                // Keep vertical headroom for tashkeel; only the field's
                // horizontal boundary is tighter than the enclosing pane.
                let field_clip = (
                    field_left,
                    clip.1,
                    (field_right - field_left).max(0),
                    clip.3,
                );
                let field_cursor =
                    cursor_col.filter(|col| *col >= field[0].col && *col <= last.col + last.w);
                let source_cursor = if logical_caret {
                    field_cursor
                        .and_then(|col| claude_logical_cursor_cell(field, col - field[0].col))
                        .or(field_cursor)
                } else {
                    field_cursor
                };
                let mapped = self.draw_line_bidi(
                    out,
                    field_clip,
                    x0 + left,
                    y,
                    right - left,
                    field,
                    claude,
                    source_cursor,
                    dir,
                    hover,
                    false,
                );
                cursor = mapped.or(cursor);
            } else {
                self.draw_line_grid(out, clip, x0, y, field, hover);
                self.note_grid_geometry(x0, field);
            }
        }
        cursor
    }

    /// A table row Claude laid out as one line, drawn as the row it stood
    /// for: `table` lists the cells in logical order. The drawing has columns
    /// of its own, so what a click, the selection and copy look up is filed
    /// under the grid column each cell came from.
    #[allow(clippy::too_many_arguments)]
    fn draw_claude_table(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x0: i32,
        y: i32,
        cells: &[CellInfo],
        table: &[usize],
        cursor_col: Option<usize>,
        hover: Option<(usize, usize)>,
    ) -> Option<(i32, i32)> {
        let mut col = cells[0].col;
        let mut moved = Vec::with_capacity(cells.len());
        // (drawn column, grid column)
        let mut from = Vec::with_capacity(cells.len());
        for &i in table {
            from.push((col, cells[i].col));
            moved.push(cells[i].at_col(col));
            col += cells[i].w;
        }
        let drawn = |grid: usize| from.iter().find(|m| m.1 == grid).map_or(grid, |m| m.0);
        let hover = hover.and_then(|(a, b)| {
            let cols = from.iter().filter(|m| (a..b).contains(&m.1)).map(|m| m.0);
            Some((cols.clone().min()?, cols.max()? + 1))
        });
        let cursor = self.draw_line_tui(
            out,
            clip,
            x0,
            y,
            &moved,
            false,
            false,
            cursor_col.map(drawn),
            ParagraphDir::Default,
            hover,
        );
        if let Some((pane, row)) = self.mapping_context {
            // measured in drawn columns, and per row: only letters' exact ink
            self.row_shape.remove(&(pane, row));
            let boxes: Vec<_> = from
                .iter()
                .filter_map(|m| Some((m.1, self.cell_geometry.remove(&(pane, row, m.0))?)))
                .collect();
            let clicks: Vec<_> = from
                .iter()
                .filter_map(|m| Some((m.1, self.click_boxes.remove(&(pane, row, m.0))?)))
                .collect();
            for (col, spans) in boxes {
                self.cell_geometry.insert((pane, row, col), spans);
            }
            for (col, span) in clicks {
                self.click_boxes.insert((pane, row, col), span);
            }
            let start = cells[0].col;
            for (rank, m) in from.iter().enumerate() {
                self.restored_columns
                    .entry((pane, row, m.1))
                    .or_insert((start, rank));
            }
        }
        cursor
    }

    /// Cells a field row draws on the grid record their column boxes, the
    /// way shaped fields do, so `hit_cell` answers a click on a border or a
    /// Latin field instead of leaving it to whole-line shaping.
    fn note_grid_geometry(&mut self, x0: i32, cells: &[CellInfo]) {
        let Some((pane, row)) = self.mapping_context else {
            return;
        };
        for ci in cells {
            let left = x0 + (ci.col as f32 * self.cell_w).round() as i32;
            let right = x0 + ((ci.col + ci.w) as f32 * self.cell_w).round() as i32;
            self.cell_geometry
                .entry((pane, row, ci.col))
                .or_default()
                .push((left, right - left, false));
        }
    }

    /// One grid line, in the same cell order `display_iter` feeds a row.
    /// Test helper: production draws from the frame photograph.
    #[cfg(test)]
    fn cells_of_line<T: alacritty_terminal::event::EventListener>(
        &self,
        term: &Term<T>,
        line: alacritty_terminal::index::Line,
    ) -> Vec<CellInfo> {
        use alacritty_terminal::index::Column;
        let row = &term.grid()[line];
        let mut cells = Vec::new();
        for col in 0..term.columns() {
            let cell = &row[Column(col)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let w = if cell.flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            let (fg, bg, style) = self.cell_paint(cell.fg, cell.bg, cell.flags);
            let ch = if cell.flags.intersects(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            };
            cells.push(CellInfo {
                col,
                w,
                c: ch,
                zw: cell.zerowidth().map(|z| z.to_vec()),
                fg,
                bg,
                style,
                ul: cell.underline_color().map_or(fg, |c| self.ansi_rgb(c)),
            });
        }
        cells
    }

    /// The frame photograph's raw cells through the same theme mapping
    /// `cells_of_line` applies: the peek row draws identically whether its
    /// cells came from a live grid or the frame.
    fn cells_of_frame(&self, raw: &[crate::pane_frame::FrameCell]) -> Vec<CellInfo> {
        let mut cells = Vec::new();
        for fc in raw {
            let (fg, bg, style) = self.cell_paint(fc.fg, fc.bg, fc.flags);
            let ch = if fc.flags.intersects(Flags::HIDDEN) {
                ' '
            } else {
                fc.c
            };
            cells.push(CellInfo {
                col: fc.col,
                w: fc.w(),
                c: ch,
                zw: if fc.zw.is_empty() {
                    None
                } else {
                    Some(fc.zw.clone())
                },
                fg,
                bg,
                style,
                ul: fc.ul.map_or(fg, |c| self.ansi_rgb(c)),
            });
        }
        cells
    }

    /// Claude paints its editor continuations on separate terminal rows.
    /// Its prompt uses a nonbreaking separator, continuation rows have a
    /// two-cell margin, and a full-width rule closes the editor.
    fn record_claude_draft(&mut self, pane: Rect, lines: &[Vec<CellInfo>], width: usize) {
        let Some(start) = lines.iter().rposition(|cells| {
            matches!(cells.first(), Some(c) if c.col == 0 && c.c == '❯')
                && matches!(cells.get(1), Some(c) if c.col == 1 && c.c == '\u{a0}')
        }) else {
            return;
        };
        let mut rows = lines[start..].iter();
        let prompt = rows.next().unwrap();
        let mut draft = vec![prompt];
        for row in rows {
            if row.first().is_some_and(|cell| cell.c == '─')
                && row.iter().filter(|cell| cell.c == '─').count() >= width.saturating_sub(4)
            {
                break;
            }
            if !row
                .get(..2)
                .is_some_and(|margin| margin.iter().all(|cell| cell.c == ' '))
            {
                return;
            }
            draft.push(row);
        }
        if start + draft.len() == lines.len() {
            return;
        }

        for (offset, row) in draft.iter().enumerate() {
            let content_end = row
                .iter()
                .rfind(|cell| !cell.c.is_whitespace())
                .map_or(2, |cell| cell.col + cell.w);
            let wraps_word = draft.get(offset + 1).is_some_and(|next| {
                let word: usize = next
                    .iter()
                    .filter(|cell| cell.col >= 2)
                    .take_while(|cell| !cell.c.is_whitespace())
                    .map(|cell| cell.w)
                    .sum();
                // If the next word could fit, the visual break provides no
                // evidence of wrapping. Keep that newline as written.
                content_end > 2 && content_end < width && word > 0 && content_end + 1 + word > width
            });
            self.claude_draft_rows.insert(
                (pane, start + offset),
                ClaudeDraftRow {
                    content: 2..content_end,
                    wraps_word,
                },
            );
        }
    }

    /// Paint one viewport row. `vis` is the row's place in the pane (`-1`
    /// is the history line above it); the geometry key is that row, or
    /// [`crate::scroll::PEEK_ROW`] for the line above. Shaping is the same
    /// path a fully visible row takes.
    #[allow(clippy::too_many_arguments)]
    fn paint_row(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        px: i32,
        pw: i32,
        y: i32,
        vis: i32,
        cells: &[CellInfo],
        view: &PaneView,
        alt: bool,
        cursor_vrow: i32,
        ccol: usize,
        dir: ParagraphDir,
        follow_rtl: bool,
        wraps: bool,
        rule: &[usize],
    ) -> Option<(i32, i32)> {
        if cells.is_empty() {
            return None;
        }
        let key = if vis < 0 {
            crate::scroll::PEEK_ROW
        } else {
            vis as usize
        };
        // Rows are not all the same height when the line height is a fraction.
        // What is drawn to the cell has to reach the next one exactly.
        let edge = |row: i32| (row as f32 * self.cell_h).round() as i32;
        self.row_px = (edge(vis + 1) - edge(vis)).max(1) as u32;
        self.mapping_context = Some((view.rect, key));
        let hover_key = if vis < 0 {
            crate::scroll::PEEK_ROW
        } else {
            vis as usize
        };
        let hover = if let Some(&cols) = self.flow_rows.get(&(view.rect, key)) {
            view.link_hover.and_then(|(row, a, b)| {
                let mut matching = cells
                    .iter()
                    .filter(|c| c.col / cols == row && a <= c.col % cols && c.col % cols < b)
                    .map(|c| c.col);
                let first = matching.next()?;
                Some((first, matching.next_back().unwrap_or(first) + 1))
            })
        } else {
            view.link_hover
                .and_then(|(row, a, b)| (row == hover_key).then_some((a, b)))
        };
        // Explicit BDSM: the application sent visual order (and, per the
        // recommendation, presentation forms). The grid path does not
        // run UAX#9 and does not reshape. Implicit mode keeps the
        // whole-line shaper, with SCP's base direction if one was set.
        let arabic = cells.iter().any(|ci| is_rtl(ci.c));
        let row_claude = view.claude && view.claude_from.is_none_or(|start| vis as i64 >= start);
        // A wrapped tail of an RTL paragraph (`follow_rtl`) stays on the
        // bidi path even when this row itself has no Arabic letter.
        if (arabic || follow_rtl || self.flow_rows.contains_key(&(view.rect, key))) && view.reorder
        {
            let on_row = cursor_vrow == vis;
            let col = if on_row { Some(ccol) } else { None };
            let boxed = row_claude && self.claude_draft_rows.contains_key(&(view.rect, key));
            // Alternate-screen rows stay in their grid columns: a TUI
            // positioned the cells. The primary screen's prose aligns
            // an RTL paragraph to the pane's right edge, but an inline
            // TUI that draws boxes there takes the same field path.
            if let Some(table) = row_claude.then(|| claude_table(cells, rule)).flatten() {
                self.draw_claude_table(out, clip, px, y, cells, &table, col, hover)
            } else if boxed || tui_path(row_claude, alt, cells) {
                // A cell of a box is a paragraph of its own. The direction
                // of the row is that of its first cell; only one the
                // program asked for holds for them all.
                let dir = if row_claude || alt {
                    dir
                } else if vis < 0 {
                    view.peek_dir
                } else {
                    view.line_dir.get(vis as usize).copied().unwrap_or_default()
                };
                self.draw_line_tui(out, clip, px, y, cells, row_claude, boxed, col, dir, hover)
            } else {
                self.whole_bidi_rows.insert((view.rect, key), wraps);
                self.draw_line_bidi(
                    out, clip, px, y, pw, cells, row_claude, col, dir, hover, !alt,
                )
            }
        } else {
            self.draw_line_grid(out, clip, px, y, cells, hover);
            None
        }
    }

    /// Draw one pane's terminal into its rect. Test adapter: production
    /// draws from the pane's frame photograph; a bare `Term` is captured
    /// into a fresh frame here so the render tests keep their seam.
    /// UI/UX 2a: a content background at the user's opacity, PREMULTIPLIED
    /// because the composition surface blends src-over with premultiplied
    /// alpha. At 255 this is exactly `c4(bg, 255)`.
    fn content_bg(&self, bg: (u8, u8, u8)) -> [f32; 4] {
        let a = self.content_alpha as f32 / 255.0;
        [
            bg.0 as f32 / 255.0 * a,
            bg.1 as f32 / 255.0 * a,
            bg.2 as f32 / 255.0 * a,
            a,
        ]
    }

    #[cfg(test)]
    pub fn draw_pane<T: alacritty_terminal::event::EventListener>(
        &mut self,
        out: &mut Vec<Vertex>,
        view: &PaneView,
        term: &Term<T>,
    ) {
        let mut frame = crate::pane_frame::PaneFrame::new();
        frame.capture_grid(term);
        self.draw_pane_with_selection(out, view, &frame, None);
    }

    pub(crate) fn draw_pane_with_selection(
        &mut self,
        out: &mut Vec<Vertex>,
        view: &PaneView,
        frame: &crate::pane_frame::PaneFrame,
        visual_selection: Option<&VisualSelection>,
    ) {
        self.cell_geometry
            .retain(|(pane, _, _), _| *pane != view.rect);
        self.flow_rows.retain(|(pane, _), _| *pane != view.rect);
        self.flow_cells.retain(|(pane, _, _), _| *pane != view.rect);
        let (px, py, pw, ph) = view.rect;
        let clip = view.rect;
        // UI/UX 2a: the pane's base tint is the frame CLEAR (below inline
        // images, which the GPU draws first); a quad here would cover them.
        let rows = frame.rows;
        let history = frame.history as usize;
        let cursor = frame.cursor;
        let selection = frame.selection_range;
        let selected = |point| match visual_selection {
            Some(visual) => visual.points.contains(&point),
            None => selection.is_some_and(|range| range.contains(point)),
        };
        // scrolled into history: viewport row = grid line + display offset.
        // `shift` is the sub-line remainder, in pixels downward. Zero keeps
        // every y on the row it had before smooth scroll.
        let off = frame.display_offset as i32;
        self.pane_offsets.insert(view.rect, off);
        self.rtl_rows.retain(|(pane, _)| *pane != view.rect);
        self.whole_bidi_rows
            .retain(|(pane, _), _| *pane != view.rect);
        self.restored_columns
            .retain(|(pane, _, _), _| *pane != view.rect);
        let shift = view.scroll_px.max(0);
        let cell_h = self.cell_h;
        let y_at = |row: i32| crate::scroll::content_y(py, row, cell_h, shift);
        let alt = frame.alt_screen;

        // collect the visible grid; paint non-default cell backgrounds as
        // pixel-snapped rects (EasyTer lesson: snap both edges so adjacent
        // cells share a boundary — no 1px seams)
        let mut lines: Vec<Vec<CellInfo>> = Vec::with_capacity(rows);
        lines.resize_with(rows, Vec::new);
        let mut sel_cells: Vec<(usize, usize, usize)> = Vec::new(); // (vrow, col, w)
        let mut hit_cells: Vec<(usize, usize, usize)> = Vec::new();
        let mut other_cells: Vec<(usize, usize, usize)> = Vec::new();
        for (li, span) in frame.row_spans.iter().enumerate() {
            for fc in &frame.cells[span.start..span.end] {
                let point = alacritty_terminal::index::Point::new(
                    alacritty_terminal::index::Line(li as i32 - off),
                    alacritty_terminal::index::Column(fc.col),
                );
                let col = fc.col;
                let w = fc.w();
                // text attributes -> style bits (weight/slant shape into the run;
                // under/strike draw as rects; DIM fades the color; HIDDEN blanks).
                // cell_paint is shared with the mouse hit-test so a click resolves
                // through the same shaped run this frame drew.
                let (mut fg, mut bg, style) = self.cell_paint(fc.fg, fc.bg, fc.flags);
                let ch = if fc.flags.intersects(Flags::HIDDEN) {
                    ' '
                } else {
                    fc.c
                };
                if selected(point) {
                    sel_cells.push((li, col, w));
                    // The overlay path is translucent and sits on top of the
                    // glyphs. High Contrast needs an opaque system selection
                    // with system text, painted as the cell itself.
                    if self.grid_follows_hc {
                        fg = self.chrome.selection_text;
                        bg = self.chrome.selection;
                    }
                }
                if self.grid_follows_hc {
                    fg = self.cached_cell_contrast(fg, bg);
                }
                if view
                    .search_match
                    .is_some_and(|m| *m.start() <= point && point <= *m.end())
                {
                    hit_cells.push((li, col, w));
                } else if in_a_match(view.search_all, point) {
                    other_cells.push((li, col, w));
                }
                let zw = if fc.zw.is_empty() {
                    None
                } else {
                    Some(fc.zw.clone())
                };
                let ul = fc.ul.map_or(fg, |c| self.ansi_rgb(c));
                lines[li].push(CellInfo {
                    col,
                    w,
                    c: ch,
                    zw,
                    fg,
                    bg,
                    style,
                    ul,
                });
            }
        }

        let ink = if self.grid_follows_hc {
            self.fg
        } else {
            spell_underline(self.bg)
        };
        for word in &frame.spell {
            for (row, cells) in lines.iter_mut().enumerate().skip(word.start.0) {
                if row > word.end.0 {
                    break;
                }
                for cell in cells.iter_mut().filter(|c| word.covers(row, c.col)) {
                    cell.style = (cell.style & !UL_KIND) | ST_UNDERLINE | (UL_CURLY << UL_SHIFT);
                    cell.ul = ink;
                }
            }
        }

        // Into the row's own cells, so an Arabic folder in the prompt shapes
        // and orders the row with the suggestion in it.
        if let Some(cells) = lines
            .get_mut((frame.grid_cursor.line.0 + off) as usize)
            .filter(|_| !frame.ghost.is_empty())
        {
            let from = frame.grid_cursor.column.0;
            let shown = crate::suggest::shown(&frame.ghost, frame.columns.saturating_sub(from));
            let faded = if self.grid_follows_hc {
                self.fg
            } else {
                faded(self.fg, self.bg)
            };
            for (cell, c) in cells.iter_mut().filter(|c| c.col >= from).zip(shown) {
                cell.c = c;
                cell.fg = faded;
            }
        }

        // The branch, only where the row is empty: what is typed comes first.
        if let Some(cells) = frame
            .input_at
            .and_then(|(row, _)| lines.get_mut(usize::try_from(row).ok()?))
            .filter(|_| !frame.branch.is_empty())
        {
            let label = crate::suggest::shown(&frame.branch, MAX_BRANCH);
            let from = frame.columns.saturating_sub(label.len() + 3);
            let empty = |c: &CellInfo| c.col < from || c.c.is_whitespace();
            if from > 0 && cells.iter().all(empty) {
                let ink = if self.grid_follows_hc {
                    self.fg
                } else {
                    faded(self.fg, self.bg)
                };
                let label = std::iter::once('(').chain(label).chain([')']);
                for (cell, c) in cells.iter_mut().filter(|c| c.col > from).zip(label) {
                    cell.c = c;
                    cell.fg = ink;
                }
            }
        }

        self.claude_draft_rows
            .retain(|(pane, _), _| *pane != view.rect);
        if view.claude {
            self.record_claude_draft(view.rect, &lines, frame.columns.saturating_sub(1));
        }

        let native_cursor_row = cursor.point.line.0 + off;
        let native_ccol = cursor.point.column.0;
        let continued_rows = &frame.wrapped;
        // Positioned TUIs and visual-order application output retain their
        // grid. Prose reflow is view-only and keeps the same row budget.
        if view.reorder
            && !alt
            && !view.claude
            && view.line_dir.iter().all(|d| *d == ParagraphDir::Default)
        {
            for row in flow::reflow(&mut lines, continued_rows, frame.columns) {
                let cols = frame.columns;
                self.flow_rows.insert((view.rect, row), cols);
                for cell in &lines[row] {
                    self.flow_cells.insert(
                        (view.rect, cell.col / cols, cell.col % cols),
                        (row, cell.col),
                    );
                }
            }
        }
        let (cursor_vrow, ccol) = self
            .flow_cells
            .get(&(view.rect, native_cursor_row as usize, native_ccol))
            .map(|&(row, col)| (row as i32, col))
            .unwrap_or((native_cursor_row, native_ccol));
        let mut cursor_rect: Option<(i32, i32)> = None; // (x, w) via shaped layout
        let mut walk = ParagraphWalk::default();
        for (li, cells) in lines.iter().enumerate() {
            // The row's direction: SCP stamp, then the wrapped paragraph's
            // direction, then its own first strong letter.
            let explicit = view.line_dir.get(li).copied().unwrap_or_default();
            let continued = continued_rows[li];
            let row_claude = view.claude && view.claude_from.is_none_or(|start| li as i64 >= start);
            let auto =
                if row_claude && cells.iter().any(|ci| is_rtl(ci.c)) {
                    // the first letter of a visual row can be its last word
                    let text: String = cells.iter().map(|ci| ci.c).collect();
                    if crate::bidi::line_is_rtl_visual(&text) {
                        ParagraphDir::Rtl
                    } else {
                        ParagraphDir::Ltr
                    }
                } else {
                    auto_paragraph_dir(cells.iter().flat_map(|ci| {
                        std::iter::once(ci.c).chain(ci.zw.iter().flatten().copied())
                    }))
                };
            let rule = if row_claude {
                crate::bidi_table::nearest_rule(lines.len(), li, |i| {
                    lines[i].iter().map(|c| (c.col, c.c))
                })
            } else {
                Vec::new()
            };
            let (dir, follow_rtl) = walk.row(explicit, continued, auto);
            if dir == ParagraphDir::Rtl {
                self.rtl_rows.insert((view.rect, li));
            }
            if let Some(r) = self.paint_row(
                out,
                clip,
                px,
                pw,
                y_at(li as i32),
                li as i32,
                cells,
                view,
                alt,
                cursor_vrow,
                ccol,
                dir,
                follow_rtl,
                continued_rows[li + 1],
                &rule,
            ) {
                cursor_rect = Some(r);
            }
        }
        // One extra history row, shifted into the pane by `shift` and
        // clipped to the pane rect by every quad. A zero shift draws nothing
        // here, so the frame matches the unshifted viewport.
        if shift > 0 && off >= 0 && (off as usize) < history {
            let line = alacritty_terminal::index::Line(-(off + 1));
            let mut extra = self.cells_of_frame(&frame.peek);
            if self.grid_follows_hc {
                // the colours the rows under it get
                for c in &mut extra {
                    let column = alacritty_terminal::index::Column(c.col);
                    if selected(alacritty_terminal::index::Point::new(line, column)) {
                        c.fg = self.chrome.selection_text;
                        c.bg = self.chrome.selection;
                    }
                    c.fg = self.cached_cell_contrast(c.fg, c.bg);
                }
            }
            for c in &extra {
                let point = alacritty_terminal::index::Point::new(
                    line,
                    alacritty_terminal::index::Column(c.col),
                );
                if selected(point) {
                    sel_cells.push((crate::scroll::PEEK_ROW, c.col, c.w));
                }
                if view
                    .search_match
                    .is_some_and(|m| *m.start() <= point && point <= *m.end())
                {
                    hit_cells.push((crate::scroll::PEEK_ROW, c.col, c.w));
                } else if in_a_match(view.search_all, point) {
                    other_cells.push((crate::scroll::PEEK_ROW, c.col, c.w));
                }
            }
            // The peek row starts its own walk: an SCP stamp, else its
            // first strong letter. Row 0 does the same when the line above
            // it is off screen.
            let peek_dir =
                if view.peek_dir != ParagraphDir::Default {
                    view.peek_dir
                } else {
                    auto_paragraph_dir(extra.iter().flat_map(|ci| {
                        std::iter::once(ci.c).chain(ci.zw.iter().flatten().copied())
                    }))
                };
            let rule = if view.claude {
                crate::bidi_table::nearest_rule(lines.len() + 1, 0, |i| {
                    let line = if i == 0 { &extra } else { &lines[i - 1] };
                    line.iter().map(|c| (c.col, c.c))
                })
            } else {
                Vec::new()
            };
            if peek_dir == ParagraphDir::Rtl {
                self.rtl_rows.insert((view.rect, crate::scroll::PEEK_ROW));
            }
            if let Some(r) = self.paint_row(
                out,
                clip,
                px,
                pw,
                y_at(-1),
                -1,
                &extra,
                view,
                alt,
                cursor_vrow,
                ccol,
                peek_dir,
                false,
                continued_rows[0],
                &rule,
            ) {
                cursor_rect = Some(r);
            }
        }
        self.mapping_context = None;
        self.finish_pane_layout(view.rect);

        // translucent overlays above the text (EasyTer's stacking): selection
        // blue, the current search hit amber and the others a fainter amber
        let overlays = [
            (
                sel_cells.as_slice(),
                if self.grid_follows_hc {
                    None
                } else {
                    Some(SELECTION_RGBA)
                },
            ),
            (other_cells.as_slice(), Some((SEARCH_RGBA.0, 48))),
            (hit_cells.as_slice(), Some(SEARCH_RGBA)),
        ];
        for (cells, paint) in overlays {
            let Some(((r, g, b), a)) = paint else {
                continue;
            };
            for &(source_li, source_col, w) in cells.iter() {
                let (li, col) = self
                    .flow_cells
                    .get(&(view.rect, source_li, source_col))
                    .copied()
                    .unwrap_or((source_li, source_col));
                let vis = if li == crate::scroll::PEEK_ROW {
                    -1
                } else {
                    li as i32
                };
                let y0 = y_at(vis);
                if let Some(spans) = self.cell_geometry.get(&(view.rect, li, col)) {
                    for &(x0, width, _) in spans {
                        push_rect(
                            out,
                            clip,
                            x0,
                            y0,
                            width,
                            self.cell_h.ceil() as i32,
                            c4((r, g, b), a as u8),
                        );
                    }
                    continue;
                }
                // Trimmed presentation whitespace has no painted box.
                if self.flow_rows.contains_key(&(view.rect, li)) {
                    continue;
                }
                let x0 = px + (col as f32 * self.cell_w).round() as i32;
                let x1 = px + ((col + w) as f32 * self.cell_w).round() as i32;
                let y1 = y_at(vis + 1);
                push_rect(out, clip, x0, y0, x1 - x0, y1 - y0, c4((r, g, b), a as u8));
            }
        }

        // IME: the candidate window follows the focused cursor, and the
        // composition text covers it, blink or not
        let mut composing = false;
        if view.focused && cursor_vrow >= 0 && (cursor_vrow as usize) < rows {
            let (x0, wpx) = cursor_rect.unwrap_or((
                px + (ccol as f32 * self.cell_w).round() as i32,
                self.cell_w.round() as i32,
            ));
            let y0 = y_at(cursor_vrow);
            let hpx = self.cell_h.round() as i32;
            self.ime_spot = Some((x0, y0, wpx, hpx));
            if let Some(text) = self.preedit.clone().filter(|t| !t.is_empty()) {
                let segs = [Seg::plain(text, self.fg)];
                let w = self.measure(&segs, true).ceil() as i32;
                // Near the edge it moves back, so what was typed last shows.
                let x0 = x0.min(px + pw - w);
                push_rect(out, clip, x0, y0, w, hpx, self.content_bg(self.bg));
                self.draw_run(&segs, true, out, clip, x0 as f32, y0, 1.0);
                let uh = ((self.cell_h * 0.08).round() as i32).max(1);
                push_rect(out, clip, x0, y0 + hpx - uh, w, uh, c4(self.fg, 230));
                composing = true;
            }
        }

        if self.cursor_trail
            && view.focused
            && !composing
            && cursor.shape != alacritty_terminal::vte::ansi::CursorShape::Hidden
            && cursor_vrow >= 0
            && (cursor_vrow as usize) < rows
        {
            let (x0, w) = cursor_rect.unwrap_or((
                px + (ccol as f32 * self.cell_w).round() as i32,
                self.cell_w.round() as i32,
            ));
            let to = (x0, y_at(cursor_vrow), w, self.cell_h.round() as i32);
            self.draw_trail(out, clip, to);
        }

        // cursor: only the focused pane shows it (the block is translucent,
        // so the glyph stays legible); grid rows are column-exact, Arabic
        // rows map through the shaped layout
        if view.focused
            && !composing
            && view.cursor_on
            && cursor.shape != alacritty_terminal::vte::ansi::CursorShape::Hidden
            && cursor_vrow >= 0
            && (cursor_vrow as usize) < rows
        {
            let (x0, wpx) = cursor_rect.unwrap_or((
                px + (ccol as f32 * self.cell_w).round() as i32,
                self.cell_w.round() as i32,
            ));
            let y0 = y_at(cursor_vrow);
            let hpx = self.cell_h.round() as i32;
            use crate::config::CursorStyle::*;
            match view.cursor {
                Block => push_rect(out, clip, x0, y0, wpx, hpx, c4(self.cursor_color(), 170)),
                // thin shapes don't cover the glyph, so they draw opaque.
                // `cursor_thickness` scales the historical width (100 = as-is).
                Bar => {
                    let factor = self.cursor_thickness as f32 / 100.0;
                    let bw = ((self.cell_w * 0.15 * factor).round() as i32).max(2);
                    push_rect(out, clip, x0, y0, bw, hpx, c4(self.cursor_color(), 230));
                }
                Underline => {
                    let factor = self.cursor_thickness as f32 / 100.0;
                    let bh = ((self.cell_h * 0.1 * factor).round() as i32).max(2);
                    push_rect(
                        out,
                        clip,
                        x0,
                        y0 + hpx - bh,
                        wpx,
                        bh,
                        c4(self.cursor_color(), 230),
                    );
                }
            }
        }

        // An unfocused pane can show a hollow outline cursor so the reader
        // keeps their place in a split. "none" (the default) draws nothing.
        // It does not blink and never covers the glyph.
        if !view.focused
            && self.unfocused_cursor_hollow
            && cursor.shape != alacritty_terminal::vte::ansi::CursorShape::Hidden
            && cursor_vrow >= 0
            && (cursor_vrow as usize) < rows
        {
            let (x0, wpx) = cursor_rect.unwrap_or((
                px + (ccol as f32 * self.cell_w).round() as i32,
                self.cell_w.round() as i32,
            ));
            let y0 = y_at(cursor_vrow);
            let hpx = self.cell_h.round() as i32;
            let c = c4(self.cursor_color(), 230);
            push_rect(out, clip, x0, y0, wpx, 1, c);
            push_rect(out, clip, x0, y0 + hpx - 1, wpx, 1, c);
            push_rect(out, clip, x0, y0, 1, hpx, c);
            push_rect(out, clip, x0 + wpx - 1, y0, 1, hpx, c);
        }

        // command-block lights in the pane's left gutter (EasyTer's bars),
        // beside the first letter and not over it. The marks are the shell's;
        // a full-screen program has other rows.
        let light = light_rect((px, py, pw, ph), self.light_room);
        let marks = if alt { &[] } else { view.marks };
        for &(abs, exit) in marks {
            let vrow = abs as i64 - history as i64 + off as i64;
            let min_row = if shift > 0 { -1 } else { 0 };
            if vrow < min_row || vrow >= rows as i64 {
                continue;
            }
            let color = exit_light(exit);
            let y0 = y_at(vrow as i32);
            push_rect(
                out,
                light,
                light.0,
                y0,
                light.2,
                self.cell_h.round() as i32,
                c4(color, 255),
            );
        }

        // Beside another pane, the ones without the keyboard are faded toward
        // their ground, so the one with it is plain to see and no box is
        // needed round it.
        if view.bordered && !view.focused {
            push_rect(out, clip, px, py, pw, ph, c4(self.bg, self.fade()));
        }

        self.draw_bidi_badge(out, clip, view.bidi_mode);

        if let Some(tip) = view.link_tip {
            self.draw_link_status(out, clip, tip);
        }
    }

    /// The alpha that fades a pane without the keyboard. High Contrast has a
    /// stronger one at the default, and scales with it.
    fn fade(&self) -> u8 {
        let alpha = match self.high_contrast {
            true => self.inactive_dim * 9 / 8,
            false => self.inactive_dim,
        };
        alpha.min(255) as u8
    }

    /// The lines between the panes of a split tab, and under High Contrast,
    /// where fading is not enough, a frame just inside `focused`: the pane with
    /// the keyboard and its room.
    pub fn draw_dividers(&self, out: &mut Vec<Vertex>, lines: &[Rect], focused: Option<Rect>) {
        let color = c4(self.skin.line, 255);
        for &line @ (x, y, w, h) in lines {
            push_rect(out, line, x, y, w, h, color);
        }
        if let Some((x, y, w, h)) = focused.filter(|_| self.high_contrast) {
            let (c, t) = (c4(self.skin.accent, 255), self.px(2.0).max(1));
            let frame = (x, y, w, h);
            for side in [
                (x, y, w, t),
                (x, y + h - t, w, t),
                (x, y, t, h),
                (x + w - t, y, t, h),
            ] {
                push_rect(out, frame, side.0, side.1, side.2, side.3, c);
            }
        }
    }

    /// A small chip in the pane's top corner when this pane is not on the
    /// default BiDi mode. `Full` draws nothing.
    fn draw_bidi_badge(
        &mut self,
        out: &mut Vec<Vertex>,
        rect: Rect,
        mode: crate::bidi_ctl::BidiReorder,
    ) {
        let Some(label) = mode.badge() else {
            return;
        };
        let (px, py, pw, ph) = rect;
        if pw < 64 || ph < 16 {
            return;
        }
        let segs = [Seg::plain(label.to_string(), self.skin.text)];
        let text_w = self.measure(&segs, true).ceil() as i32;
        let pad = 6;
        let bw = text_w + pad * 2;
        let bh = (self.cell_h.round() as i32).max(1);
        let bx = px + pw - bw - 8;
        let by = py + 4;
        if bx <= px {
            return;
        }
        push_rect(out, rect, bx, by, bw, bh, c4(self.skin.card, 230));
        self.draw_run(&segs, true, out, rect, (bx + pad) as f32, by, 1.0);
    }

    /// The pane's scrollbar: a faint track and a thumb, both solid quads on
    /// the same pipeline as the cells. `clip` is the gutter outside the grid,
    /// so the bar cannot land on a cell. Geometry comes from `scrollbar`.
    pub fn draw_scrollbar(
        &self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        track: Rect,
        thumb: Rect,
        hot: bool,
    ) {
        let (tx, ty, tw, th) = track;
        let (ux, uy, uw, uh) = thumb;
        // High Contrast: an opaque thumb in the system colour, no tint
        let (color, solid) = self.scrollbar_paint();
        if solid {
            push_rect(out, clip, ux, uy, uw, uh, c4(color, 255));
            return;
        }
        push_rect(out, clip, tx, ty, tw, th, c4(color, 40));
        let alpha = if hot { 200 } else { 130 };
        push_rect(out, clip, ux, uy, uw, uh, c4(color, alpha));
    }

    /// The command whose output fills a scrolled-back pane, on the pane's
    /// first row ([`sticky_rect`]). The stripe is the gutter light of the
    /// command: how it ended, or grey.
    pub fn draw_sticky(&mut self, out: &mut Vec<Vertex>, pane: Rect, sticky: &crate::term::Sticky) {
        let rect = sticky_rect(pane, self.cell_h);
        let (x, y, w, h) = rect;
        let band = self.skin.frame;
        push_rect(out, rect, x, y, w, h, c4(band, 255));
        let edge = self.skin.text;
        push_rect(out, rect, x, y + h - 1, w, 1, c4(edge, 70));
        push_rect(out, rect, x, y, 3, h, c4(exit_light(sticky.exit), 255));
        let ink = self.skin.text;
        let text = self.fit_title(&sticky.cmd, ink, (w - 16) as f32);
        if !text.is_empty() {
            let key = self.ensure_shaped_dir(&[Seg::plain(text, ink)], true, true);
            self.draw_key(key, out, rect, (x + 8) as f32, y, 1.0);
        }
    }

    /// The link under the pointer, pinned to the bottom of the pane so a
    /// moving cursor does not rebuild the quad set on every pixel. The
    /// text is the target (URI or resolved path), which is what makes a
    /// link whose label differs from its destination visible.
    fn draw_link_status(
        &mut self,
        out: &mut Vec<Vertex>,
        rect: Rect,
        parts: &crate::link::StatusParts,
    ) {
        let (px, py, pw, ph) = rect;
        if pw < 8 || ph < 8 || (parts.host.is_empty() && parts.rest.is_empty()) {
            return;
        }
        let th = self.cell_h.round() as i32 + 4;
        let y = py + ph - th;
        push_rect(out, rect, px, y, pw, th, c4(self.skin.sheet, 255));
        let link_c = self.link_ink();
        push_rect(out, rect, px, y, pw, 1, c4(link_c, 255));
        // Columns, not pixels: the host is kept whole unless it alone is
        // wider than the pane, and the path is cut from the right. The
        // line is then shaped LTR with the path isolated.
        let inner = (pw as f32 - 16.0).max(8.0);
        let cols = ((inner / self.cell_w).floor() as usize).max(1);
        let text = status_line_text(parts, cols);
        if text.is_empty() {
            return;
        }
        let seg = [Seg::plain(text, link_c)];
        let key = self.ensure_shaped_dir(&seg, false, true);
        self.draw_key(key, out, rect, (px + 8) as f32, y + 2, 1.0);
    }

    /// Cockpit panel geometry (shared with the app's click hit-test).
    pub fn cockpit_rect(&self, fw: usize, fh: usize, n: usize) -> Rect {
        let w = self.em(600.0).min(fw as i32 - self.px(40.0));
        let row_h = self.cockpit_row_h();
        let shown = self.cockpit_shown(fh, n) as i32;
        let h = self.cockpit_head_h() + row_h * shown + self.px(pt::PANEL_PAD);
        let x = (fw as i32 - w) / 2;
        let y = (self.tab_bar_h() as i32 + (fh as i32 - h) / 4).max(self.tab_bar_h() as i32 + 8);
        (x, y, w, h)
    }

    /// The cockpit's title, down to its first row.
    fn cockpit_head_h(&self) -> i32 {
        self.dialog_title_h() + self.px(26.0)
    }

    pub fn cockpit_row_h(&self) -> i32 {
        self.ui_cell_h() as i32 + self.px(18.0)
    }

    /// How many of the cockpit's `n` rows the window has room for.
    fn cockpit_shown(&self, fh: usize, n: usize) -> usize {
        let around = self.cockpit_head_h() + self.px(pt::PANEL_PAD) + 16;
        let room = fh as i32 - self.tab_bar_h() as i32 - around;
        n.clamp(1, (room / self.cockpit_row_h()).max(1) as usize)
    }

    /// The first row in view: the chosen one is always among them.
    fn cockpit_first(&self, fh: usize, n: usize, sel: usize) -> usize {
        let shown = self.cockpit_shown(fh, n);
        (sel + 1).saturating_sub(shown).min(n.saturating_sub(shown))
    }

    /// Which cockpit row a pixel position lands on.
    pub fn cockpit_row_at(
        &self,
        fw: usize,
        fh: usize,
        (n, sel): (usize, usize),
        (px, py): (f64, f64),
    ) -> Option<usize> {
        let (x, y, w, _h) = self.cockpit_rect(fw, fh, n);
        let row_h = self.cockpit_row_h();
        let rows_top = y + self.cockpit_head_h();
        if px < x as f64 || px >= (x + w) as f64 || py < rows_top as f64 {
            return None;
        }
        let row = ((py - rows_top as f64) / row_h as f64) as usize;
        let first = self.cockpit_first(fh, n, sel);
        (row < self.cockpit_shown(fh, n) && first + row < n).then_some(first + row)
    }

    /// The agent cockpit: every tab's state on one card, in columns from the
    /// edge where reading starts: its icon, its name, what it is doing, and a
    /// dot. Amber = waiting for you, accent = working. Enter/click jumps.
    pub fn draw_cockpit(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        entries: &[CockpitEntry],
        sel: usize,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let card @ (x, y, w, _) = self.cockpit_rect(fw, fh, entries.len());
        self.dialog(out, whole, card);
        let row_h = self.cockpit_row_h();
        let (edge, pad) = (self.px(pt::PANEL_PAD), self.px(12.0));
        let left = x + edge + pad;
        let inner = w - (edge + pad) * 2;
        let icon = (crate::icons::OVERVIEW, self.skin.accent);
        let title = crate::lang::tr("مقصورة الوكلاء", "Agent cockpit");
        let head_y = y + self.px(16.0);
        self.dialog_title(out, whole, (left, head_y, inner), icon, title);

        // every name in one column, as wide as the longest up to a limit
        let (icon_w, gap) = (self.em(pt::ICON), self.px(12.0));
        let dot = self.px(5.0).max(3) * 2;
        let lead = icon_w + gap;
        let bold = |text: &str, fg| {
            [Seg {
                text: text.into(),
                fg,
                style: ST_BOLD,
            }]
        };
        let limit = (inner - lead - dot - gap * 2) * 2 / 5;
        let names: Vec<String> = entries
            .iter()
            .map(|e| e.title.chars().take(60).collect())
            .collect();
        let mut column = 0;
        for name in &names {
            let seg = bold(name, self.skin.text);
            column = column.max(self.measure(&seg, true).ceil() as i32);
        }
        let column = column.min(limit).max(1);

        let rows_top = y + self.cockpit_head_h();
        let shown = self.cockpit_shown(fh, entries.len());
        let first = self.cockpit_first(fh, entries.len(), sel);
        let rows = entries.iter().zip(&names).enumerate();
        for (i, (e, name)) in rows.skip(first).take(shown) {
            let top = rows_top + (i - first) as i32 * row_h;
            let row = (x + edge, top, w - edge * 2, row_h);
            let picked = i == sel;
            let (ink, soft) = self.list_row(out, whole, row, picked);
            let at = crate::lang::lead_x(left, inner, 0, icon_w);
            let spot = (at, row.1, icon_w, row_h);
            let tint = if e.active { self.skin.accent } else { soft };
            let tint = if self.high_contrast { ink } else { tint };
            self.draw_icon(out, whole, spot, e.icon, pt::ICON, tint);
            // cut a little early: the tab on screen is written in bold
            let name = self.guard_label(name, column as f32);
            let style = if e.active { ST_BOLD } else { 0 };
            let line = (left, row.1, inner, row_h);
            self.draw_label(out, whole, line, lead, &name, ink, style);
            let mut inset = lead + column + gap + self.px(6.0);
            if let Some(p) = e.progress {
                let fg = match p.state {
                    _ if self.high_contrast => ink,
                    crate::term::ProgressState::Paused => self.skin.warn,
                    crate::term::ProgressState::Error => self.skin.danger,
                    _ => self.skin.accent,
                };
                let label = progress_label(p);
                let used = self.draw_label(out, whole, line, inset, &label, fg, ST_BOLD);
                inset += used + gap;
            }
            // A program's own message can be long; it ends before the dot.
            let status: String = e.status.chars().take(200).collect();
            let room = (inner - inset - dot - gap).max(0);
            let status = self.fit_title(&status, soft, room as f32);
            self.draw_label(out, whole, line, inset, &status, soft, 0);
            if e.attention || e.busy {
                let fill = if e.attention {
                    self.skin.warn
                } else {
                    self.skin.accent
                };
                let fill = if self.high_contrast { ink } else { fill };
                let dx = crate::lang::trail_x(left, inner, 0, dot);
                let spot = (dx, row.1 + (row_h - dot) / 2, dot, dot);
                self.rounded(out, whole, spot, dot / 2, true, c4(fill, 255));
            }
        }
        let list = (x, rows_top, w, shown as i32 * row_h);
        let hidden = entries.len().saturating_sub(shown) as i32;
        self.page_thumb(out, list, first as i32 * row_h, hidden * row_h);
    }

    /// The window's scale, 1.0 at 100%.
    pub fn scale(&self) -> f32 {
        self.dpi_scale
    }

    /// When the list is one sentence (a question or a remark), break it into
    /// lines of the panel's `width`: a question is read whole or not answered.
    pub fn wrap_side_sentence(&mut self, width: i32, rows: &[crate::side::Row]) {
        use crate::side::Kind;
        let text = match rows {
            [row] if matches!(row.kind, Kind::Note | Kind::Trust) => crate::chrome_text(&row.name),
            _ => String::new(),
        };
        let key = (text, width);
        if key == self.side_sentence.0 {
            return;
        }
        let chrome = self.ui_text;
        self.use_ui_metrics(true);
        // `pad` of `draw_side`, on both sides
        let room = width as f32 - (20.0 * self.dpi_scale).ceil();
        let lines = self.wrap_error_detail(&key.0, room.max(1.0));
        let lines = lines.into_iter().map(String::from).collect();
        self.use_ui_metrics(chrome);
        self.side_sentence = (key, lines);
    }

    /// The side panel's geometry in a window `w` by `h`, `width` pixels wide.
    pub fn side_geo(
        &self,
        width: i32,
        (win_w, h): (i32, i32),
        section: crate::side::Section,
        elevated: bool,
    ) -> crate::side::Geo {
        let bar = self.tab_bar_h().round() as i32;
        let x = if crate::lang::rtl() { win_w - width } else { 0 };
        let mut geo = crate::side::Geo::new(
            (x, bar, width, (h - bar).max(0)),
            self.ui_cell_h().round() as i32,
            section,
            crate::side::Section::all(elevated),
        );
        // a sentence alone in the list takes the lines it needs
        if section != crate::side::Section::Tabs {
            let more = self.side_sentence.1.len().saturating_sub(1) as i32;
            geo.row_h += more * self.ui_cell_h().round() as i32;
        }
        geo
    }

    /// Is a row of the panel's list too long to be read whole? A guess by
    /// columns, good enough to decide whether its path is worth a tooltip.
    pub fn side_row_cut(&self, geo: &crate::side::Geo, row: &crate::side::Row) -> bool {
        let columns = 5 + row.depth.min(12) as usize * 2 + cells_of(&row.name);
        row.kind != crate::side::Kind::Note && columns as f32 * self.ui_cell_w() > geo.list.2 as f32
    }

    /// The optional side panel: its sections, what the list is about, the list.
    pub fn draw_side(
        &mut self,
        out: &mut Vec<Vertex>,
        geo: &crate::side::Geo,
        section: crate::side::Section,
        side: &crate::side::Side,
        tabs: &[CockpitEntry],
    ) {
        use crate::side::{Hit, Kind, Section};
        let ground = self.skin.frame;
        let ink = self.skin.text;
        let muted = self.skin.dim;
        let picked_fill = c4(self.skin.sel, 255);
        // the system's hover colour is its card's, and the ink on it is not
        let hover_fill = if self.high_contrast {
            picked_fill
        } else {
            c4(self.skin.hover, 255)
        };
        let on_fill = self.skin.sel_text;
        let line = self.cell_h.ceil() as i32;
        let icon_w = (self.cell_h * 1.2).round() as i32;
        let r = self.card_r() / 2;
        let pad = (10.0 * self.dpi_scale).round() as i32;
        let lead = crate::lang::lead_x;
        let trail = crate::lang::trail_x;

        let (px, py, pw, ph) = geo.panel;
        push_rect(out, geo.panel, px, py, pw, ph, c4(ground, 255));

        for (i, &s) in geo.shown.iter().enumerate() {
            let (x, y, w, h) = geo.sections[i];
            let pill = (x + 4, y + 5, w - 8, h - 8);
            let fill = if s == section {
                Some(picked_fill)
            } else {
                (side.hover == Some(Hit::Section(s))).then_some(hover_fill)
            };
            if let Some(fill) = fill {
                self.rounded(out, geo.panel, pill, r, true, fill);
            }
            let fg = if fill.is_some() { on_fill } else { muted };
            self.draw_icon(out, geo.panel, pill, s.icon(), pt::ICON, fg);
        }

        let (hx, hy, hw, hh) = geo.head;
        let ty = hy + (hh - line) / 2;
        let label = [Seg {
            text: section.label().into(),
            fg: ink,
            style: ST_BOLD,
        }];
        let label_w = self.measure(&label, true).ceil() as i32;
        let x = lead(hx, hw, pad, label_w);
        self.draw_run(&label, true, out, geo.head, x as f32, ty, 1.0);
        let about = match section {
            Section::Tabs => tabs.len().to_string(),
            _ => crate::chrome_text(&side.title),
        };
        let about = self.fit_title(&about, muted, (hw - pad * 3 - label_w) as f32);
        let about = [Seg::plain(about, muted)];
        let about_w = self.measure(&about, true).ceil() as i32;
        let x = trail(hx, hw, pad, about_w);
        self.draw_run(&about, true, out, geo.head, x as f32, ty, 1.0);

        let count = match section {
            Section::Tabs => tabs.len(),
            _ => side.rows.len(),
        };
        let first = (side.scroll / geo.row_h.max(1)).max(0) as usize;
        let fits = (geo.list.3 / geo.row_h.max(1)) as usize + 2;
        let clip = geo.list;
        for i in first..count.min(first + fits) {
            let (x, y, w, h) = geo.row(i, side.scroll);
            let closing = side.hover == Some(Hit::Close(i));
            let hovered = closing || side.hover == Some(Hit::Row(i));
            let active = section == Section::Tabs && tabs[i].active;
            let note = section != Section::Tabs && side.rows[i].kind == Kind::Note;
            let lit = active || (hovered && !note);
            if lit {
                let fill = if active { picked_fill } else { hover_fill };
                self.rounded(out, clip, (x + 4, y + 1, w - 8, h - 2), r, true, fill);
            }
            if side.sel == Some(i) {
                // where the keyboard is: a frame, so it is told from the
                // filled row of the tab on screen
                let line = c4(self.skin.accent, 255);
                let t = (1.5 * self.dpi_scale).round().max(1.0) as i32;
                let (fx, fy, fw, fh) = (x + 4, y + 1, w - 8, h - 2);
                push_rect(out, clip, fx, fy, fw, t, line);
                push_rect(out, clip, fx, fy + fh - t, fw, t, line);
                push_rect(out, clip, fx, fy, t, fh, line);
                push_rect(out, clip, fx + fw - t, fy, t, fh, line);
            }
            // High Contrast fills a row with the selection colour, and only
            // the text colour that goes with it may be on that
            let (fg, soft) = match lit {
                true => (on_fill, if self.high_contrast { on_fill } else { muted }),
                false => (ink, muted),
            };
            if section == Section::Tabs {
                let tab = &tabs[i];
                let top = y + (h - line * 2) / 2;
                let icon = self.em(pt::ICON);
                let at = lead(x, w, pad, icon);
                let tint = if active && !self.high_contrast {
                    self.skin.accent
                } else {
                    soft
                };
                self.draw_icon(out, clip, (at, y, icon, h), tab.icon, pt::ICON, tint);
                // the state where the close button comes under the pointer
                let d = self.px(4.0).max(3) * 2;
                let state = tab.attention || tab.busy;
                if state && !hovered {
                    let fill = match (self.high_contrast, tab.attention) {
                        (true, _) => fg,
                        (_, true) => self.skin.warn,
                        _ => self.skin.accent,
                    };
                    let spot = (trail(x, w, pad, d), y + (h - d) / 2, d, d);
                    self.rounded(out, clip, spot, d / 2, true, c4(fill, 255));
                }
                let inset = pad + icon + pad;
                let end = match (hovered, state) {
                    (true, _) => geo.close(i, 0).2 + 6,
                    (_, true) => pad * 2 + d,
                    _ => pad,
                };
                let room = (w - inset - end) as f32;
                for (n, (text, fg)) in [(&tab.title, fg), (&tab.status, soft)]
                    .into_iter()
                    .enumerate()
                {
                    let text: String = text.chars().take(200).collect();
                    let seg = [Seg::plain(self.fit_title(&text, fg, room), fg)];
                    let tw = self.measure(&seg, true).ceil() as i32;
                    let tx = lead(x, w, inset, tw) as f32;
                    self.draw_run(&seg, true, out, clip, tx, top + n as i32 * line, 1.0);
                }
                if hovered {
                    let (cx, cy, cw, ch) = geo.close(i, side.scroll);
                    if closing {
                        let fill = c4(self.skin.raise, 255);
                        self.rounded(out, clip, (cx, cy, cw, ch), r, true, fill);
                    }
                    self.draw_icon(out, clip, (cx, cy, cw, ch), crate::icons::CLOSE, 13.0, fg);
                }
                continue;
            }
            let row = &side.rows[i];
            if self.side_sentence.1.len() > 1 {
                let color = match row.kind {
                    Kind::Trust => self.skin.accent,
                    _ => muted,
                };
                let lines = self.side_sentence.1.clone();
                let top = y + (h - line * lines.len() as i32) / 2;
                for (n, text) in lines.into_iter().enumerate() {
                    let seg = [Seg::plain(text, color)];
                    let tw = self.measure(&seg, true).ceil() as i32;
                    let tx = lead(x, w, pad, tw) as f32;
                    let ty = top + n as i32 * line;
                    self.draw_run(&seg, true, out, clip, tx, ty, 1.0);
                }
                continue;
            }
            let ty = y + (h - line) / 2;
            let mut inset = pad + row.depth.min(12) * icon_w * 2 / 3;
            let mut end = pad;
            let icon = match row.kind {
                Kind::Folder { open: true } => Some(crate::icons::FOLDER_OPEN),
                Kind::Folder { open: false } => Some(crate::icons::FOLDER),
                Kind::File => Some(crate::icons::FILE),
                Kind::Change(_) | Kind::Note | Kind::Trust => None,
            };
            if let Some(icon) = icon {
                let side = self.em(pt::ICON);
                let square = (lead(x, w, inset, side), y, side, h);
                self.draw_icon(out, clip, square, icon, pt::ICON, soft);
                inset += side + self.px(pt::ICON_GAP);
            }
            if let Kind::Change(letter) = row.kind {
                let color = match letter {
                    'A' | 'U' => self.skin.accent,
                    'D' | '!' => self.skin.danger,
                    _ => self.skin.warn,
                };
                let color = if self.high_contrast { fg } else { color };
                let seg = [Seg {
                    text: letter.to_string(),
                    fg: color,
                    style: ST_BOLD,
                }];
                let lw = self.measure(&seg, true).ceil() as i32;
                let lx = trail(x, w, pad, lw) as f32;
                self.draw_run(&seg, true, out, clip, lx, ty, 1.0);
                end += lw + pad / 2;
            }
            let room = (w - inset - end) as f32;
            let mut segs = Vec::new();
            match (row.kind, row.name.rsplit_once('/')) {
                // the file's own name is what is looked for: it comes first,
                // and its folder gives way when the panel is narrow
                (Kind::Change(_), Some((folder, name))) if !name.is_empty() => {
                    let name = self.fit_title(&crate::chrome_text(name), fg, room);
                    segs.push(Seg::plain(format!("{name}  "), fg));
                    let left = room - self.measure(&segs, true);
                    if left > self.cell_w * 3.0 {
                        let folder = self.fit_title(&crate::chrome_text(folder), soft, left);
                        segs.push(Seg::plain(folder, soft));
                        // first means rightmost where rows start on the right
                        if crate::lang::rtl() {
                            segs[0].text = format!("  {}", segs[0].text.trim_end());
                            segs.swap(0, 1);
                        }
                    }
                }
                _ => {
                    // a row that does something when pressed looks like a link
                    let color = match row.kind {
                        Kind::Note => muted,
                        Kind::Trust => self.skin.accent,
                        _ => fg,
                    };
                    let name = self.fit_title(&crate::chrome_text(&row.name), color, room);
                    segs.push(Seg::plain(name, color));
                }
            }
            let tw = self.measure(&segs, true).ceil() as i32;
            let tx = lead(x, w, inset, tw) as f32;
            self.draw_run(&segs, true, out, clip, tx, ty, 1.0);
        }

        let hidden = geo.max_scroll(count);
        if hidden > 0 {
            let (x, y, w, h) = clip;
            let bar = (3.0 * self.dpi_scale).round() as i32;
            let long = (i64::from(h) * i64::from(h) / i64::from(h + hidden)) as i32;
            let long = long.max(bar * 6).min(h);
            let at = i64::from(h - long) * i64::from(side.scroll.min(hidden)) / i64::from(hidden);
            let thumb = (trail(x, w, 2, bar), y + at as i32, bar, long);
            self.rounded(
                out,
                clip,
                thumb,
                bar / 2,
                true,
                c4(self.toggle_off_track(), 255),
            );
        }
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

    /// Geometry of the shortcuts editor: one column of clickable rows, which
    /// scrolls when the window is too short for all of them. Draw and hit-test
    /// agree.
    pub fn shortcuts_layout(&self, fw: usize, fh: usize, n: usize) -> ShortcutsLayout {
        let (fw, fh) = (fw as i32, fh as i32);
        let bar = self.tab_bar_h() as i32;
        let gap = self.px(12.0);
        let line = self.ui_cell_h().ceil() as i32;
        let rowh = line + self.px(16.0);
        let most = (fh - bar - 2 * gap).max(1);
        let head_h = self.em(56.0).min(most / 4);
        let foot_h = (line + self.px(18.0)).min(most / 4);
        let all = rowh * n as i32;
        let w = self.em(620.0).min(fw - 2 * gap).max(1);
        let h = (head_h + all + foot_h).min(self.em(640.0)).min(most);
        let card = ((fw - w) / 2, bar + (fh - bar - h) / 2, w, h);
        let view = (card.0, card.1 + head_h, w, (h - head_h - foot_h).max(1));
        let scroll_max = (all - view.3).max(0);
        let scroll = self.shortcuts_scroll.clamp(0, scroll_max);
        let edge = self.px(10.0);
        let rows = (0..n as i32)
            .map(|i| {
                (
                    view.0 + edge,
                    view.1 + rowh * i - scroll,
                    w - 2 * edge,
                    rowh,
                )
            })
            .collect();
        ShortcutsLayout {
            card,
            rowh,
            view,
            rows,
            scroll_max,
            scroll,
        }
    }

    /// Scroll the shortcuts by `rows`, from where they are.
    pub fn scroll_shortcuts(&mut self, (fw, fh): (usize, usize), n: usize, rows: i32) {
        let lay = self.shortcuts_layout(fw, fh, n);
        let to = lay.scroll.saturating_add(rows.saturating_mul(lay.rowh));
        self.shortcuts_scroll = to.clamp(0, lay.scroll_max);
    }

    /// Scroll just far enough to see row `i`.
    pub fn reveal_shortcut(&mut self, (fw, fh): (usize, usize), n: usize, i: usize) {
        let lay = self.shortcuts_layout(fw, fh, n);
        let top = i as i32 * lay.rowh;
        let low = top + lay.rowh - lay.view.3;
        self.shortcuts_scroll = lay.scroll.max(low).min(top).clamp(0, lay.scroll_max);
    }

    /// The shortcuts editor: what a key does at the edge where reading
    /// starts, the key itself as keycaps at the other. The selected row is
    /// filled; a capturing row swaps its keycaps for "press the new chord".
    #[allow(clippy::too_many_arguments)]
    pub fn draw_shortcuts(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        rows: &[ShortcutRow],
        sel: usize,
        capturing: bool,
        flash: Option<&str>,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let lay = self.shortcuts_layout(fw, fh, rows.len());
        let skin = self.skin;
        let (x, y, w, h) = lay.card;
        self.dialog(out, whole, lay.card);

        let icon = self.em(18.0);
        let pad = self.px(pt::CARD_PAD);
        let clip = lay.view;
        let head_h = clip.1 - y;
        let head = (x + pad, y, w - pad * 2, head_h);
        let at = crate::lang::lead_x(head.0, head.2, 0, icon);
        let (mark, size) = (crate::icons::KEYBOARD, 18.0);
        self.draw_icon(out, whole, (at, y, icon, head_h), mark, size, skin.accent);
        let title = crate::lang::tr("الاختصارات", "Shortcuts");
        let inset = icon + self.px(10.0);
        self.draw_label(out, whole, head, inset, title, skin.text, ST_BOLD);

        let (inset, gap, cap_pad) = (self.px(12.0), self.px(5.0), self.px(8.0));
        let cap_h = (self.cell_h.ceil() as i32 + self.px(4.0)).min(lay.rowh - 2);
        for (i, row) in rows.iter().enumerate() {
            let strip @ (rx, ry, rw, rh) = lay.rows[i];
            if ry + rh <= clip.1 || ry >= clip.1 + clip.3 {
                continue;
            }
            let selected = i == sel;
            if selected {
                let r = self.px(pt::SMALL_R);
                let pill = (rx, ry + 1, rw, rh - 2);
                self.rounded(out, clip, pill, r, true, c4(skin.sel, 255));
            }
            let ink = if selected { skin.sel_text } else { skin.text };
            let used = if selected && capturing {
                let prompt = crate::lang::tr("اضغط الاختصار الجديد…", "Press the new shortcut…");
                let warn = if self.high_contrast { ink } else { skin.warn };
                let seg = [Seg {
                    text: prompt.into(),
                    fg: warn,
                    style: ST_BOLD,
                }];
                let fit = self.squeeze(&seg, rw / 2);
                let pw = (self.measure(&seg, true) * fit).ceil() as i32;
                let px = crate::lang::trail_x(rx, rw, inset, pw);
                let ty = ry + (rh - self.cell_h.ceil() as i32) / 2;
                self.draw_run(&seg, true, out, clip, px as f32, ty, fit);
                pw
            } else {
                // one keycap per key, in the order they are pressed, which
                // is left to right in every language
                let color = if row.custom { skin.accent } else { skin.text };
                let caps: Vec<([Seg; 1], i32)> = (row.chord.split('+'))
                    .map(|key| {
                        let seg = [Seg::plain(key, color)];
                        let w = self.measure(&seg, false).ceil() as i32 + cap_pad * 2;
                        (seg, w.max(cap_h))
                    })
                    .collect();
                let all = caps.iter().map(|c| c.1 + gap).sum::<i32>() - gap;
                let mut cx = crate::lang::trail_x(rx, rw, inset, all);
                let cy = ry + (rh - cap_h) / 2;
                let r = self.px(5.0);
                for (seg, cw) in &caps {
                    let edge = (cx, cy, *cw, cap_h);
                    self.rounded(out, clip, edge, r, true, c4(skin.line, 255));
                    let face = (cx + 1, cy + 1, cw - 2, cap_h - 2);
                    self.rounded(out, clip, face, r - 1, true, c4(skin.raise, 255));
                    let tw = self.measure(seg, false);
                    let tx = cx as f32 + (*cw as f32 - tw) / 2.0;
                    let ty = cy + (cap_h - self.cell_h.ceil() as i32) / 2;
                    self.draw_run(seg, false, out, clip, tx.round(), ty, 1.0);
                    cx += cw + gap;
                }
                all
            };
            let room = (rw - inset * 2 - used - self.px(16.0)).max(0);
            let label = self.fit_title(&row.label, ink, room as f32);
            self.draw_label(out, clip, strip, inset, &label, ink, 0);
        }

        self.page_thumb(out, clip, lay.scroll, lay.scroll_max);

        // what a refused chord ran into, or the keys of this card
        let keys = crate::lang::tr(
            "Enter تغيير · Delete افتراضي · Esc إغلاق",
            "Enter change · Delete default · Esc close",
        );
        let (text, color) = match flash {
            Some(f) => (f.to_string(), skin.warn),
            None => (crate::lang::keys_line(keys), skin.dim),
        };
        let top = clip.1 + clip.3;
        push_rect(out, whole, x + 1, top, w - 2, 1, c4(skin.line, 255));
        let ty = top + (y + h - top - self.cell_h.ceil() as i32) / 2;
        self.card_line(out, whole, (x + pad, ty, w - pad * 2), &text, color);
    }

    /// Shared geometry for painting and pointer input, independent of terminal zoom.
    pub fn palette_layout(
        &self,
        fw: usize,
        fh: usize,
        count: usize,
        selected: usize,
    ) -> PaletteLayout {
        let (fw, fh) = (fw as i32, fh as i32);
        let dpi = self.dpi_scale;
        let margin = (16.0 * dpi).round() as i32;
        let margin = margin.min(fw / 8).min(fh / 8).max(0);
        let top = (self.tab_bar_h() as i32).min(fh / 5) + margin;
        let available = (fh - top - margin).max(0);
        // `compact` is the short-window squeeze. System text size is a
        // separate multiplier, so a 150% slider on a tall window stays at
        // compact 1.0 and the face simply gets larger.
        let preferred = 240.0 * dpi * self.system_text_scale;
        let compact = (available as f32 / preferred).min(1.0);
        let px = |n: f32| {
            (n * dpi * self.system_text_scale * compact)
                .round()
                .max(1.0) as i32
        };
        let pad = px(12.0);
        let (title_h, query_h, footer_h, row_h) = (px(36.0), px(38.0), px(28.0), px(38.0));
        let fixed = title_h + query_h + footer_h + pad * 4;
        let capacity = ((available - fixed).max(0) / row_h) as usize;
        let shown = count.min(12).min(capacity);
        let width = ((fw as f32 * 0.7).round() as i32)
            .clamp(
                (560.0 * dpi * self.system_text_scale) as i32,
                (900.0 * dpi * self.system_text_scale) as i32,
            )
            .min((fw - margin * 2).max(0));
        let height = (fixed + row_h * shown as i32).min(available);
        let x = (fw - width) / 2;
        let y = top + (available - height) / 5;
        let inner_w = (width - pad * 2).max(0);
        let first = selected
            .saturating_sub(shown.saturating_sub(1))
            .min(count.saturating_sub(shown));
        let rows = (0..shown)
            .map(|i| {
                (
                    first + i,
                    (
                        x + pad,
                        y + title_h + query_h + pad * 3 + i as i32 * row_h,
                        inner_w,
                        row_h,
                    ),
                )
            })
            .collect();
        PaletteLayout {
            card: (x, y, width, height),
            title: (x + pad, y + pad, inner_w, title_h),
            query: (x + pad, y + title_h + pad * 2, inner_w, query_h),
            rows,
            footer: (x + pad, y + height - footer_h - pad, inner_w, footer_h),
            text_scale: compact.max(0.01),
        }
    }

    /// How wide a menu of these rows is: its longest name and shortcut side by
    /// side, whole in every language, up to a limit that a name a user or a
    /// plugin wrote can reach. The first actions' names may go past it.
    pub(crate) fn menu_width(&mut self, rows: &[MenuNeed<'_>]) -> i32 {
        let (mut name, mut end, mut quick, mut quicks) = (0, 0, 0, 0);
        for row in rows {
            let label = self.ui_width(&[Seg::plain(row.label, (0, 0, 0))]);
            if row.quick {
                // drawn a little smaller than the rest
                quick = quick.max((label as f32 * QUICK_TEXT).ceil() as i32);
                quicks += 1;
                continue;
            }
            name = name.max(label);
            let hint = match row.hint {
                "" => 0,
                hint => self.ui_width(&[Seg::plain(hint, (0, 0, 0))]) + self.px(24.0),
            };
            let unit = (self.ui_cell_h() * 0.5).round() as i32;
            end = end.max(hint).max(match row.end {
                MenuEnd::Nothing => 0,
                MenuEnd::Arrow => self.px(pt::ICON) + unit,
                MenuEnd::Colors => unit * 6,
            });
        }
        let edges = (self.px(pt::MENU_PAD) + self.px(10.0)) * 2;
        let icon = self.em(pt::ICON) + self.px(11.0);
        let row = edges + icon + name + end + 2;
        let quick_row = |cell: i32| self.px(pt::MENU_PAD) * 2 + quicks * cell;
        // Bayan's own words, narrowed by a fifth at most: Tamil's need more
        // than the limit
        let least = quick_row((quick * 4 + 4) / 5 + self.px(4.0) + 1);
        (row.max(quick_row(quick + self.px(12.0))))
            .clamp(self.em(220.0), self.em(520.0))
            .max(least)
    }

    /// How tall a menu's rows are here, and the room the window has for them.
    pub(crate) fn menu_fit<'a>(
        &self,
        fh: usize,
        shapes: &'a [crate::menu::Shape],
    ) -> crate::menu::Fit<'a> {
        let line = self.ui_cell_h();
        crate::menu::Fit {
            shapes,
            quick: (shapes.iter())
                .take_while(|s| **s == crate::menu::Shape::Quick)
                .count(),
            quick_h: self
                .px(pt::MENU_QUICK)
                .max((line * 1.6 + self.px(pt::ICON) as f32) as i32),
            row_h: self
                .px(pt::MENU_ROW)
                .max((line + 14.0 * self.dpi_scale) as i32),
            rule_h: self.px(pt::MENU_RULE),
            room: (fh as i32 - self.px(pt::MENU_PAD) * 2 - 8).max(0),
        }
    }

    /// The right-click menu: a narrow card at the pointer. Only `card` and
    /// `rows` mean anything; the title, query and footer are empty, so the
    /// palette's hit-testing works on it unchanged. Every row is shown (the
    /// list is short) unless the window is too short, and then the rows
    /// that fit, from `first` on.
    pub(crate) fn menu_layout(
        &self,
        fw: usize,
        fh: usize,
        shapes: &[crate::menu::Shape],
        first: usize,
        anchor: (f64, f64),
        width: i32,
    ) -> PaletteLayout {
        let pad = self.px(pt::MENU_PAD);
        let width = width.min((fw as i32 - 8).max(0));
        let fit = self.menu_fit(fh, shapes);
        let (quick, quick_h) = (fit.quick, fit.quick_h);
        let first = fit.first(first);
        let (shown, used) = fit.shown(first);
        let (x, y) = menu_origin(anchor, (width, pad * 2 + used), (fw as i32, fh as i32));
        // clear of the window's edges, which a card would seem to be cut by
        let off = |at: i32, size: i32, all: usize| at.min(all as i32 - size - 4).max(4);
        let (x, y) = (off(x, width, fw), off(y, pad * 2 + used, fh));
        let inner = width - pad * 2;
        let mut top = y + pad;
        let rows = (first..first + shown)
            .map(|i| {
                if i < quick {
                    let each = inner / quick as i32;
                    let at = crate::lang::lead_x(x + pad, inner, i as i32 * each, each);
                    if i + 1 == quick {
                        top += quick_h;
                    }
                    return (i, (at, y + pad, each, quick_h));
                }
                let rect = (x + pad, top, inner, fit.height(i));
                top += rect.3;
                (i, rect)
            })
            .collect();
        PaletteLayout {
            card: (x, y, width, pad * 2 + used),
            title: (x, y, 0, 0),
            query: (x, y, 0, 0),
            rows,
            footer: (x, y + pad * 2 + used, 0, 0),
            text_scale: 1.0,
        }
    }

    /// Pixel width a row's shortcut takes, gap included (0 for none).
    fn hint_width(&mut self, hint: &str) -> i32 {
        if hint.is_empty() {
            return 0;
        }
        let seg = [Seg::plain(hint, (0, 0, 0))];
        self.measure(&seg, true).ceil() as i32 + (16.0 * self.dpi_scale) as i32
    }

    /// Draw a row's shortcut ("Ctrl+Shift+E") at `x`, muted; returns the
    /// width it took including the gap before the label.
    fn draw_row_hint(
        &mut self,
        out: &mut Vec<Vertex>,
        hint: &str,
        rect: Rect,
        x: i32,
        picked: bool,
    ) -> i32 {
        if hint.is_empty() {
            return 0;
        }
        let w = self.hint_width(hint);
        let seg = [Seg::plain(
            hint,
            if picked {
                self.skin.sel_text
            } else {
                self.skin.dim
            },
        )];
        self.draw_run(
            &seg,
            true,
            out,
            rect,
            x as f32,
            rect.1 + (rect.3 - self.cell_h as i32) / 2,
            1.0,
        );
        w
    }

    /// The icon at a row's reading edge; returns the room it takes. A row
    /// without one keeps its label in line with the others.
    fn draw_row_icon(
        &mut self,
        out: &mut Vec<Vertex>,
        row: &MenuRow,
        icons: bool,
        rect: Rect,
        inset: i32,
        picked: bool,
    ) -> i32 {
        if !icons {
            return 0;
        }
        let size = (pt::ICON * self.dpi_scale * self.system_text_scale).round() as i32;
        if let Some(icon) = row.icon {
            let ink = if row.destructive {
                self.skin.danger
            } else if picked {
                self.skin.sel_text
            } else {
                self.skin.text
            };
            let x = crate::lang::lead_x(rect.0, rect.2, inset, size);
            self.draw_icon(out, rect, (x, rect.1, size, rect.3), icon, pt::ICON, ink);
        }
        size + self.px(11.0)
    }

    /// What closes a row at its far edge when it has no shortcut: an arrow for
    /// a menu inside, a theme's colours. Returns the room it takes.
    fn draw_row_end(
        &mut self,
        out: &mut Vec<Vertex>,
        row: &MenuRow,
        rect: Rect,
        inset: i32,
        picked: bool,
    ) -> i32 {
        let unit = (self.cell_h * 0.5).round() as i32;
        if row.submenu {
            let ink = if picked {
                self.skin.sel_text
            } else {
                self.skin.dim
            };
            let arrow = if crate::lang::rtl() {
                crate::icons::CHEVRON_LEFT
            } else {
                crate::icons::CHEVRON_RIGHT
            };
            let size = self.px(pt::ICON);
            let x = crate::lang::trail_x(rect.0, rect.2, inset, size);
            self.draw_icon(out, rect, (x, rect.1, size, rect.3), arrow, 15.0, ink);
            return size + unit;
        }
        let Some(colors) = row.swatch else {
            return 0;
        };
        let w = unit * colors.len() as i32;
        let x = crate::lang::trail_x(rect.0, rect.2, inset, w);
        let y = rect.1 + (rect.3 - unit) / 2;
        let edge = c4(self.skin.line, 255);
        push_rect(out, rect, x - 1, y - 1, w + 2, unit + 2, edge);
        for (i, &color) in colors.iter().enumerate() {
            push_rect(
                out,
                rect,
                x + i as i32 * unit,
                y,
                unit,
                unit,
                c4(color, 255),
            );
        }
        w + unit
    }

    /// When the cursor's flight wants its next frame, while there is one.
    pub fn trail_deadline(&self, now: Instant) -> Option<Instant> {
        let trail = self.trail.as_ref()?;
        // a pane that is no longer drawn must not keep the window awake
        (now < trail.at + Trail::LIFE * 2).then_some(trail.next)
    }

    /// A frame is built. A trail it did not draw is over: the cursor was hidden
    /// or scrolled away, and the next frame's time would never move on.
    pub fn trail_frame_done(&mut self) {
        self.trail
            .take_if(|trail| !std::mem::take(&mut trail.drawn));
    }

    /// The cursor is at `to` in the pane `clip`. A step of two cells or less,
    /// which is typing, starts no trail.
    fn draw_trail(&mut self, out: &mut Vec<Vertex>, clip: Rect, to: Rect) {
        let now = Instant::now();
        let last = self.trail_cursor.replace((clip, to));
        if let Some((_, from)) = last.filter(|&(pane, _)| pane == clip) {
            let far = |a: i32, b: i32, cell: f32| (a - b).abs() as f32 > cell * 2.5;
            if far(from.0, to.0, self.cell_w) || far(from.1, to.1, self.cell_h) {
                let (at, next) = (now, now);
                self.trail = Some(Trail {
                    from,
                    at,
                    next,
                    drawn: false,
                });
            }
        } else {
            self.trail = None;
        }
        let Some(trail) = &mut self.trail else {
            return;
        };
        let age = now - trail.at;
        if age >= Trail::LIFE {
            self.trail = None;
            return;
        }
        trail.next = now + Trail::FRAME;
        trail.drawn = true;
        let corners = Trail::corners(trail.from, to, age.as_secs_f32());
        let color = c4(self.cursor_color(), 120);
        let ys = corners.map(|c| c[1]);
        let top = ys.iter().copied().fold(f32::MAX, f32::min).round() as i32;
        let end = ys.iter().copied().fold(f32::MIN, f32::max).round() as i32;
        for y in top..end {
            if let Some((x0, x1)) = Trail::span(&corners, y as f32 + 0.5) {
                let (x0, x1) = (x0.round() as i32, x1.round() as i32);
                push_rect(out, clip, x0, y, x1 - x0, 1, color);
            }
        }
    }

    /// Corner radius of a card. What sits inside one takes less.
    fn card_r(&self) -> i32 {
        self.px(pt::CARD_R)
    }

    /// Corners of radius `r`, for closures that cannot borrow the renderer.
    fn disc(&mut self, r: i32) -> Disc {
        let d = 2 * r.max(0) as u32;
        let entry = (d > 0).then(|| self.atlas.drawn(DISC, d, d)).flatten();
        Disc { r, entry }
    }

    /// [`Disc::fill`] with a radius the rect has room for.
    fn rounded(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        rect: Rect,
        r: i32,
        bottom: bool,
        color: [f32; 4],
    ) {
        self.disc(r.min(rect.2 / 2).min(rect.3 / 2))
            .fill(out, clip, rect, bottom, color);
    }

    /// The ground of one row of a list, and the inks of its text: the main
    /// one and the softer one.
    fn list_row(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        row: Rect,
        picked: bool,
    ) -> (crate::skin::Rgb, crate::skin::Rgb) {
        if !picked {
            return (self.skin.text, self.skin.dim);
        }
        let r = self.px(pt::SMALL_R);
        self.rounded(out, clip, row, r, true, c4(self.skin.sel, 255));
        if self.high_contrast {
            (self.skin.sel_text, self.skin.sel_text)
        } else {
            (self.skin.sel_text, self.skin.dim)
        }
    }

    /// A floating card: a soft shadow, a one-pixel edge, and the fill.
    fn card(&mut self, out: &mut Vec<Vertex>, whole: Rect, rect: Rect, fill: [f32; 4]) {
        let (x, y, w, h) = rect;
        let r = self.card_r();
        // A shadow that fades out: rings of the same faint black, each wider
        // than the last and a little lower than the card.
        let alpha = if crate::theme::title_bar_dark_for(self.skin.card) {
            14
        } else {
            6
        };
        for i in (1..=6).rev() {
            let g = (i as f32 * 2.0 * self.dpi_scale).round() as i32;
            let rect = (x - g, y - g + self.px(4.0), w + 2 * g, h + 2 * g);
            self.rounded(out, whole, rect, r + g, true, c4((0, 0, 0), alpha));
        }
        let edge = c4(self.skin.line, 255);
        self.rounded(out, whole, (x - 1, y - 1, w + 2, h + 2), r + 1, true, edge);
        self.rounded(out, whole, rect, r, true, fill);
    }

    /// A card that asks or tells something, over a dimmed window.
    fn dialog(&mut self, out: &mut Vec<Vertex>, whole: Rect, rect: Rect) {
        push_rect(out, whole, 0, 0, whole.2, whole.3, c4((0, 0, 0), 130));
        self.card(out, whole, rect, c4(self.skin.card, 255));
    }

    /// The first line of a dialog: what kind of card it is as an icon, and
    /// its title, from the edge where reading starts. `(x, y, w)` is the room.
    fn dialog_title(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        (x, y, w): (i32, i32, i32),
        (icon, ink): (char, (u8, u8, u8)),
        title: &str,
    ) {
        let (size, line) = (self.em(18.0), self.dialog_title_h());
        let at = crate::lang::lead_x(x, w, 0, size);
        self.draw_icon(out, clip, (at, y, size, line), icon, 18.0, ink);
        let saved = self.apply_panel_fit(DIALOG_TITLE);
        let seg = [Seg {
            text: title.into(),
            fg: self.skin.text,
            style: ST_BOLD,
        }];
        let inset = size + self.px(10.0);
        let fit = self.squeeze(&seg, w - inset);
        let tw = (self.measure(&seg, true) * fit).ceil() as i32;
        let tx = crate::lang::lead_x(x, w, inset, tw);
        let ty = y + (line - self.cell_h.ceil() as i32) / 2;
        self.draw_run(&seg, true, out, clip, tx as f32, ty, fit);
        self.restore_panel(saved);
    }

    fn dialog_title_h(&self) -> i32 {
        (self.ui_cell_h() * DIALOG_TITLE).ceil() as i32
    }

    /// The room a dialog's title takes, its icon included.
    fn dialog_title_w(&mut self, title: &str) -> i32 {
        let saved = self.apply_panel_fit(DIALOG_TITLE);
        let seg = [Seg {
            text: title.into(),
            fg: self.skin.text,
            style: ST_BOLD,
        }];
        let w = self.measure(&seg, true).ceil() as i32;
        self.restore_panel(saved);
        w + self.em(18.0) + self.px(10.0)
    }

    /// One line of a card, whole: from the edge where reading starts, and
    /// narrowed when the card has no room for it.
    fn card_line(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        (x, y, w): (i32, i32, i32),
        text: &str,
        ink: (u8, u8, u8),
    ) {
        let seg = [Seg::plain(text, ink)];
        let fit = self.squeeze(&seg, w);
        let tw = (self.measure(&seg, true) * fit).ceil() as i32;
        let x = crate::lang::lead_x(x, w, 0, tw);
        self.draw_run(&seg, true, out, clip, x as f32, y, fit);
    }

    /// The box on a card that quotes a program or a path, in the terminal's
    /// own type and on its own ground. Commands and paths read left to right
    /// whatever the interface's language is; a line of Arabic does not.
    /// `whole` draws a line with no room for it small instead of cutting it:
    /// what a card asks about, down to its last letter.
    fn quote(
        &mut self,
        out: &mut Vec<Vertex>,
        rect: Rect,
        lines: &[(String, (u8, u8, u8))],
        whole: bool,
    ) {
        let (x, y, w, _) = rect;
        let r = self.px(pt::SMALL_R);
        self.rounded(out, rect, rect, r, true, c4(self.skin.line, 255));
        let inner = (x + 1, y + 1, w - 2, rect.3 - 2);
        self.rounded(out, inner, inner, r - 1, true, c4(self.skin.sheet, 255));
        let (pad, line) = (self.px(QUOTE_PAD), self.cell_h.ceil() as i32);
        let clip = (x + pad, y, (w - pad * 2).max(1), rect.3);
        for (i, (text, ink)) in lines.iter().enumerate() {
            let mut seg = [Seg {
                text: text.clone(),
                fg: *ink,
                style: ST_MONO,
            }];
            // A fingerprint cut short cannot be compared: one word is small,
            // but whole. Any other line that goes on says so.
            let chars: Vec<char> = text.chars().collect();
            let whole = whole || (chars.len() <= 80 && !text.contains(char::is_whitespace));
            let mut keep = chars.len();
            let mut tw = self.measure(&seg, true).ceil() as i32;
            while !whole && tw > clip.2 && keep > 0 {
                keep = (keep * clip.2 as usize / tw as usize).min(keep - 1);
                while keep > 0 && is_combining_mark(chars[keep]) {
                    keep -= 1;
                }
                seg[0].text = chars[..keep].iter().chain(&['…']).collect();
                tw = self.measure(&seg, true).ceil() as i32;
            }
            let fit = self.squeeze(&seg, clip.2);
            let tw = (tw as f32 * fit).ceil() as i32;
            let first = text.chars().find(|c| c.is_alphabetic());
            let at = if first.is_some_and(is_rtl) {
                clip.0 + clip.2 - tw
            } else {
                clip.0
            };
            let top = y + pad + i as i32 * line;
            self.draw_run(&seg, true, out, clip, at as f32, top, fit);
        }
    }

    fn quoted_w(&mut self, text: &str, ink: (u8, u8, u8)) -> i32 {
        let seg = [Seg {
            text: text.into(),
            fg: ink,
            style: ST_MONO,
        }];
        self.measure(&seg, true).ceil() as i32
    }

    fn quote_h(&self, lines: usize) -> i32 {
        self.px(QUOTE_PAD) * 2 + self.cell_h.ceil() as i32 * lines as i32
    }

    /// The right-click menu. No backdrop: the terminal stays readable around
    /// it, as under any native popup. Labels are right-aligned (the UI is
    /// Arabic); a typed filter shows as an accent line under the card.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_menu(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        rows: &[MenuRow],
        sel: usize,
        first: usize,
        anchor: (f64, f64),
        width: i32,
        query: &str,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let shapes: Vec<_> = rows.iter().map(MenuRow::shape).collect();
        let layout = self.menu_layout(fw, fh, &shapes, first, anchor, width);
        let saved = (self.metrics, self.cell_w, self.cell_h);
        self.metrics = Metrics::new(self.ui_font_px(), self.ui_cell_h());
        self.cell_w = self.ui_cell_w();
        self.cell_h = self.metrics.line_height;
        let (x, y, w, h) = layout.card;
        let accent = self.skin.accent;
        let inset = self.px(10.0);
        let r = self.px(pt::SMALL_R);
        let fill = c4(self.skin.card, 255);
        self.card(out, whole, (x, y, w, h), fill);
        // where in a list too long for the window these rows are
        let shown = layout.rows.len();
        if let Some(&(first, (_, top, _, rh))) = layout.rows.first() {
            if shown < rows.len() {
                let track = rh * shown as i32;
                let at = |i: usize| (track as i64 * i as i64 / rows.len() as i64) as i32;
                push_rect(
                    out,
                    whole,
                    crate::lang::trail_x(x, w, 2, 3),
                    top + at(first),
                    3,
                    at(shown).max(8),
                    c4(self.skin.dim, 255),
                );
            }
        }
        let icons = rows.iter().any(|r| r.icon.is_some());
        for &(idx, rect @ (rx, ry, rw, rh)) in &layout.rows {
            // Phase 4a: a divider is a hairline, never a selected row.
            if rows[idx].separator {
                let line = c4(self.skin.line, 255);
                let w = (rw - inset * 2).max(0);
                push_rect(out, layout.card, rx + inset, ry + rh / 2, w, 1, line);
                continue;
            }
            let picked = idx == sel;
            if picked {
                let fill = c4(self.skin.sel, 255);
                self.rounded(out, layout.card, rect, r, true, fill);
            }
            if rows[idx].quick {
                self.draw_quick(out, &rows[idx], rect, picked);
                continue;
            }
            // the shortcut sits at the far end, muted, in reading order;
            // the label keeps the rest of the row
            let gap = (16.0 * self.dpi_scale) as i32;
            let hint_x = if crate::lang::rtl() {
                rx + inset
            } else {
                rx + rw - inset - self.hint_width(&rows[idx].hint) + gap
            };
            let hint_w = self.draw_row_hint(out, &rows[idx].hint, rect, hint_x, picked)
                + self.draw_row_end(out, &rows[idx], rect, inset, picked);
            let icon_w = self.draw_row_icon(out, &rows[idx], icons, rect, inset, picked);
            let room = (rw - inset * 2 - hint_w - icon_w).max(0) as f32;
            let label = self.guard_label(&rows[idx].label, room);
            let normal = if rows[idx].destructive {
                self.skin.danger
            } else {
                self.skin.text
            };
            let seg = [Seg {
                text: label,
                fg: if picked { self.skin.sel_text } else { normal },
                style: 0,
            }];
            let tw = self.measure(&seg, true);
            self.draw_run(
                &seg,
                true,
                out,
                rect,
                crate::lang::lead_x(rx, rw, inset + icon_w, tw.ceil() as i32) as f32,
                ry + (rh - self.cell_h as i32) / 2,
                1.0,
            );
        }
        if !query.is_empty() {
            push_rect(out, whole, x, y + h, w, 2, c4(accent, 255));
        }
        self.restore_panel(saved);
    }

    /// One of the menu's first actions: its icon over its name.
    fn draw_quick(&mut self, out: &mut Vec<Vertex>, row: &MenuRow, rect: Rect, picked: bool) {
        let ink = if picked {
            self.skin.sel_text
        } else {
            self.skin.text
        };
        let line = self.cell_h.ceil() as i32;
        let icon_h = self.px(pt::ICON + 6.0);
        let top = rect.1 + (rect.3 - line - icon_h) / 2;
        if let Some(icon) = row.icon {
            let spot = (rect.0, top, rect.2, self.px(pt::ICON));
            self.draw_icon(out, rect, spot, icon, 17.0, ink);
        }
        let saved = self.apply_panel_fit(QUICK_TEXT);
        // four long names side by side are narrowed, never cut
        let seg = [Seg::plain(row.label.as_str(), ink)];
        let fit = self.squeeze(&seg, rect.2 - self.px(4.0));
        let w = self.measure(&seg, true) * fit;
        let x = rect.0 as f32 + (rect.2 as f32 - w) / 2.0;
        self.draw_run(&seg, true, out, rect, x, top + icon_h, fit);
        self.restore_panel(saved);
    }

    /// The command palette (Ctrl+Shift+P). Query line, filtered rows, hint.
    /// `rows` is already filtered by the caller — the renderer never decides
    /// what matches, so the list drawn and the list Enter runs cannot differ.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_palette(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        query: &str,
        rows: &[MenuRow],
        sel: usize,
        tab: Option<usize>,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        push_rect(out, whole, 0, 0, fw as i32, fh as i32, c4((0, 0, 0), 110));
        let layout = self.palette_layout(fw, fh, rows.len(), sel);
        let saved_metrics = self.metrics;
        let saved_cells = (self.cell_w, self.cell_h);
        // This drawer also works outside the chrome pass: terminal zoom
        // never sizes palette text. Very short windows scale the UI together.
        self.metrics = Metrics::new(
            self.ui_font_px() * layout.text_scale,
            self.ui_cell_h() * layout.text_scale,
        );
        self.cell_w = self.ui_cell_w() * layout.text_scale;
        self.cell_h = self.metrics.line_height;
        let (x, y, w, h) = layout.card;
        let inset = (12.0 * self.dpi_scale * layout.text_scale).round() as i32;
        let fill = c4(self.skin.card, 255);
        self.card(out, whole, (x, y, w, h), fill);
        let (tx, ty, twidth, th) = layout.title;
        for i in (0..crate::PALETTE_TABS.len()).filter(|_| tab.is_some()) {
            let rect @ (x, y, w, h) = layout.tab(i);
            let on = tab == Some(i);
            let fg = if on {
                let fill = c4(self.skin.sel, 255);
                let pill = (x + 2, y + 2, w - 4, h - 4);
                self.rounded(out, layout.card, pill, self.card_r() / 2, true, fill);
                self.skin.sel_text
            } else {
                self.skin.dim
            };
            let label = crate::palette_tab_label(crate::PALETTE_TABS[i]);
            let seg = [Seg {
                text: self.guard_label(label, (w - inset) as f32),
                fg,
                style: if on { ST_BOLD } else { 0 },
            }];
            let lw = self.measure(&seg, true);
            let lx = x as f32 + (w as f32 - lw) / 2.0;
            let ly = y + (h - self.cell_h as i32) / 2;
            self.draw_run(&seg, true, out, rect, lx, ly, 1.0);
        }
        if tab.is_none() {
            let title = [Seg {
                text: crate::lang::tr("لوحة الأوامر", "Command palette").into(),
                fg: self.skin.text,
                style: ST_BOLD,
            }];
            let tw = self.measure(&title, true);
            self.draw_run(
                &title,
                true,
                out,
                layout.title,
                crate::lang::lead_x(tx, twidth, 0, tw.ceil() as i32) as f32,
                ty + (th - self.cell_h as i32) / 2,
                1.0,
            );
        }
        let hint = match tab {
            None | Some(0) => {
                crate::lang::tr("ابحث عن أمر أو طرفية…", "Search for a command or shell…")
            }
            _ => crate::lang::tr("بحث…", "Search…"),
        };
        self.search_field(out, layout.query, query, hint, true);
        let icons = rows.iter().any(|r| r.icon.is_some());
        for &(idx, rect @ (rx, ry, rw, rh)) in &layout.rows {
            if rows[idx].separator {
                // the title of a part, on the lower half of its line
                let seg = [Seg {
                    text: self.guard_label(&rows[idx].label, (rw - inset * 2) as f32),
                    fg: self.skin.dim,
                    style: ST_BOLD,
                }];
                let small = 0.88;
                let tw = (self.measure(&seg, true) * small).ceil() as i32;
                let x = crate::lang::lead_x(rx, rw, inset, tw) as f32;
                let y = ry + rh - self.cell_h as i32 - 2;
                self.draw_run(&seg, true, out, rect, x, y, small);
                continue;
            }
            let picked = idx == sel;
            if picked {
                let fill = c4(self.skin.sel, 255);
                self.rounded(
                    out,
                    layout.card,
                    (rx, ry + 1, rw, rh - 2),
                    self.card_r() / 2,
                    true,
                    fill,
                );
            }
            // the name at the reading edge, its shortcut at the other one
            let gap = (16.0 * self.dpi_scale) as i32;
            let hw = self.hint_width(&rows[idx].hint);
            let hint_w = self.draw_row_hint(
                out,
                &rows[idx].hint,
                rect,
                crate::lang::trail_x(rx, rw, inset, hw - gap),
                picked,
            ) + self.draw_row_end(out, &rows[idx], rect, inset, picked);
            let icon_w = self.draw_row_icon(out, &rows[idx], icons, rect, inset, picked);
            let text = self.guard_label(
                &rows[idx].label,
                (rw - inset * 2 - hint_w - icon_w).max(0) as f32,
            );
            let seg = [Seg {
                text,
                fg: if picked {
                    self.skin.sel_text
                } else {
                    self.skin.text
                },
                style: 0,
            }];
            let label_w = self.measure(&seg, true).ceil() as i32;
            self.draw_run(
                &seg,
                true,
                out,
                rect,
                crate::lang::lead_x(rx, rw, inset + icon_w, label_w) as f32,
                ry + (rh - self.cell_h as i32) / 2,
                1.0,
            );
        }
        let hint = if w < (500.0 * self.dpi_scale) as i32 {
            "Enter · Esc".into()
        } else {
            palette_hint(rows.iter().filter(|r| !r.separator && !r.aside).count())
        };
        let hint = self.guard_label(&hint, (layout.footer.2 - inset * 2).max(0) as f32);
        // In the interface's own direction, so each key sits before what it
        // does: an Arabic line forced left to right read "تشغيل Esc إغلاق".
        let hint = [Seg::plain(hint, self.skin.dim)];
        let hint_w = self.measure(&hint, true).ceil() as i32;
        self.draw_run(
            &hint,
            true,
            out,
            layout.footer,
            crate::lang::lead_x(layout.footer.0, layout.footer.2, inset, hint_w) as f32,
            layout.footer.1 + (layout.footer.3 - self.cell_h as i32).max(0) / 2,
            1.0,
        );
        self.metrics = saved_metrics;
        (self.cell_w, self.cell_h) = saved_cells;
    }

    /// Minimal SGR reader for preview text: enough of oh-my-posh's output to
    /// colour it faithfully (24-bit foreground, reset). Background runs are
    /// dropped rather than approximated — a preview that invents colours it
    /// cannot draw is worse than one that shows the shapes honestly.
    fn ansi_segments(&self, bytes: &[u8], default_fg: (u8, u8, u8)) -> Vec<Seg> {
        let text = String::from_utf8_lossy(bytes);
        let mut segs = Vec::new();
        let mut fg = default_fg;
        let mut buf = String::new();
        let mut it = text.chars().peekable();
        while let Some(c) = it.next() {
            if c != ESC {
                if c != '\n' && c != '\r' {
                    buf.push(c);
                }
                continue;
            }
            // OSC (ESC ]) carries title and hyperlink payloads, not colour.
            // Skip to its terminator, or the text leaks into the preview:
            // the first render showed ']8;;file:C:/...' and ']0; ~\\Bayan'.
            if it.peek() == Some(&']') {
                let mut prev = '\0';
                for c in it.by_ref() {
                    if c == '\u{7}' || (c == '\\' && prev == ESC) {
                        break;
                    }
                    prev = c;
                }
                continue;
            }
            if it.peek() != Some(&'[') {
                continue;
            }
            it.next();
            let mut code = String::new();
            for c in it.by_ref() {
                if c.is_ascii_alphabetic() {
                    if c == 'm' {
                        if !buf.is_empty() {
                            segs.push(Seg {
                                text: std::mem::take(&mut buf),
                                fg,
                                style: ST_MONO,
                            });
                        }
                        let n: Vec<u32> = code.split(';').filter_map(|p| p.parse().ok()).collect();
                        match n.as_slice() {
                            [] | [0] => fg = default_fg,
                            [38, 2, r, g, b, ..] => fg = (*r as u8, *g as u8, *b as u8),
                            _ => {}
                        }
                    }
                    break;
                }
                code.push(c);
            }
        }
        if !buf.is_empty() {
            segs.push(Seg {
                text: buf,
                fg,
                style: ST_MONO,
            });
        }
        segs
    }

    /// The prompt picker: each theme's name above its REAL rendered prompt.
    pub fn draw_posh(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        names: &[String],
        previews: &[Option<Vec<u8>>],
        sel: usize,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        const MAX: usize = 9;
        let (pad, edge) = (self.px(pt::CARD_PAD), self.px(pt::PANEL_PAD));
        let line = self.cell_h.ceil() as i32;
        let rh = line * 2 + self.px(14.0);
        let (title_h, gap) = (self.dialog_title_h(), self.px(12.0));
        let bar = self.tab_bar_h() as i32;
        let fixed = pad * 2 + title_h + gap * 2 + line;
        let room = ((fh as i32 - bar - self.px(16.0) - fixed) / rh).max(1) as usize;
        let shown = names.len().min(MAX).min(room);
        let w = self.em(640.0).min(fw as i32 - self.px(40.0));
        let h = fixed + rh * shown as i32;
        let x = (fw as i32 - w) / 2;
        let y = self.dialog_y(fh as i32, h);
        self.dialog(out, whole, (x, y, w, h));
        let (left, inner) = (x + pad, w - pad * 2);
        let title = crate::lang::tr("شكل الموجِّه — معاينة حيّة", "Prompt style — live preview");
        let icon = (crate::icons::PALETTE, self.skin.accent);
        self.dialog_title(out, whole, (left, y + pad, inner), icon, title);

        let first = sel
            .saturating_sub(shown.saturating_sub(1))
            .min(names.len().saturating_sub(shown));
        for i in 0..shown {
            let idx = first + i;
            let row = (
                x + edge,
                y + pad + title_h + gap + rh * i as i32,
                w - edge * 2,
                rh,
            );
            let picked = idx == sel;
            let (ink, soft) = self.list_row(out, whole, row, picked);
            let name_y = row.1 + self.px(7.0);
            let name = self.fit_title(&names[idx], soft, inner as f32);
            self.card_line(out, whole, (left, name_y, inner), &name, soft);
            let clip = (left, row.1, inner, rh);
            match &previews[idx] {
                Some(bytes) => {
                    // oh-my-posh's own bytes, through our own renderer: the
                    // preview and the real prompt cannot disagree, and a
                    // prompt starts at the left in every language
                    let segs = self.ansi_segments(bytes, ink);
                    self.draw_run(&segs, false, out, clip, left as f32, name_y + line, 1.0);
                }
                None => {
                    let text = crate::lang::tr("(تعذّر التصيير)", "(could not render)");
                    self.card_line(out, clip, (left, name_y + line, inner), text, soft);
                }
            }
        }
        let hint = crate::lang::tr(
            "Enter تطبيق · ↑↓ تنقّل · Esc إغلاق",
            "Enter apply · ↑↓ move · Esc close",
        );
        let dim = self.skin.dim;
        let foot = (left, y + h - pad - line, inner);
        self.card_line(out, whole, foot, &crate::lang::keys_line(hint), dim);
    }

    /// The close guard (same family as the paste guard): a pane or the
    /// window is about to close while a command still runs — confirm.
    pub fn draw_close_guard(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        msg: &str,
        can_keep: bool,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let layout = self.close_guard_layout(fw, fh, can_keep);
        self.dialog(out, whole, layout.card);
        let (x, y, w, h) = layout.text;
        let icon = (crate::icons::WARN, self.skin.warn);
        let room = (w - self.em(18.0) - self.px(10.0)) as f32 / DIALOG_TITLE;
        let msg = self.guard_label(msg, room.max(1.0));
        self.dialog_title(out, layout.text, (x, y, w), icon, &msg);
        let note = if can_keep {
            keep_note()
        } else {
            crate::lang::tr(
                "الإغلاق سيوقف الأوامر الجارية.",
                "Closing stops the running commands.",
            )
        };
        let top = self.dialog_title_h() + self.px(8.0);
        if h >= top + self.cell_h.ceil() as i32 {
            let ink = self.skin.dim;
            self.card_line(out, layout.text, (x, y + top, w), note, ink);
        }
        let [run, close, keep] = keep_card_labels();
        let two = [
            crate::lang::tr("إغلاق · Enter", "Close · Enter").to_string(),
            crate::lang::tr("إبقاء · Esc", "Keep · Esc").to_string(),
        ];
        let [close, keep] = if can_keep { [close, keep] } else { two };
        for (rect, label, role) in [
            (layout.run, run, Role::Main),
            (layout.close, close, Role::Danger),
            (layout.keep, keep, Role::Plain),
        ] {
            if rect.2 == 0 {
                continue;
            }
            self.draw_button(out, whole, rect, &label, role, false);
        }
    }

    /// A button of a card. The one that does what the card asks about is
    /// filled, in the accent or in red; the others are quiet.
    fn draw_button(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        rect: Rect,
        label: &str,
        role: Role,
        lit: bool,
    ) {
        let white = (0xff, 0xff, 0xff);
        let (fill, ink) = match role {
            _ if self.high_contrast && lit => (self.skin.sel, self.skin.sel_text),
            _ if self.high_contrast => (self.skin.raise, self.skin.text),
            Role::Main => (self.skin.accent, self.skin.on_accent),
            Role::Danger => (DANGER_FILL, white),
            Role::Plain if lit => (self.skin.sel, self.skin.sel_text),
            Role::Plain => (self.skin.raise, self.skin.text),
        };
        let r = self.px(pt::SMALL_R);
        if self.high_contrast || (lit && role != Role::Plain) {
            // a ring in place of a second shade of the fill
            let (x, y, w, h) = rect;
            let ring = c4(self.skin.text, 255);
            self.rounded(out, clip, (x - 1, y - 1, w + 2, h + 2), r + 1, true, ring);
        }
        self.rounded(out, clip, rect, r, true, c4(fill, 255));
        let room = rect.2 - self.px(12.0);
        let seg = [Seg::plain(label, ink)];
        let fit = self.squeeze(&seg, room.max(1));
        let w = self.measure(&seg, true) * fit;
        let x = rect.0 as f32 + (rect.2 as f32 - w) / 2.0;
        let y = rect.1 + (rect.3 - self.cell_h.ceil() as i32) / 2;
        self.draw_run(&seg, true, out, clip, x, y, fit);
    }

    /// Bound command previews without squeezing the Arabic glyphs.
    fn guard_label(&mut self, text: &str, width: f32) -> String {
        let chars: Vec<char> = text.chars().take(160).collect();
        let label: String = chars.iter().collect();
        let measure = |r: &mut Self, text: &str| {
            r.measure(
                &[Seg {
                    text: text.into(),
                    fg: r.fg,
                    style: ST_BOLD,
                }],
                true,
            )
        };
        if label.len() == text.len() && measure(self, &label) <= width {
            return label;
        }
        let (mut lo, mut hi) = (0, chars.len());
        let mut best = String::new();
        while lo <= hi {
            let mid = lo + (hi - lo) / 2;
            let candidate = format!("{}…", chars[..mid].iter().collect::<String>());
            if measure(self, &candidate) <= width {
                best = candidate;
                lo = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                hi = mid - 1;
            }
        }
        best
    }

    /// Drawing and pointer input share these exact rectangles.
    ///
    /// `can_keep` adds the button that keeps the programs. The card is then
    /// as wide as its labels need in this language, and stacks the buttons
    /// where the window has no room for a row of three.
    pub fn close_guard_layout(&mut self, fw: usize, fh: usize, can_keep: bool) -> CloseGuardLayout {
        let (pad, gap) = (self.px(pt::CARD_PAD), self.px(10.0));
        let margin = self.px(16.0);
        let (fw, fh) = (fw as i32, fh as i32);
        let room = (fw - margin * 2).max(1);
        let line = self.ui_cell_h().ceil() as i32;
        let bh = (line + self.px(18.0)).max(44);
        let count = if can_keep { 3 } else { 2 };
        let mut w = self.em(460.0).min(room);
        let mut widest = 0;
        if can_keep {
            // measured bold, as `guard_label` measures before it cuts
            widest = keep_card_labels()
                .iter()
                .map(|l| {
                    self.ui_width(&[Seg {
                        text: l.clone(),
                        fg: (0, 0, 0),
                        style: ST_BOLD,
                    }])
                })
                .max()
                .unwrap_or(0)
                + self.px(24.0);
            let note = self.segment_width(&[keep_note()]);
            w = w.max(widest.max(note) + pad * 2);
            w = w.max(widest * 3 + gap * 2 + pad * 2).min(room);
        }
        let inner = (w - pad * 2).max(1);
        let row = widest * count + gap * (count - 1) <= inner;
        let buttons_h = if row {
            bh
        } else {
            bh * count + gap * (count - 1)
        };
        let text_h = self.dialog_title_h() + self.px(8.0) + line;
        let h = pad * 2 + text_h + self.px(20.0) + buttons_h;
        let h = h.min((fh - margin * 2).max(1));
        let (x, y) = ((fw - w) / 2, (fh - h) / 2);
        let bottom = y + h - pad - buttons_h;
        // the first one is where reading starts
        let button = |i: i32| {
            if row {
                let bw = (inner - gap * (count - 1)) / count;
                let at = crate::lang::lead_x(x + pad, inner, i * (bw + gap), bw);
                (at, bottom, bw, bh)
            } else {
                (x + pad, bottom + i * (bh + gap), inner, bh)
            }
        };
        let first = count - 2;
        CloseGuardLayout {
            card: (x, y, w, h),
            text: (x + pad, y + pad, inner, text_h.min(bottom - y - pad).max(0)),
            run: if can_keep { button(0) } else { (0, 0, 0, 0) },
            close: button(first),
            keep: button(first + 1),
        }
    }

    fn wrap_error_detail<'a>(&mut self, detail: &'a str, width: f32) -> Vec<&'a str> {
        let mut rows = Vec::new();
        for line in detail.lines() {
            let mut rest = line.trim();
            while !rest.is_empty() {
                if self.measure(&[Seg::plain(rest, self.fg)], true) <= width {
                    rows.push(rest);
                    break;
                }
                let mut fit = 0;
                for (offset, ch) in rest.char_indices() {
                    let end = offset + ch.len_utf8();
                    if self.measure(&[Seg::plain(&rest[..end], self.fg)], true) > width {
                        break;
                    }
                    fit = end;
                }
                // Prefer a word boundary, but split a long token when needed.
                let end = if rest[fit..].starts_with(char::is_whitespace) {
                    fit
                } else {
                    rest[..fit].rfind(char::is_whitespace).unwrap_or(fit)
                };
                let end = if end == 0 {
                    rest.chars().next().map_or(0, char::len_utf8)
                } else {
                    end
                };
                rows.push(&rest[..end]);
                rest = rest[end..].trim_start();
            }
        }
        rows
    }

    pub fn draw_app_error(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: i32,
        fh: i32,
        title: &str,
        detail: &str,
    ) {
        let pad = self.px(pt::CARD_PAD);
        let row_h = self.cell_h.ceil() as i32;
        let w = self.em(520.0).min(fw - 2 * pad);
        let (title_h, button_h) = (self.dialog_title_h(), self.card_button_h());
        let (gap, foot) = (self.px(8.0), self.px(18.0));
        let fixed = 2 * pad + title_h + gap + foot + button_h;
        let max_rows = ((fh - 2 * pad - fixed) / row_h).max(0) as usize;
        if w <= 2 * pad || max_rows == 0 {
            return;
        }
        let inner_w = w - 2 * pad;
        let rows = self.wrap_error_detail(detail, inner_w as f32);
        let shown = rows.len().min(max_rows) as i32;
        let h = fixed + shown * row_h;
        let (x, y) = ((fw - w) / 2, (fh - h) / 2);
        let whole = (0, 0, fw, fh);
        self.dialog(out, whole, (x, y, w, h));
        let (left, top) = (x + pad, y + pad);
        let clip = (left, top, inner_w, h - 2 * pad);
        let icon = (crate::icons::WARN, self.skin.danger);
        self.dialog_title(out, clip, (left, top, inner_w), icon, title);
        let ink = self.skin.text;
        for (i, row) in rows.iter().take(max_rows).enumerate() {
            let ry = top + title_h + gap + i as i32 * row_h;
            self.card_line(out, clip, (left, ry, inner_w), row, ink);
        }
        let keys = crate::lang::tr("Enter أو Esc للإغلاق", "Enter or Esc closes");
        let keys_y = y + h - pad - button_h;
        self.draw_card_buttons(out, whole, keys, (left, keys_y), inner_w);
    }

    /// A small card under the bar, no wider than its text. A parse error has
    /// the amber mark and stays; a "later" notice has the accent and expires.
    /// It does not dim the terminal, and it is at the top because the last
    /// lines are the ones being read and typed on.
    pub fn draw_config_notice(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: i32,
        fh: i32,
        text: &str,
        error: bool,
    ) {
        if fw < 40 || fh < 20 || text.is_empty() {
            return;
        }
        let (pad, icon) = (self.px(12.0), self.px(pt::ICON));
        let lead = pad + icon + self.px(pt::ICON_GAP);
        let seg = [Seg::plain(text, self.skin.text)];
        let tw = self.measure(&seg, true).ceil() as i32;
        let w = (lead + tw + pad).min(fw - self.px(20.0));
        let h = self.cell_h.ceil() as i32 + self.px(14.0);
        let top = self.tab_bar_h().round() as i32 + self.px(10.0);
        let rect = ((fw - w) / 2, top.min(fh - h).max(0), w, h);
        let whole = (0, 0, fw, fh);
        self.card(out, whole, rect, c4(self.skin.card, 255));
        let (mark, ink) = if error {
            (crate::icons::WARN, self.skin.warn)
        } else {
            (crate::icons::INFO, self.skin.accent)
        };
        let at = crate::lang::lead_x(rect.0, w, pad, icon);
        self.draw_icon(out, whole, (at, rect.1, icon, h), mark, pt::ICON, ink);
        let room = (w - lead - pad).max(1);
        let fit = self.squeeze(&seg, room);
        let shown = (tw as f32 * fit).ceil() as i32;
        let x = crate::lang::lead_x(rect.0, w, lead, shown);
        let y = rect.1 + (h - self.cell_h.ceil() as i32) / 2;
        self.draw_run(&seg, true, out, rect, x as f32, y, fit);
    }

    /// A link card. `may_open` is the confirm card (a globe, Enter opens).
    /// A refusal has the warning sign, and Enter only dismisses it.
    pub fn draw_link_block(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        reason: &str,
        target: &str,
        may_open: bool,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let pad = self.px(pt::CARD_PAD);
        let (keys, _) = crate::link::card_key_lines(may_open);
        // Both keys close a refused link, so it has one button.
        let keys = match keys.split_once('·') {
            Some((enter, _)) if !may_open => enter,
            _ => keys,
        };
        let title = crate::link::card_title_prefix(may_open);
        let widest = [
            self.dialog_title_w(title),
            self.measure(&[Seg::plain(reason, self.skin.text)], true)
                .ceil() as i32,
            self.card_buttons_w(keys),
        ];
        let widest = widest.into_iter().fold(self.em(480.0), i32::max);
        let w = (widest + pad * 2).min(fw as i32 - self.px(40.0));
        let inner = w - pad * 2;
        // Host on its own line. A second line is the path/query only.
        let (host_line, rest_line) = match target.split_once('\n') {
            Some((host, rest)) => (host, Some(rest)),
            None => (target, None),
        };
        // Wider than the card: drop characters from the left so the
        // registrable suffix stays visible. Refuse cards are unchanged.
        let warn = self.skin.warn;
        let host = if may_open {
            let room = (inner - self.px(QUOTE_PAD) * 2 - 2).max(8);
            self.elide_left(host_line, room as f32, warn)
        } else {
            host_line.to_string()
        };
        let mut quoted = vec![(host, warn)];
        quoted.extend(rest_line.map(|rest| (rest.to_string(), self.skin.text)));

        let (title_h, quote_h) = (self.dialog_title_h(), self.quote_h(quoted.len()));
        let (line, button_h) = (self.cell_h.ceil() as i32, self.card_button_h());
        let (gap, wide, foot) = (self.px(6.0), self.px(12.0), self.px(18.0));
        let h = pad * 2 + title_h + gap + line + wide + quote_h + foot + button_h;
        let x = (fw as i32 - w) / 2;
        let y = self.dialog_y(fh as i32, h);
        self.dialog(out, whole, (x, y, w, h));
        let (left, mut top) = (x + pad, y + pad);
        let icon = if may_open {
            (crate::icons::LINK, self.skin.accent)
        } else {
            (crate::icons::WARN, self.skin.danger)
        };
        self.dialog_title(out, whole, (left, top, inner), icon, title);
        top += title_h + gap;
        let ink = self.skin.text;
        self.card_line(out, whole, (left, top, inner), reason, ink);
        top += line + wide;
        self.quote(out, (left, top, inner, quote_h), &quoted, false);
        let keys_y = y + h - pad - button_h;
        self.draw_card_buttons(out, whole, keys, (left, keys_y), inner);
    }

    /// Where a dialog `h` tall stands: above the middle, under the bar, and
    /// whole when the window has the room.
    fn dialog_y(&self, fh: i32, h: i32) -> i32 {
        let bar = self.tab_bar_h() as i32;
        (bar + (fh - bar - h) / 3).min(fh - h).max(0)
    }

    /// Keep the end of `text` when it is wider than `max_w`. Stable for a
    /// given width, so the shaped-run cache hits on the next frame.
    fn elide_left(&mut self, text: &str, max_w: f32, fg: (u8, u8, u8)) -> String {
        let fits = |r: &mut Self, s: &str| {
            let seg = [Seg {
                text: s.into(),
                fg,
                style: ST_MONO,
            }];
            r.measure(&seg, false) <= max_w
        };
        if text.is_empty() || fits(self, text) {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        let mut lo = 0usize;
        let mut hi = chars.len();
        let mut best = 0usize;
        while lo <= hi {
            let mid = (lo + hi) / 2;
            let suffix: String = chars[chars.len() - mid..].iter().collect();
            let candidate = format!("…{suffix}");
            if fits(self, &candidate) {
                best = mid;
                if mid == chars.len() {
                    break;
                }
                lo = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                hi = mid - 1;
            }
        }
        let suffix: String = chars[chars.len() - best..].iter().collect();
        format!("…{suffix}")
    }

    /// Forget the last frame's card buttons, before this frame draws its own.
    pub fn clear_card_buttons(&mut self) {
        self.card_buttons.clear();
    }

    /// The button of the confirm card at a point, as its place in the hint.
    pub fn card_button_at(&self, x: f64, y: f64) -> Option<usize> {
        self.card_buttons.iter().position(|r| rect_hit(*r, x, y))
    }

    /// Light the button under the pointer. True when that changes the card.
    pub fn hover_card_button(&mut self, at: Option<usize>) -> bool {
        std::mem::replace(&mut self.card_hover, at) != at
    }

    fn card_button_h(&self) -> i32 {
        self.cell_h.ceil() as i32 + self.px(14.0)
    }

    /// The width of `hint` drawn as buttons.
    fn card_buttons_w(&mut self, hint: &str) -> i32 {
        let labels: Vec<_> = hint.split('·').map(str::trim).collect();
        let (gap, pad) = (self.px(CARD_BUTTON_GAP), self.px(CARD_BUTTON_PAD));
        labels
            .iter()
            .fold(gap * (labels.len() as i32 - 1), |w, label| {
                let seg = [Seg::plain(*label, self.fg)];
                w + self.measure(&seg, true).ceil() as i32 + pad * 2
            })
    }

    /// A card's key hint ("Enter confirm · Esc cancel") as one button per
    /// key, at the end of the `room` pixels from `x` where reading ends, the
    /// first key first. The key stays in the label, so one string in each
    /// language serves the keyboard and the mouse. A row too wide for the
    /// card is squeezed, never cut.
    fn draw_card_buttons(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        hint: &str,
        (x, y): (i32, i32),
        room: i32,
    ) {
        let whole = self.card_buttons_w(hint);
        let scale = (room.max(1) as f32 / whole.max(1) as f32).min(1.0);
        let px = |v: i32| (v as f32 * scale) as i32;
        let (gap, pad) = (self.px(CARD_BUTTON_GAP), self.px(CARD_BUTTON_PAD));
        let h = self.card_button_h();
        let row = px(whole);
        let start = crate::lang::trail_x(x, room, 0, row);
        let mut along = 0;
        for (i, label) in hint.split('·').map(str::trim).enumerate() {
            let label = &crate::lang::keys_line(label);
            let seg = [Seg::plain(label, self.skin.text)];
            let w = px(self.measure(&seg, true).ceil() as i32 + pad * 2);
            let left = crate::lang::lead_x(start, row, along, w);
            let role = if i == 0 { Role::Main } else { Role::Plain };
            let lit = self.card_hover == Some(i);
            self.draw_button(out, clip, (left, y, w, h), label, role, lit);
            self.card_buttons.push((left, y, w, h));
            along += w + px(gap);
        }
    }

    /// The paste guard (EasyTer's protection): a multi-line/huge paste, or a
    /// drop into a program that is not a cooked prompt, can execute on arrival.
    /// `reason` says why (Enter, controls, not at a prompt). `preview` is the
    /// text with controls drawn as visible symbols — the card used to hide it.
    pub fn draw_paste_guard(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        card: &PasteCard<'_>,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let (lines, chars) = match crate::lang::get() {
            crate::lang::Lang::Ar => (arabic_lines(card.lines), arabic_chars(card.chars)),
            crate::lang::Lang::En => (
                english_count(card.lines, "line"),
                english_count(card.chars, "char"),
            ),
            // the sentence carries the nouns, so the counts stay bare
            _ => (card.lines.to_string(), card.chars.to_string()),
        };
        let paste_title = crate::lang::trf(
            "لصق {lines} ({chars})؟",
            "Paste {lines} ({chars})?",
            &[("lines", &lines), ("chars", &chars)],
        );
        let keys = card.hint.unwrap_or(crate::lang::tr(
            "Enter تأكيد   ·   Esc إلغاء",
            "Enter confirm   ·   Esc cancel",
        ));
        let pad = self.px(pt::CARD_PAD);
        // The card is as wide as its longest sentence, which depends on the
        // language; a window too narrow for that squeezes the line instead
        // of cutting it, because this text is a warning.
        let title = card.heading.unwrap_or(&paste_title);
        let warn = self.skin.warn;
        let widest = [
            self.dialog_title_w(title),
            self.measure(&[Seg::plain(card.reason, warn)], true).ceil() as i32,
            self.card_buttons_w(keys),
        ];
        let mut widest = widest.into_iter().fold(self.em(480.0), i32::max);
        let quoted: Vec<_> = (card.preview.iter())
            .map(|line| (line.clone(), self.skin.text))
            .collect();
        for (line, ink) in &quoted {
            widest = widest.max(self.quoted_w(line, *ink) + self.px(QUOTE_PAD) * 2);
        }
        let w = (widest + pad * 2).min(fw as i32 - self.px(40.0));
        let inner = w - pad * 2;
        let (title_h, quote_h) = (self.dialog_title_h(), self.quote_h(quoted.len().max(1)));
        let (line, button_h) = (self.cell_h.ceil() as i32, self.card_button_h());
        let (gap, wide, foot) = (self.px(6.0), self.px(12.0), self.px(18.0));
        let h = pad * 2 + title_h + gap + line + wide + quote_h + foot + button_h;
        let x = (fw as i32 - w) / 2;
        let y = self.dialog_y(fh as i32, h);
        self.dialog(out, whole, (x, y, w, h));
        let (left, mut top) = (x + pad, y + pad);
        let icon = (crate::icons::WARN, warn);
        self.dialog_title(out, whole, (left, top, inner), icon, title);
        top += title_h + gap;
        self.card_line(out, whole, (left, top, inner), card.reason, warn);
        top += line + wide;
        self.quote(out, (left, top, inner, quote_h), &quoted, true);
        let keys_y = y + h - pad - button_h;
        self.draw_card_buttons(out, whole, keys, (left, keys_y), inner);
    }

    /// The right edge and the width of what the side panel leaves free.
    fn beside_panel(&self, width: i32) -> (i32, i32) {
        let right = if crate::lang::rtl() {
            width - self.side_w
        } else {
            width
        };
        (right, width - self.side_w)
    }

    /// Where the search is: a card in the top right corner, which output that
    /// starts on the left seldom reaches, in every language. The side panel,
    /// which is at that side in a right-to-left language, stays beside it. The buttons are
    /// those of [`FIND_BUTTONS`]; a narrow window keeps only the last.
    pub fn find_layout(&self, width: usize) -> FindLayout {
        let width = width as i32;
        let margin = self.px(pt::MARGIN * 2.0);
        let (right, free) = self.beside_panel(width);
        let w = self.em(440.0).min(free - margin * 2).max(1);
        let h = self.em(44.0);
        let y = self.tab_bar_h().round() as i32 + self.px(pt::MARGIN);
        let card = (right - margin - w, y, w, h);
        let pad = self.px(7.0);
        let side = self.em(28.0);
        let shown = if w < self.em(300.0) {
            1
        } else {
            FIND_BUTTONS.len() as i32
        };
        let place = |from_start: i32, wide: i32| {
            let x = crate::lang::lead_x(card.0, w, from_start, wide);
            (x, y + (h - side) / 2, wide, side)
        };
        let first = w - pad - shown * side;
        let mut buttons = [(0, 0, 0, 0); FIND_BUTTONS.len()];
        let hidden = FIND_BUTTONS.len() - shown as usize;
        for (i, b) in buttons.iter_mut().skip(hidden).enumerate() {
            *b = place(first + i as i32 * side, side);
        }
        let field = place(pad, (first - pad - self.px(4.0)).max(1));
        FindLayout {
            card,
            field,
            buttons,
        }
    }

    fn draw_find(
        &mut self,
        out: &mut Vec<Vertex>,
        whole: Rect,
        query: &str,
        regex: bool,
        count: &str,
    ) {
        let lay = self.find_layout(whole.2 as usize);
        let skin = self.skin;
        self.card(out, whole, lay.card, c4(skin.card, 255));
        // the count stands between the field and the buttons
        let mut field = lay.field;
        if !count.is_empty() {
            let seg = [Seg::plain(count, skin.dim)];
            let gap = self.px(8.0);
            let most = field.2 / 2;
            let fit = self.squeeze(&seg, most);
            let w = (self.measure(&seg, true) * fit).ceil() as i32;
            let x = crate::lang::trail_x(field.0, field.2, gap / 2, w);
            let y = field.1 + (field.3 - self.cell_h.ceil() as i32) / 2;
            self.draw_run(&seg, true, out, lay.card, x as f32, y, fit);
            let left = (field.2 - w - gap - gap / 2).max(1);
            field.0 = crate::lang::lead_x(field.0, field.2, 0, left);
            field.2 = left;
        }
        let hint = crate::lang::tr("بحث…", "Search…");
        self.search_field(out, field, query, hint, true);
        for (i, (rect, icon)) in lay.buttons.into_iter().zip(FIND_BUTTONS).enumerate() {
            if rect.2 == 0 {
                continue;
            }
            let on = regex && i == 0;
            let fill = match (on, self.hover_find == Some(i)) {
                (true, _) => Some(skin.sel),
                (_, true) => Some(skin.hover),
                _ => None,
            };
            if let Some(fill) = fill {
                let r = self.px(pt::SMALL_R);
                self.rounded(out, lay.card, rect, r, true, c4(fill, 255));
            }
            let ink = match on {
                true if self.high_contrast => skin.sel_text,
                true => skin.accent,
                false => skin.text,
            };
            self.draw_icon(out, lay.card, rect, icon, 15.0, ink);
        }
    }

    /// Window-level chrome: tab bar and search bar.
    pub fn draw_chrome(
        &mut self,
        out: &mut Vec<Vertex>,
        width: usize,
        height: usize,
        tabs: &[TabInfo],
        corner: Option<Corner>,
        elevated_label: Option<&str>,
    ) {
        let oy = self.tab_bar_h().round() as i32;
        let whole: Rect = (0, 0, width as i32, height as i32);

        match corner {
            Some(Corner::Find {
                query,
                regex,
                count,
            }) => self.draw_find(out, whole, query, regex, &count),
            Some(Corner::Hint(text)) => {
                let pad = self.px(12.0);
                let margin = self.px(pt::MARGIN * 2.0);
                let seg = [Seg::plain(text, self.skin.text)];
                let w = self.measure(&seg, true).ceil() as i32 + pad * 2;
                let (right, free) = self.beside_panel(width as i32);
                let w = w.min(free - margin * 2).max(1);
                let h = self.cell_h.ceil() as i32 + self.px(14.0);
                let (x, y) = (right - margin - w, oy + self.px(pt::MARGIN));
                self.card(out, whole, (x, y, w, h), c4(self.skin.card, 255));
                let inner = (x + pad, y + self.px(7.0), (w - pad * 2).max(1));
                let ink = self.skin.text;
                self.card_line(out, (x, y, w, h), inner, text, ink);
            }
            None => {}
        }

        // the tab bar, drawn last (nothing may bleed into it); hidden bar =
        // no chrome at all, the content owns the full window
        if self.bar_hidden {
            return;
        }
        push_rect(out, whole, 0, 0, width as i32, oy, c4(self.skin.frame, 255));
        let (dim, text) = (self.skin.dim, self.skin.text);
        // the group chip: which group's tabs these are. A click steps to the
        // next group; the amber dot is a tab in ANOTHER group waiting on you,
        // which the bar cannot otherwise show.
        if let (Some(chip), Some((label, elsewhere))) =
            (self.group_chip_rect(width), self.group_chip.clone())
        {
            let (gx, _, gw, _) = chip;
            let r = self.px(pt::SMALL_R);
            self.rounded(out, whole, chip, r, true, c4(self.skin.card, 255));
            let (pad, icon) = (self.px(pt::TAB_PAD), self.px(pt::TAB_ICON));
            let lead = pad + icon + self.px(pt::ICON_GAP);
            let at = crate::lang::lead_x(gx, gw, pad, icon);
            let square = (at, chip.1, icon, chip.3);
            self.draw_icon(out, chip, square, crate::icons::FOLDER, pt::TAB_ICON, dim);
            let dot_room = if elsewhere { self.px(14.0) } else { 0 };
            let label = self.fit_title(&label, text, (gw - lead - pad - dot_room) as f32);
            self.draw_label(out, chip, chip, lead, &label, text, 0);
            if elsewhere {
                self.draw_dot(out, chip, self.skin.warn);
            }
        }
        let titles: Vec<_> = tabs.iter().map(|t| t.title.as_str()).collect();
        let active = tabs.iter().position(|t| t.active).unwrap_or(0);
        let mut tip: Option<(Rect, String)> = None;
        // the administrator mark has its place before the tabs share the bar
        self.badge_w = elevated_label.map_or(0, |label| {
            let seg = [Seg::plain(label, self.skin.warn)];
            self.measure(&seg, false).ceil() as i32
        });
        let shown = self.tab_rects(width, &titles, active);
        self.tabs_hidden = tabs.len() - shown.len();
        self.tabs_end = self.end_of_tabs(width, &shown);
        // out of sight and waiting for an answer: only that is a warning
        let unseen = |i: usize| !shown.iter().any(|&(at, ..)| at == i);
        let calls = (tabs.iter().enumerate()).any(|(i, t)| t.attention && unseen(i));
        for (i, x0, tw) in shown {
            let tab = &tabs[i];
            let face = self.tab_face(x0, tw);
            let hovered = self.hover_tab == Some(i);
            // The tab on screen is the filled one; the others are only text
            // until the pointer is on them.
            let (fill, fg) = match (tab.active, hovered) {
                (true, _) => (Some(self.skin.sel), self.skin.sel_text),
                (_, true) => (Some(self.skin.hover), text),
                _ => (None, dim),
            };
            if let Some(fill) = fill {
                let r = self.px(pt::SMALL_R);
                self.rounded(out, whole, face, r, true, c4(fill, 255));
            }
            let (pad, icon) = (self.px(pt::TAB_PAD), self.px(pt::TAB_ICON));
            let lead = pad + icon + self.px(pt::ICON_GAP);
            let at = crate::lang::lead_x(face.0, face.2, pad, icon);
            let tint = match tab.color.filter(|_| !self.high_contrast) {
                // the tab's own colour is its icon's
                Some(c) => crate::a11y::ensure_contrast(c, fill.unwrap_or(self.skin.frame), 3.0),
                None => fg,
            };
            let square = (at, face.1, icon, face.3);
            self.draw_icon(out, face, square, tab.icon, pt::TAB_ICON, tint);
            // The title gets the pixels between its icon and the status dot
            // or close button, and is fitted by MEASURING the shaped text.
            // the close button takes its place only where it is drawn, so
            // the other tabs give that place to their titles
            let has_close = self.tab_has_close(tw) && (tab.active || hovered);
            let has_dot = tab.attention || tab.busy;
            let avail = self.title_room(tw, has_close, has_dot) as f32;
            let title = self.fit_tab_title(i, &titles, fg, avail);
            if hovered && title != tab.title {
                tip = Some((face, tab.title.clone()));
            }
            self.draw_label(out, face, face, lead, &title, fg, 0);
            if has_close {
                let close = self.tab_close_rect(face);
                self.draw_icon(out, face, close, crate::icons::CLOSE, 13.0, fg);
            }
            // dots: amber attention (a Claude waiting on you) beats busy
            if has_dot {
                let mut before = face;
                let room = self.px(if has_close { pt::CLOSE } else { -2.0 });
                before.2 -= room;
                if crate::lang::rtl() {
                    before.0 += room;
                }
                let ink = if tab.attention {
                    self.skin.warn
                } else {
                    self.skin.accent
                };
                self.draw_dot(out, before, ink);
            }
            // progress: a thin bar along the bottom edge, its track dimmed and
            // its fill at the reported percent (full-width dim = indeterminate)
            if let Some(p) = tab.progress {
                use crate::term::ProgressState::{Error, Indeterminate, Paused};
                let h = self.px(2.0).max(2);
                let (bx, bw) = (face.0 + pad, (face.2 - pad * 2).max(0));
                let by = face.1 + face.3 - h;
                let c = match p.state {
                    // the system gives the selection one ink that shows on it
                    _ if self.high_contrast => fg,
                    Paused => self.skin.warn,
                    Error => self.skin.danger,
                    _ => self.skin.accent,
                };
                push_rect(out, whole, bx, by, bw, h, c4(c, 70));
                let (fill, alpha) = match p.state {
                    Indeterminate => (bw, 140),
                    _ => ((bw as f32 * p.percent as f32 / 100.0).round() as i32, 255),
                };
                let fx = crate::lang::lead_x(bx, bw, 0, fill);
                push_rect(out, whole, fx, by, fill, h, c4(c, alpha));
            }
        }

        // Phase C2: the insertion caret for an engaged tab reorder drag.
        if let Some(x) = self.drag_tab_x {
            let (_, y, _, h) = self.tab_face(0, 0);
            push_rect(out, whole, x - 1, y, 2, h, c4(self.skin.accent, 255));
        }

        // Phase C3a: outline the pane a swap drag would drop onto. Drawn here,
        // after the grid, so the border sits on top of the pane content.
        if let Some((x, y, w, h)) = self.pane_swap_rect {
            let c = c4(self.skin.accent, 255);
            let t = 2;
            push_rect(out, whole, x, y, w, t, c);
            push_rect(out, whole, x, y + h - t, w, t, c);
            push_rect(out, whole, x, y, t, h, c);
            push_rect(out, whole, x + w - t, y, t, h, c);
        }

        // M44: hint-jump chips over link starts, after the grid like the
        // swap outline, anchored through the shaped cell geometry.
        self.draw_hint_chips(out, whole);

        if let Some((anchor, full)) = tip {
            // Phase 3: the truncated tab title feeds the one tooltip
            // system; draw_tip paints it topmost after every overlay.
            self.tip = crate::tooltip::retarget(self.tip.take(), anchor, &full, Instant::now());
        }

        // after the last tab: a new tab, and how many tabs are out of sight
        let [plus, more] = self.tab_controls(width);
        self.draw_bar_button(out, width, plus, crate::icons::PLUS, false);
        if more.2 > 0 {
            let badge = hidden_tabs_badge(self.tabs_hidden);
            let ink = if calls { self.skin.warn } else { dim };
            let seg = [Seg::plain(badge, ink)];
            let tw = self.measure(&seg, false);
            let x = more.0 as f32 + (more.2 as f32 - tw) / 2.0;
            let y = more.1 + (more.3 - self.cell_h.ceil() as i32) / 2;
            self.draw_run(&seg, false, out, whole, x, y, 1.0);
        }

        if let Some(label) = elevated_label {
            let ink = self.skin.warn;
            let tw = self.badge_w;
            let (x, _, _, _) = self.flip(self.tabs_button_rect(width), width);
            let gap = self.px(12.0);
            let left = x - tw - gap;
            // the count of hidden tabs is an empty rect while none is hidden,
            // and an empty rect seen from the other edge is not at zero
            let end = (self.tab_controls(width).into_iter())
                .filter(|r| r.2 > 0)
                .map(|r| self.flip(r, width))
                .map(|(x, _, w, _)| x + w);
            if left >= end.max().unwrap_or(0) + gap {
                let (_, y, _, h) = self.tabs_button_rect(width);
                let spot = self.flip((left, y, tw, h), width);
                self.draw_label(out, whole, spot, 0, label, ink, 0);
            }
        }

        // window controls, drawn by us because the OS title bar is gone
        // (M24): minimise, maximise/restore, close — close hovers red, the
        // one convention nobody should have to learn.
        let marks = [
            (crate::icons::MINIMIZE, 15.0),
            (crate::icons::MAXIMIZE, 12.0),
            (crate::icons::CLOSE, 16.0),
        ];
        for (i, (rect, (mark, size))) in self
            .window_buttons(width)
            .into_iter()
            .zip(marks)
            .enumerate()
        {
            let mut ink = text;
            if self.hover_caption == Some(i) {
                let fill = match (i, self.high_contrast) {
                    (2, false) => {
                        ink = (0xff, 0xff, 0xff);
                        CLOSE_HOVER
                    }
                    (2, true) => {
                        ink = self.skin.sel_text;
                        self.skin.sel
                    }
                    _ => self.skin.hover,
                };
                push_rect(out, whole, rect.0, rect.1, rect.2, rect.3, c4(fill, 255));
            }
            self.draw_icon(out, whole, rect, mark, size, ink);
        }

        let side = if crate::lang::rtl() {
            crate::icons::SIDEBAR_RTL
        } else {
            crate::icons::SIDEBAR
        };
        let buttons = [
            (
                self.tabs_button_rect(width),
                crate::icons::SEARCH,
                self.hover_tabs_button,
            ),
            (
                self.settings_button_rect(width),
                crate::icons::MORE,
                self.hover_gear,
            ),
            (self.side_button_rect(width), side, self.hover_side_button),
        ];
        for (rect, icon, lit) in buttons {
            self.draw_bar_button(out, width, rect, icon, lit);
        }
    }

    /// `points` in the window's pixels.
    fn px(&self, points: f32) -> i32 {
        (points * self.dpi_scale).round() as i32
    }

    /// `points` that grow with the system's text size too.
    fn em(&self, points: f32) -> i32 {
        (points * self.dpi_scale * self.system_text_scale).round() as i32
    }

    /// A button of the bar: its icon, on a soft square under the pointer and
    /// while what it opens is open.
    fn draw_bar_button(
        &mut self,
        out: &mut Vec<Vertex>,
        width: usize,
        rect: Rect,
        icon: char,
        lit: bool,
    ) {
        let on = self.side_open && rect == self.side_button_rect(width);
        if lit || on {
            let fill = if on { self.skin.sel } else { self.skin.hover };
            let r = self.px(pt::SMALL_R);
            self.rounded(out, rect, rect, r, true, c4(fill, 255));
        }
        let ink = if on {
            self.skin.sel_text
        } else {
            self.skin.text
        };
        self.draw_icon(out, rect, rect, icon, pt::ICON, ink);
    }

    /// `icon` in the middle of `rect`, `points` big whatever the text around
    /// it: every icon of a menu or a bar has one size.
    #[allow(clippy::too_many_arguments)]
    fn draw_icon(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        rect: Rect,
        icon: char,
        points: f32,
        ink: (u8, u8, u8),
    ) {
        let size = (points * self.dpi_scale * self.system_text_scale).round();
        let saved = (self.metrics, self.cell_w, self.cell_h);
        self.metrics = Metrics::new(size, size);
        self.cell_h = size;
        let x = rect.0 + (rect.2 - size as i32) / 2;
        let y = rect.1 + (rect.3 - size as i32) / 2;
        let seg = [Seg::plain(icon.to_string(), ink)];
        self.draw_run(&seg, true, out, clip, x as f32, y, 1.0);
        self.restore_panel(saved);
    }

    /// One line of text, centred in the height of `rect` and `inset` from the
    /// edge where reading starts. It is not cut: fit it first.
    #[allow(clippy::too_many_arguments)]
    fn draw_label(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        rect: Rect,
        inset: i32,
        text: &str,
        ink: (u8, u8, u8),
        style: u8,
    ) -> i32 {
        let seg = [Seg {
            text: text.into(),
            fg: ink,
            style,
        }];
        let w = self.measure(&seg, true).ceil() as i32;
        let x = crate::lang::lead_x(rect.0, rect.2, inset, w);
        let y = rect.1 + (rect.3 - self.cell_h.ceil() as i32) / 2;
        self.draw_run(&seg, true, out, clip, x as f32, y, 1.0);
        w
    }

    /// The status dot, at the far end of `rect`.
    fn draw_dot(&mut self, out: &mut Vec<Vertex>, rect: Rect, ink: (u8, u8, u8)) {
        let d = self.px(4.0).max(3) * 2 - 1;
        let x = crate::lang::trail_x(rect.0, rect.2, self.px(9.0), d);
        let y = rect.1 + (rect.3 - d) / 2;
        self.rounded(out, rect, (x, y, d, d), d / 2, true, c4(ink, 255));
    }

    /// Where the terminal's sheet is in a window this big, `side` pixels of it
    /// taken by the side panel: under the bar, a margin from the edges, or the
    /// whole window while the bar is hidden.
    pub fn sheet_rect(&self, fw: i32, fh: i32, side: i32) -> Rect {
        let x = if crate::lang::rtl() { 0 } else { side };
        if self.bar_hidden {
            return (x, 0, (fw - side).max(1), fh.max(1));
        }
        let (m, top) = (self.px(pt::MARGIN), self.tab_bar_h().round() as i32);
        // beside the panel its own padding is margin enough
        let (lead, trail) = match (side > 0, crate::lang::rtl()) {
            (false, _) => (m, m),
            (true, false) => (0, m),
            (true, true) => (m, 0),
        };
        let w = fw - side - lead - trail;
        (x + lead, top, w.max(1), (fh - top - m).max(1))
    }

    /// The window's frame around the terminal: everything outside `sheet`,
    /// and the sheet's corners. Drawn over the panes' ground, which is the
    /// colour the frame was cleared to. With transparency on that ground is
    /// what shows the desktop, so this is also what keeps the rest solid.
    pub fn draw_frame(&mut self, out: &mut Vec<Vertex>, fw: i32, fh: i32, sheet: Rect) {
        if self.bar_hidden {
            return;
        }
        let whole = (0, 0, fw, fh);
        let (x, y, w, h) = sheet;
        let color = c4(self.skin.frame, 255);
        for strip in [
            (0, 0, fw, y),
            (0, y + h, fw, fh - y - h),
            (0, y, x, h),
            (x + w, y, fw - x - w, h),
        ] {
            push_rect(out, whole, strip.0, strip.1, strip.2, strip.3, color);
        }
        let r = self.card_r().min(w / 2).min(h / 2);
        let d = 2 * r.max(0) as u32;
        if let Some(e) = (d > 0).then(|| self.atlas.drawn(NOTCH, d, d)).flatten() {
            let (um, vm) = ((e.u0 + e.u1) / 2.0, (e.v0 + e.v1) / 2.0);
            let side = r as f32;
            for (cx, u0, u1) in [(x, e.u0, um), (x + w - r, um, e.u1)] {
                for (cy, v0, v1) in [(y, e.v0, vm), (y + h - r, vm, e.v1)] {
                    let (cx, cy) = (cx as f32, cy as f32);
                    push_quad(
                        out, whole, cx, cy, side, side, e.layer, u0, v0, u1, v1, color,
                    );
                }
            }
        }
        if self.high_contrast {
            // the system gives both the same colour: a line between them
            let line = c4(self.skin.line, 255);
            push_rect(out, whole, x, y, w, 1, line);
            push_rect(out, whole, x, y + h - 1, w, 1, line);
            push_rect(out, whole, x, y, 1, h, line);
            push_rect(out, whole, x + w - 1, y, 1, h, line);
        }
    }

    /// Width of one caption button. Windows uses 46dip; match it so the
    /// controls feel native even though we draw them.
    pub fn caption_btn_w(&self) -> i32 {
        self.px(46.0 * self.system_text_scale.max(1.0))
    }

    /// The bar is laid out left to right, and read right to left in Arabic:
    /// the same rect seen from the other edge. Its own inverse.
    fn flip(&self, (x, y, w, h): Rect, width: usize) -> Rect {
        if crate::lang::rtl() {
            (width as i32 - x - w, y, w, h)
        } else {
            (x, y, w, h)
        }
    }

    /// A square button of the bar whose near edge is `x` from its start.
    fn bar_button(&self, x: i32, width: usize) -> Rect {
        let (w, h) = (self.bar_button_w(), self.tab_h());
        let oy = self.tab_bar_h().round() as i32;
        self.flip((x, (oy - h) / 2, w, h), width)
    }

    fn bar_button_w(&self) -> i32 {
        self.px(pt::BUTTON * self.system_text_scale.max(1.0))
    }

    /// The height of a tab and of the bar's buttons.
    fn tab_h(&self) -> i32 {
        let line = (self.ui_cell_h() + 8.0 * self.dpi_scale) as i32;
        self.px(pt::TAB_H).max(line)
    }

    /// New tab, and the list of all tabs. The second is there only while some
    /// tab is out of sight. Both follow the last tab `draw_chrome` drew, so
    /// hits and drawing agree.
    pub fn tab_controls(&self, width: usize) -> [Rect; 2] {
        let start = self.tabs_end.max(self.tabs_x0(width));
        let plus = self.bar_button(start, width);
        let more = if self.tabs_hidden > 0 {
            self.bar_button(start + self.bar_button_w(), width)
        } else {
            (0, 0, 0, 0)
        };
        [plus, more]
    }

    pub fn tab_control_hit(&self, width: usize, px: f64, py: f64) -> Option<usize> {
        if self.bar_hidden {
            return None;
        }
        crate::chrome::rect_at(&self.tab_controls(width), px, py)
    }

    /// Where the shown tabs end, from the bar's start.
    fn end_of_tabs(&self, width: usize, shown: &[(usize, i32, i32)]) -> i32 {
        shown.last().map_or(0, |&(_, x, w)| {
            let (x, _, w, _) = self.flip((x, 0, w, 0), width);
            x + w
        })
    }

    /// The longest prefix of `title` (with "…" when cut) whose shaped width
    /// fits `avail` pixels. Measured, not counted, so it holds for any font.
    ///
    /// The cut is on a grapheme boundary: a tashkeel or other combining mark
    /// stays with its letter, or the whole cluster is dropped. The result is
    /// cached by `(title, avail)` so a still frame does not walk prefixes
    /// back into the shaped-run cache. The search itself is binary over
    /// those clusters.
    fn fit_title(&mut self, title: &str, fg: (u8, u8, u8), avail: f32) -> String {
        let key = (title.to_string(), avail.to_bits());
        if let Some(hit) = self.title_fit.get(&key) {
            return hit.clone();
        }
        let fitted = self.fit_title_uncached(title, fg, avail);
        self.keep_fit(key, &fitted);
        fitted
    }

    /// A tab can hold two entries, and a wide screen shows some seventy tabs:
    /// fewer places than that would empty the cache on every draw.
    fn keep_fit(&mut self, key: (String, u32), fitted: &str) {
        if self.title_fit.len() >= 256 {
            self.title_fit.clear();
        }
        self.title_fit.insert(key, fitted.to_string());
    }

    /// A tab's title in `avail` pixels. A cut keeps its start, unless another
    /// tab would then read the same: `project-folder-1` and `project-folder-2`
    /// become `…folder-1` and `…folder-2`.
    fn fit_tab_title(
        &mut self,
        tab: usize,
        titles: &[&str],
        fg: (u8, u8, u8),
        avail: f32,
    ) -> String {
        let title = titles[tab];
        let cut = self.fit_title(title, fg, avail);
        // it fits, also when its own last character is an ellipsis
        if cut == title {
            return cut;
        }
        let Some(differs) = differs_after(title, cut.strip_suffix('…'), titles) else {
            return cut;
        };
        // no title holds a NUL, so this key is never a plain title's
        let key = (format!("{title}\0{differs}"), avail.to_bits());
        if let Some(hit) = self.title_fit.get(&key) {
            return hit.clone();
        }
        let chars: Vec<char> = title.chars().collect();
        let from = |start: usize| -> String { ['…'].iter().chain(&chars[start..]).collect() };
        let mut starts = cluster_ends(&chars);
        starts.retain(|&at| at <= differs);
        // the later the start, the narrower: the first one that fits
        let first = starts.partition_point(|&at| {
            self.measure(&[Seg::plain(from(at).as_str(), fg)], true) > avail
        });
        let fitted = match starts.get(first) {
            Some(&at) => from(at),
            None => self.fit_title_uncached(&from(differs), fg, avail),
        };
        self.keep_fit(key, &fitted);
        fitted
    }

    fn fit_title_uncached(&mut self, title: &str, fg: (u8, u8, u8), avail: f32) -> String {
        if title.is_empty() {
            return String::new();
        }
        if self.measure(&[Seg::plain(title, fg)], true) <= avail {
            return title.to_string();
        }
        let chars: Vec<char> = title.chars().collect();
        let ends = cluster_ends(&chars);
        // the full string already failed, so the last cluster (the whole
        // title) is not a candidate
        let last = ends.len().saturating_sub(1);
        let mut lo = 0usize;
        let mut hi = last;
        let mut best: Option<usize> = None;
        while lo < hi {
            let mid = (lo + hi) / 2;
            let k = ends[mid];
            let cut: String = chars[..k].iter().chain(std::iter::once(&'…')).collect();
            if self.measure(&[Seg::plain(cut, fg)], true) <= avail {
                best = Some(mid);
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        match best {
            Some(i) => chars[..ends[i]]
                .iter()
                .chain(std::iter::once(&'…'))
                .collect(),
            None => String::new(),
        }
    }

    /// Phase 3: the one hover tooltip, drawn topmost after every overlay.
    /// Opaque surface, window-clamped, reading-direction aligned; shows
    /// only once the pure delay decision says the hover has rested.
    pub fn draw_tip(&mut self, out: &mut Vec<Vertex>, fw: usize, fh: usize) {
        let Some(tip) = self.tip.clone() else {
            return;
        };
        if !crate::tooltip::visible(&tip, Instant::now()) {
            return;
        }
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let tip_fg = self.skin.text;
        let avail = (fw as f32 - 24.0).max(40.0);
        let shown = self.fit_title(&tip.text, tip_fg, avail);
        let segs = [Seg::plain(shown, tip_fg)];
        let tw = self.measure(&segs, true);
        let pad = 8;
        let w = tw.ceil() as i32 + pad * 2;
        let h = self.cell_h.ceil() as i32 + 10;
        let (x, y) = crate::tooltip::place(
            tip.anchor,
            (w, h),
            (fw as i32, fh as i32),
            crate::lang::rtl(),
        );
        let (fill, r) = (c4(self.skin.card, 255), self.card_r() / 2);
        let edge = c4(self.skin.line, 255);
        self.rounded(out, whole, (x - 1, y - 1, w + 2, h + 2), r + 1, true, edge);
        self.rounded(out, whole, (x, y, w, h), r, true, fill);
        let tx = crate::lang::lead_x(x, w, pad, tw.ceil() as i32);
        self.draw_run(&segs, true, out, whole, tx as f32, y + 4, 1.0);
    }

    /// M44: one chip per hint label at the first cell of what it stands for.
    /// The chips lie on the grid, so they are placed and sized by the
    /// terminal's cell, not the chrome's. The anchor comes
    /// from the shaped cell geometry the hit-test uses, so an RTL row lands on
    /// the glyph; a grid row falls back to column-exact math. Nothing is drawn
    /// while `hint_chips` is empty, so an idle frame pays nothing (M14).
    fn draw_hint_chips(&mut self, out: &mut Vec<Vertex>, whole: Rect) {
        if self.hint_chips.is_empty() {
            return;
        }
        let drawing_chrome = self.ui_text;
        self.use_ui_metrics(false);
        let chips = self.hint_chips.clone();
        for (pane, row, col, label, copies) in chips {
            // a reflowed paragraph can have put the cell in another place
            let (row, col) = self
                .flow_cells
                .get(&(pane, row, col))
                .copied()
                .filter(|&(row, _)| row != crate::scroll::PEEK_ROW)
                .unwrap_or((row, col));
            let x = self
                .cell_geometry
                .get(&(pane, row, col))
                .and_then(|g| g.first().map(|b| b.0))
                .unwrap_or(pane.0 + (col as f32 * self.cell_w).round() as i32);
            let y = pane.1 + (row as f32 * self.cell_h).round() as i32;
            // Dark letters on a filled chip, so a label stands out from the
            // text beside it. One that opens a link has the colour of links.
            let ink = self.skin.card;
            let fill = if copies {
                self.skin.text
            } else {
                self.link_ink()
            };
            let segs = [Seg::plain(label, ink)];
            let tw = self.measure(&segs, true);
            let pad = 3;
            let w = tw.ceil() as i32 + pad * 2;
            let h = self.cell_h.ceil() as i32;
            push_rect(out, whole, x, y, w, h, c4(fill, 255));
            self.draw_run(&segs, true, out, whole, (x + pad) as f32, y, 1.0);
        }
        self.use_ui_metrics(drawing_chrome);
    }

    /// The part of a tab's slot that is drawn: a gap is left to the next one.
    fn tab_face(&self, x: i32, w: i32) -> Rect {
        let (h, gap) = (self.tab_h(), self.px(pt::TAB_GAP));
        let oy = self.tab_bar_h().round() as i32;
        let x = if crate::lang::rtl() { x + gap } else { x };
        (x, (oy - h) / 2, (w - gap).max(0), h)
    }

    /// A 24 by 24 logical minimum hit target, at the tab's far end.
    fn tab_close_rect(&self, (x, y, w, h): Rect) -> Rect {
        let side = self.px(pt::CLOSE);
        let at = crate::lang::trail_x(x, w, self.px(4.0), side);
        (at, y + (h - side) / 2, side, side)
    }

    /// Too narrow for a usable close button: the keyboard still closes it.
    fn tab_has_close(&self, tw: i32) -> bool {
        tw >= self.px(pt::CLOSE * 3.0)
    }

    /// Pixels the title may take in a tab whose slot is `tw` wide. Drawing and
    /// the tab-title test both ask here, so the numbers cannot drift apart.
    fn title_room(&self, tw: i32, has_close: bool, has_dot: bool) -> i32 {
        let lead = pt::TAB_PAD + pt::TAB_ICON + pt::ICON_GAP;
        let close = if has_close {
            pt::CLOSE + 6.0
        } else {
            pt::TAB_PAD
        };
        // with no close button the dot sits in the padding at the tab's end
        let dot = match (has_dot, has_close) {
            (true, true) => 14.0,
            (true, false) => 9.0,
            _ => 0.0,
        };
        (tw - self.px(pt::TAB_GAP) - self.px(lead + close + dot)).max(0)
    }

    /// Close-button rects for each visible tab (same geometry as the draw loop).
    pub fn tab_close_rects(
        &self,
        width: usize,
        titles: &[&str],
        active: usize,
    ) -> Vec<(usize, Rect)> {
        if self.bar_hidden {
            return Vec::new();
        }
        self.tab_rects(width, titles, active)
            .into_iter()
            .filter(|&(_, _, tw)| self.tab_has_close(tw))
            .map(|(i, x, tw)| (i, self.tab_close_rect(self.tab_face(x, tw))))
            .collect()
    }

    /// Tab index whose close control contains (px, py).
    pub fn tab_close_at(
        &self,
        width: usize,
        titles: &[&str],
        active: usize,
        px: f64,
        py: f64,
    ) -> Option<usize> {
        self.tab_close_rects(width, titles, active)
            .into_iter()
            .find_map(|(i, r)| rect_hit(r, px, py).then_some(i))
    }

    /// A shared viewport for rendering and hit testing. Keep the active tab
    /// visible, then fit its neighbours without entering the controls area.
    pub fn tab_rects(
        &self,
        width: usize,
        titles: &[&str],
        active: usize,
    ) -> Vec<(usize, i32, i32)> {
        if titles.is_empty() {
            return Vec::new();
        }
        let active = active.min(titles.len() - 1);
        let x0 = self.tabs_x0(width);
        // room for the new-tab button and the count of tabs out of sight, the
        // administrator mark, then a strip to drag the window by
        let controls = self.bar_button_w() * 2 + self.px(24.0) + self.badge_w;
        let (search, _, _, _) = self.flip(self.tabs_button_rect(width), width);
        let floor = |i: usize| self.tab_floor(i == active);
        // a narrow window gives up the strip before the tab it is about
        let least = floor(active).min(search - x0 - self.bar_button_w() * 2);
        let available = (search - controls - x0).max(least).max(1);
        // which tabs fit at their narrowest, from the active one outwards
        let mut start = active;
        let mut used = floor(active).min(available);
        while start > 0 && used + floor(start - 1) <= available {
            start -= 1;
            used += floor(start);
        }
        let mut end = active + 1;
        while end < titles.len() && used + floor(end) <= available {
            used += floor(end);
            end += 1;
        }
        // then they share the bar: long ones give way first. The close
        // button of the active one is outside its share, so that its title
        // is not the shortest.
        let close = self.px(pt::CLOSE).min(available / 2);
        let wants: Vec<(i32, i32)> = (start..end)
            .map(|i| match i == active {
                true => (floor(i) - close, self.tab_width(titles[i]) - close),
                false => (floor(i), self.tab_width(titles[i])),
            })
            .collect();
        let mut x = 0;
        let mut rects = Vec::new();
        for (i, w) in (start..end).zip(share_bar(&wants, (available - close).max(1))) {
            let w = if i == active { w + close } else { w };
            rects.push((i, self.flip((x0 + x, 0, w, 0), width).0, w));
            x += w;
        }
        rects
    }

    /// minimise, maximise, close: from the middle of the bar to its far end.
    pub fn window_buttons(&self, width: usize) -> [Rect; 3] {
        let oy = self.tab_bar_h().round() as i32;
        let w = self.caption_btn_w();
        let end = width as i32;
        [3, 2, 1].map(|n| self.flip((end - n * w, 0, w, oy), width))
    }

    /// The menu button, beside the window's own.
    pub fn settings_button_rect(&self, width: usize) -> Rect {
        let x = width as i32 - 3 * self.caption_btn_w() - self.px(8.0) - self.bar_button_w();
        self.bar_button(x, width)
    }

    /// The search button, before the menu's.
    pub fn tabs_button_rect(&self, width: usize) -> Rect {
        let x = width as i32 - 3 * self.caption_btn_w() - self.px(8.0) - 2 * self.bar_button_w();
        self.bar_button(x, width)
    }

    /// The search button, hidden together with the tab bar.
    pub fn tabs_button_hit(&self, width: usize, px: f64, py: f64) -> bool {
        if self.bar_hidden {
            return false;
        }
        rect_hit(self.tabs_button_rect(width), px, py)
    }

    /// Is (px, py) on the settings-gear button? Never while the bar is
    /// hidden (the gear hides with it; Ctrl+, still opens the panel).
    pub fn settings_button_hit(&self, width: usize, px: f64, py: f64) -> bool {
        if self.bar_hidden {
            return false;
        }
        rect_hit(self.settings_button_rect(width), px, py)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_after_the_text_leave_no_gap_and_do_not_overlap() {
        for cell_w in [9.6_f32, 14.4, 14.45, 14.5, 15.0, 8.05] {
            for past in 0..200 {
                let (left, width) = cell_past_text(500, past, cell_w, false);
                assert_eq!(left + width, cell_past_text(500, past + 1, cell_w, false).0);
                let (left, _) = cell_past_text(500, past, cell_w, true);
                let next = cell_past_text(500, past + 1, cell_w, true);
                assert_eq!(next.0 + next.1, left, "{cell_w} {past}");
            }
            assert_eq!(cell_past_text(500, 0, cell_w, false).0, 500);
            let (left, width) = cell_past_text(500, 0, cell_w, true);
            assert_eq!(left + width, 500);
        }
    }

    #[test]
    fn palette_rows_fit_the_card_and_hit_the_drawn_indices() {
        for dpi in [1.0, 1.5, 2.0] {
            let r = Renderer::new(dpi, &crate::config::UserConfig::default(), 0.0);
            for (w, h) in [(400, 300), (1100, 700), (1800, 1200)] {
                for selected in [0, 7, 39] {
                    let layout = r.palette_layout(w, h, 40, selected);
                    let (x, y, cw, ch) = layout.card;
                    assert!(x >= 0 && y >= 0 && x + cw <= w as i32 && y + ch <= h as i32);
                    assert!(layout.rows.iter().any(|(index, _)| *index == selected));
                    for &(index, (rx, ry, rw, rh)) in &layout.rows {
                        assert!(
                            rh as f32 >= 22.4 * dpi * layout.text_scale,
                            "palette row must fit its UI line height"
                        );
                        assert!(rx >= x && ry >= y && rx + rw <= x + cw && ry + rh <= y + ch);
                        assert_eq!(
                            layout.row_at((rx + rw / 2) as f64, (ry + rh / 2) as f64),
                            Some(index)
                        );
                    }
                    assert!(layout.row_at((x + 2) as f64, (y + 2) as f64).is_none());
                }
            }
        }
    }

    #[test]
    fn the_palette_tabs_fill_the_title_and_leave_the_rows_alone() {
        let r = Renderer::new(1.5, &crate::config::UserConfig::default(), 0.0);
        let layout = r.palette_layout(1650, 1100, 40, 0);
        let count = crate::PALETTE_TABS.len();
        for i in 0..count {
            let (x, y, w, h) = layout.tab(i);
            let (cx, cy) = (f64::from(x + w / 2), f64::from(y + h / 2));
            let hit: Vec<_> = (0..count).filter(|&t| layout.tab_hit(t, cx, cy)).collect();
            assert_eq!(hit, [i]);
            assert!(layout.contains(cx, cy) && layout.row_at(cx, cy).is_none());
        }
    }

    #[test]
    fn settings_remain_readable_when_terminal_font_is_eight() {
        let cfg = crate::config::UserConfig {
            font_size: Some(8.0),
            ..Default::default()
        };
        let mut small = Renderer::new(1.0, &cfg, 0.0);
        let mut normal = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let layout = small.settings_layout(1100, 700, "");
        assert_eq!(layout.card, normal.settings_layout(1100, 700, "").card);
        assert!(layout.card.1 + layout.card.3 <= 700);
        let terminal_height = small.cell_h;
        small.use_ui_metrics(true);
        assert_eq!(small.metrics.font_size, crate::a11y::UI_FONT_PX);
        assert!(small.cell_h > terminal_height);
        small.use_ui_metrics(false);
        assert_eq!(small.metrics.font_size, 8.0);
        assert_eq!(small.cell_h, terminal_height);
    }

    #[test]
    fn restored_arabic_cursor_and_hit_testing_use_the_same_layout() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane = (0, 0, 500, 200);
        r.mapping_context = Some((pane, 0));
        let cells = row_cells("ابحرم", 3);
        let mut out = Vec::new();
        let cursor = r.draw_line_bidi(
            &mut out,
            pane,
            30,
            40,
            300,
            &cells,
            true,
            Some(3),
            ParagraphDir::Default,
            None,
            true,
        );
        r.finish_pane_layout(pane);
        assert!(
            cursor.is_some(),
            "restoration must not discard cursor mapping"
        );
        for ci in &cells {
            let spans = &r.cell_geometry[&(pane, 0, ci.col)];
            let (x, w, _) = spans[0];
            assert_eq!(
                r.hit_cell(pane, 0, x as f64 + w as f64 / 2.0)
                    .map(|hit| hit.0),
                Some(ci.col)
            );
        }
        r.begin_frame();
        assert!(
            r.hit_cell(pane, 0, 35.0).is_none(),
            "no stale hit map after a frame change"
        );
    }

    #[test]
    fn claude_cursor_after_arabic_uses_the_logical_end() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let cells = row_cells("ابحرم", 3);
        let cursor = r
            .draw_line_bidi(
                &mut Vec::new(),
                (0, 0, 500, 200),
                30,
                40,
                300,
                &cells,
                true,
                Some(8),
                ParagraphDir::Default,
                None,
                true,
            )
            .unwrap();
        // The paragraph is RTL, so the word sits on the right of the 300px
        // field and the cursor waits one cell to its left.
        r.mapping_context = Some(((0, 0, 500, 200), 0));
        r.draw_line_bidi(
            &mut Vec::new(),
            (0, 0, 500, 200),
            30,
            40,
            300,
            &cells,
            true,
            None,
            ParagraphDir::Default,
            None,
            true,
        );
        let right = cells
            .iter()
            .map(|c| {
                let (x, w, _) = r.cell_geometry[&((0, 0, 500, 200), 0, c.col)][0];
                x + w
            })
            .max()
            .unwrap();
        let left = cells
            .iter()
            .map(|c| r.cell_geometry[&((0, 0, 500, 200), 0, c.col)][0].0)
            .min()
            .unwrap();
        assert!(
            (right - (30 + 300)).abs() <= 2,
            "RTL word must end at the field's right edge, got {right}"
        );
        assert!(
            cursor.0 + cursor.1 <= left + 1,
            "cursor {cursor:?} must sit left of the word (x={left})"
        );
    }

    /// Typing Arabic at a shell prompt (`$ الامر`) makes the row an RTL
    /// paragraph, so the logical end — where the cursor waits — is the
    /// visual LEFT edge. The row starts at the pane edge, so mapping the
    /// cursor one cell left of the text put it outside the pane clip and
    /// it vanished. It must stay inside the pane, left of the Arabic, and
    /// the text it pushes right must still hit-test to its own columns.
    #[test]
    fn shell_cursor_after_rtl_input_stays_inside_the_pane() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane = (0, 0, 600, 120);
        let cells = row_cells("$ الامر", 0);
        let end = cells.len();
        for cursor_col in [end, end + 1] {
            r.begin_frame();
            r.mapping_context = Some((pane, 0));
            let cursor = r
                .draw_line_bidi(
                    &mut Vec::new(),
                    pane,
                    pane.0,
                    0,
                    pane.2,
                    &cells,
                    false,
                    Some(cursor_col),
                    ParagraphDir::Default,
                    None,
                    true,
                )
                .expect("a cursor past the text still maps");
            r.finish_pane_layout(pane);
            assert!(
                cursor.0 >= pane.0,
                "cursor at col {cursor_col} drawn at x={} left of the pane",
                cursor.0
            );
            let arabic_left = (2..end)
                .map(|col| r.cell_geometry[&(pane, 0, col)][0].0)
                .min()
                .unwrap();
            assert!(
                cursor.0 + cursor.1 <= arabic_left,
                "cursor {cursor:?} must sit left of the Arabic (x={arabic_left})"
            );
            for ci in &cells {
                let (x, w, _) = r.cell_geometry[&(pane, 0, ci.col)][0];
                assert_eq!(
                    r.hit_cell(pane, 0, x as f64 + w as f64 / 2.0)
                        .map(|hit| hit.0),
                    Some(ci.col)
                );
            }
        }
        // a cursor inside the text does not shift anything
        r.begin_frame();
        let inside = r.draw_line_bidi(
            &mut Vec::new(),
            pane,
            pane.0,
            0,
            pane.2,
            &cells,
            false,
            Some(3),
            ParagraphDir::Default,
            None,
            true,
        );
        assert!(inside.is_some_and(|c| c.0 >= pane.0));
    }

    /// «لا» is one glyph for two cells. Its FIRST logical letter, ل, is the
    /// right half of an RTL ligature; cosmic-text's own split gave ل the
    /// left half, so the cursor and a click landed on the wrong letter.
    #[test]
    fn lam_alef_ligature_splits_from_the_right() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane = (0, 0, 600, 120);
        let cells = row_cells("go إصلاح", 0);
        let lam = cells.iter().position(|c| c.c == 'ل').unwrap();
        let alef = lam + 1;
        assert_eq!(cells[alef].c, 'ا');
        r.mapping_context = Some((pane, 0));
        r.draw_line_bidi(
            &mut Vec::new(),
            pane,
            0,
            0,
            pane.2,
            &cells,
            false,
            None,
            ParagraphDir::Default,
            None,
            true,
        );
        r.finish_pane_layout(pane);
        let lam_x = r.cell_geometry[&(pane, 0, lam)][0].0;
        let alef_x = r.cell_geometry[&(pane, 0, alef)][0].0;
        assert!(
            lam_x > alef_x,
            "ل at {lam_x} must be right of ا at {alef_x}"
        );
        for col in [lam, alef] {
            let (x, w, _) = r.cell_geometry[&(pane, 0, col)][0];
            assert_eq!(
                r.hit_cell(pane, 0, x as f64 + w as f64 / 2.0)
                    .map(|hit| hit.0),
                Some(col)
            );
        }
    }

    /// The end cursor attaches to the LOGICALLY last cell, on the side that
    /// cell's direction grows toward. cosmic's past-the-end position reads
    /// the visually last glyph, which put the cursor on top of a letter
    /// whenever a line ended in the other direction than its paragraph.
    #[test]
    fn end_cursor_never_covers_a_letter_on_mixed_lines() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane = (0, 0, 800, 120);
        for text in [
            "السعر 45 - total",
            "עברית + عربي + English",
            "ls مع العربية",
        ] {
            let cells = row_cells(text, 0);
            let end = cells.len();
            r.begin_frame();
            r.mapping_context = Some((pane, 0));
            let (cx, cw) = r
                .draw_line_bidi(
                    &mut Vec::new(),
                    pane,
                    0,
                    0,
                    pane.2,
                    &cells,
                    false,
                    Some(end),
                    ParagraphDir::Default,
                    None,
                    true,
                )
                .expect("end cursor maps");
            r.finish_pane_layout(pane);
            assert!(cx >= pane.0, "{text}: cursor x={cx} left of the pane");
            let last = &cells[end - 1];
            let (lx, lw, _) = r.cell_geometry[&(pane, 0, last.col)][0];
            assert!(
                cx + cw <= lx + 1 || cx >= lx + lw - 1,
                "{text}: end cursor {cx}..{} covers its last letter {lx}..{}",
                cx + cw,
                lx + lw
            );
            // no letter under it either: past-end blocks narrow to the gap
            for ci in cells.iter().filter(|c| c.c != ' ') {
                let (x, w, _) = r.cell_geometry[&(pane, 0, ci.col)][0];
                assert!(
                    cx + cw <= x + 1 || cx >= x + w - 1,
                    "{text}: end cursor {cx}..{} covers {:?} at {x}..{}",
                    cx + cw,
                    ci.c,
                    x + w
                );
            }
            assert!(cw >= 2, "{text}: cursor narrowed away");
            // and it sits on the side the last letter's direction grows to
            let rtl_end = is_arabic(last.c);
            assert!(
                if rtl_end { cx < lx } else { cx >= lx + lw - 1 },
                "{text}: end cursor at {cx} on the wrong side of {lx}..{}",
                lx + lw
            );
        }
    }

    /// Some fonts draw «لا» as two glyphs: ل with the whole width and ا with
    /// none. Dropping the empty one left the ا cell with no box at all, so a
    /// cursor parked on it was not drawn and no click could reach it.
    #[test]
    fn cursor_on_the_empty_half_of_lam_alef_is_drawn() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane = (0, 0, 600, 120);
        let cells = row_cells("go إصلاح", 0);
        let lam = cells.iter().position(|c| c.c == 'ل').unwrap();
        let cursor_at = |r: &mut Renderer, col| {
            r.draw_line_bidi(
                &mut Vec::new(),
                pane,
                0,
                0,
                pane.2,
                &cells,
                false,
                Some(col),
                ParagraphDir::Default,
                None,
                true,
            )
        };
        let on_lam = cursor_at(&mut r, lam).expect("cursor on ل");
        let on_alef = cursor_at(&mut r, lam + 1).expect("cursor on ا");
        assert!(on_alef.1 > 0);
        assert!(
            on_alef.0 < on_lam.0,
            "ا at x={} must be left of ل at x={}",
            on_alef.0,
            on_lam.0
        );
    }

    /// Spaces typed after the text are trailing neutrals: UAX#9 gives them
    /// the paragraph's direction, not the last letter's. At `C:\>مرحبا` the
    /// logical end of the Arabic is its LEFT edge, so counting blanks from
    /// there drew the cursor back over the word or inside the prompt, and
    /// the next letter then appeared a word's width away from it.
    #[test]
    fn blanks_after_the_text_follow_the_paragraph_direction() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane = (0, 0, 800, 120);
        let draw = |r: &mut Renderer, cells: &[CellInfo], cursor_col: usize| {
            r.begin_frame();
            r.mapping_context = Some((pane, 0));
            let cursor = r
                .draw_line_bidi(
                    &mut Vec::new(),
                    pane,
                    0,
                    0,
                    pane.2,
                    cells,
                    false,
                    Some(cursor_col),
                    ParagraphDir::Default,
                    None,
                    true,
                )
                .expect("a cursor past the text still maps");
            r.finish_pane_layout(pane);
            let boxes: Vec<_> = cells
                .iter()
                .filter(|c| c.c != ' ')
                .map(|c| r.cell_geometry[&(pane, 0, c.col)][0])
                .collect();
            let left = boxes.iter().map(|b| b.0).min().unwrap();
            let right = boxes.iter().map(|b| b.0 + b.1).max().unwrap();
            (cursor, left, right)
        };

        // LTR paragraph ending in Arabic: blanks grow right, off the line end
        let cells = row_cells("C:\\>مرحبا", 0);
        let end = cells.len();
        for blanks in [1usize, 9] {
            let (cursor, _, right) = draw(&mut r, &cells, end + blanks);
            let want = right + (blanks as f32 * r.cell_w).round() as i32;
            assert!(
                (cursor.0 - want).abs() <= 1,
                "{blanks} blanks: cursor at x={} must be at x={want}",
                cursor.0
            );
        }
        // with no blank the cursor is the next letter's slot: the Arabic's
        // logical end, which is its left edge
        let (cursor, _, right) = draw(&mut r, &cells, end);
        assert!(
            cursor.0 < right - r.cell_w as i32,
            "end cursor at x={} left the Arabic's logical end",
            cursor.0
        );

        // RTL paragraphs, whichever way they end: blanks grow left of the
        // whole line, and the text shifts right so the cursor stays visible
        for text in ["السعر 45 - total", "$ مرحبا"] {
            let cells = row_cells(text, 0);
            let end = cells.len();
            let (cursor, left, _) = draw(&mut r, &cells, end + 3);
            assert!(
                cursor.0 >= pane.0,
                "{text}: cursor x={} left of the pane",
                cursor.0
            );
            assert!(
                cursor.0 + cursor.1 <= left + 1,
                "{text}: cursor {cursor:?} must sit left of the whole line (x={left})"
            );
        }
    }

    /// `مرحبا … hello` at a prompt: Latin typed after Arabic and one to three
    /// blanks. The cursor stays on the end of `hello`, not on the Arabic's
    /// logical end, and every blank still widens the gap before `hello`.
    /// Checked live on 4a570b7 (Nov 2026) before this test pinned it.
    #[test]
    fn latin_after_arabic_and_blanks_keeps_the_cursor_after_the_latin() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane = (0, 0, 800, 120);
        let mut last_gap = 0;
        for blanks in 1..=3usize {
            let text = format!("C:\\>مرحبا{}hello", " ".repeat(blanks));
            let cells = row_cells(&text, 0);
            let end = cells.len();
            r.begin_frame();
            r.mapping_context = Some((pane, 0));
            let cursor = r
                .draw_line_bidi(
                    &mut Vec::new(),
                    pane,
                    0,
                    0,
                    pane.2,
                    &cells,
                    false,
                    Some(end),
                    ParagraphDir::Default,
                    None,
                    true,
                )
                .expect("the end cursor maps");
            r.finish_pane_layout(pane);
            let box_of = |col: usize| r.cell_geometry[&(pane, 0, col)][0];
            let arabic_right = cells
                .iter()
                .filter(|c| is_arabic(c.c))
                .map(|c| box_of(c.col))
                .map(|b| b.0 + b.1)
                .max()
                .unwrap();
            let h = box_of(end - 5);
            let o = box_of(end - 1);
            assert!(
                (cursor.0 - (o.0 + o.1)).abs() <= 1,
                "{blanks} blanks: cursor x={} must follow hello's o (ends at {})",
                cursor.0,
                o.0 + o.1
            );
            let gap = h.0 - arabic_right;
            assert!(
                gap > last_gap,
                "{blanks} blanks: the gap before hello ({gap}) did not grow past {last_gap}"
            );
            last_gap = gap;
        }
    }

    #[test]
    fn ime_composition_covers_the_cursor_and_anchors_the_candidates() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 40, rows: 3 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, b"ab");
        let pane = (0, 0, 600, 120);
        let view = PaneView {
            rect: pane,
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: true,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let block = c4(r.fg, 170);
        let opaque_bg = c4(r.bg, 255);
        let spot = (
            (2.0 * r.cell_w).round() as i32,
            0,
            r.cell_w.round() as i32,
            r.cell_h.round() as i32,
        );

        let mut plain = Vec::new();
        r.begin_frame();
        r.draw_pane(&mut plain, &view, &t);
        assert_eq!(r.ime_spot, Some(spot), "the candidates sit at the cursor");
        assert!(plain.iter().any(|v| v.color == block));

        r.preedit = Some("日本".into());
        let mut composing = Vec::new();
        r.begin_frame();
        r.draw_pane(&mut composing, &view, &t);
        assert_eq!(r.ime_spot, Some(spot));
        assert!(
            !composing.iter().any(|v| v.color == block),
            "the cursor block gives way to the composition"
        );
        let cover = composing
            .iter()
            .filter(|v| v.color == opaque_bg)
            .map(|v| v.pos[0])
            .fold(f32::MIN, f32::max);
        assert!(
            cover >= spot.0 as f32 + 2.0 * r.cell_w - 1.0,
            "the backing reaches past both wide glyphs ({cover})"
        );
        assert!(
            composing.len() > plain.len(),
            "the composed glyphs are drawn"
        );

        // blink off: the composition still shows
        let off = PaneView {
            cursor_on: false,
            ..view
        };
        let mut blink = Vec::new();
        r.draw_pane(&mut blink, &off, &t);
        assert!(blink.iter().any(|v| v.color == opaque_bg));
    }

    /// DECTCEM (`CSI ? 25 l`) hides the cursor. Claude Code does this.
    /// The candidate window still has to sit on the cell the program is
    /// writing into, not on the origin and not on nothing.
    #[test]
    fn ime_spot_stays_on_the_real_cell_when_the_cursor_is_hidden() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 40, rows: 3 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, b"ab\x1b[?25l");
        assert!(
            !t.mode()
                .contains(alacritty_terminal::term::TermMode::SHOW_CURSOR),
            "DECTCEM cleared"
        );
        let pane = (0, 0, 600, 120);
        let view = PaneView {
            rect: pane,
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: true,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let mut out = Vec::new();
        r.begin_frame();
        r.draw_pane(&mut out, &view, &t);
        let spot = (
            (2.0 * r.cell_w).round() as i32,
            0,
            r.cell_w.round() as i32,
            r.cell_h.round() as i32,
        );
        assert_eq!(
            r.ime_spot,
            Some(spot),
            "a hidden cursor still anchors the candidates on column 2"
        );
        let block = c4(r.fg, 170);
        assert!(
            !out.iter().any(|v| v.color == block),
            "DECTCEM hides the block; the spot above is the cell, not the glyph"
        );
    }

    #[test]
    fn claude_inverse_space_cursor_stays_attached_to_arabic_input() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 40, rows: 3 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, "> ابحرم\x1b[7m \x1b[0m  \x1b[?25l".as_bytes());
        let pane = (0, 0, 600, 120);
        let view = PaneView {
            rect: pane,
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: true,
            bordered: false,
            claude: true,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        r.draw_pane(&mut Vec::new(), &view, &t);
        let inverse = r
            .cell_geometry
            .get(&(pane, 0, 7))
            .expect("Claude's inverse cursor must use the shaped cell map")[0];
        assert_eq!(inverse.0, (2.0 * r.cell_w).round() as i32);
        for col in 2..7 {
            assert!(r.cell_geometry[&(pane, 0, col)][0].0 >= inverse.0 + inverse.1);
        }
    }

    /// A Hebrew word takes the BiDi path like Arabic: its first letter is
    /// drawn rightmost, and the Latin after it stays to its right.
    #[test]
    fn hebrew_rows_are_laid_out_right_to_left() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 40, rows: 3 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        // `C` opens an LTR paragraph, as at a cmd prompt
        p.advance(&mut t, "C:\\> שלום ab".as_bytes());
        let pane = (0, 0, 600, 120);
        let view = PaneView {
            rect: pane,
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: true,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        r.draw_pane(&mut Vec::new(), &view, &t);
        let x = |col: usize| {
            r.cell_geometry
                .get(&(pane, 0, col))
                .unwrap_or_else(|| panic!("col {col}: a Hebrew row must use the shaped cell map"))
                [0]
            .0
        };
        // ש ל ו ם sit at columns 5..=8 in logical order, `a` at 10
        assert!(
            x(5) > x(6) && x(6) > x(7) && x(7) > x(8),
            "Hebrew drawn left to right"
        );
        assert!(x(10) > x(5), "the Latin after the Hebrew moved left of it");
        assert!(x(8) > x(3), "the Hebrew moved left of the prompt");
        for c in ['ש', 'ﬠ', 'ܐ', 'ހ', 'ߊ'] {
            assert!(is_rtl(c), "{c:?} is a right-to-left letter");
            assert!(!is_arabic(c), "{c:?} must not take the Arabic font");
        }
        assert!(is_rtl('م') && !is_rtl('a') && !is_rtl('─'));
    }

    /// Draw Claude's input box holding `rows`, with the terminal's cursor at
    /// (row, column): the drawn cursor's x and the letters' cells by x.
    fn drawn_box(
        r: &mut Renderer,
        rows: &[&str],
        cursor: (usize, usize),
    ) -> (i32, Vec<Vec<usize>>, Vec<Vec<i32>>) {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let size = crate::term::TermSize { cols: 60, rows: 8 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        let rule = "─".repeat(60);
        let text = format!(
            "{rule}❯\u{a0}{}\r\n{rule}\x1b[{};{}H",
            rows.join("\r\n  "),
            cursor.0 + 2,
            cursor.1 + 1
        );
        p.advance(&mut t, text.as_bytes());
        let mut frame = crate::pane_frame::PaneFrame::new();
        frame.capture_grid(&t);
        frame.claude = true;
        crate::claude_box::learn(&mut frame);
        let pane = (0, 0, (60.0 * r.cell_w) as i32, (8.0 * r.cell_h) as i32);
        let view = PaneView {
            rect: pane,
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: true,
            bordered: false,
            claude: true,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        r.draw_pane_with_selection(&mut Vec::new(), &view, &frame, None);
        let (mut cols, mut xs) = (Vec::new(), Vec::new());
        for row in 1..=rows.len() {
            let mut boxes: Vec<(i32, usize)> = crate::claude_box::row_cells(&frame, row)[2..]
                .iter()
                .filter(|c| c.c != ' ')
                .map(|c| (r.cell_geometry[&(pane, row, c.col)][0].0, c.col))
                .collect();
            boxes.sort_unstable();
            cols.push(boxes.iter().map(|b| b.1).collect());
            xs.push(boxes.iter().map(|b| b.0).collect());
        }
        (r.ime_spot.unwrap().0, cols, xs)
    }

    /// Rows as Claude Code 2.1.358 sent them for a sentence that wraps: at
    /// its end, one letter back, and at the start of the second row.
    #[test]
    fn the_cursor_of_a_wrapped_arabic_draft_stands_at_its_place_in_the_text() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let first = "عبرم يف دحاو رطس نم رثكأ ىلع دتمي ادج ليوط يبرع صن اذه";
        let second = "رشؤملا ىرن ىتح لاخدإلا";
        let at_end = format!(" {second}");
        let (cursor, _, xs) = drawn_box(&mut r, &[first, &at_end], (1, 24));
        assert!(
            cursor < xs[1][0],
            "at the end the cursor is left of the last letter: {cursor} {xs:?}"
        );
        let (cursor, _, xs) = drawn_box(&mut r, &[first, second], (1, 23));
        assert!(cursor < xs[1][1], "on the last letter: {cursor} {xs:?}");
        let (cursor, _, xs) = drawn_box(&mut r, &[first, second], (1, 2));
        assert!(
            cursor >= xs[1][xs[1].len() - 2],
            "on the first letter, at the right: {cursor} {xs:?}"
        );
        // both rows start from the same edge, wherever the caret is
        assert!(xs[1][0] < (4.0 * r.cell_w) as i32, "{xs:?}");
    }

    /// Claude sends the row as it should look, so the letters have to come
    /// out in the order of their columns.
    #[test]
    fn a_draft_that_starts_in_english_is_drawn_in_the_order_claude_sent() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for (row, caret) in [
            (
                "Bayan رثكأ ىلع دتمي )اليوط اصن( اهيف بتكت ةيبرع ةيفرط وه",
                58,
            ),
            ("Bayan اليوط اصن( اهيف", 23),
            ("test (صن) رطس 12 )معن( ةملك", 29),
        ] {
            let (_, cols, xs) = drawn_box(&mut r, &[row], (0, caret));
            assert!(cols[0].is_sorted(), "{row}: {cols:?} {xs:?}");
        }
    }

    #[test]
    fn claude_prompt_cursor_uses_logical_offset_with_a_nonbreaking_separator() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        // Captured from the live Claude input: visual cells include a
        // leading cursor placeholder, but CSI positions the cursor by its
        // logical offset from column 2, not by the visual cell's column.
        let cells = row_cells(">  رشؤملاو ةيبرعلا رابتخا", 0);
        assert_eq!(
            cells[24].c, 'ا',
            "fixture must match the live visual cell under CSI's cursor"
        );
        let cursor = r
            .draw_line_tui(
                &mut Vec::new(),
                (0, 0, 900, 120),
                0,
                40,
                &cells,
                true,
                false,
                Some(24),
                ParagraphDir::Default,
                None,
            )
            .unwrap();
        assert!(
            cursor.0 <= (3.0 * r.cell_w).round() as i32,
            "end cursor must be at the left edge of Arabic, got {cursor:?}"
        );
        let home = r
            .draw_line_tui(
                &mut Vec::new(),
                (0, 0, 900, 120),
                0,
                40,
                &cells,
                true,
                false,
                Some(2),
                ParagraphDir::Default,
                None,
            )
            .unwrap();
        assert!(
            home.0 > cursor.0,
            "Home must reach the logical start on the right"
        );
    }

    #[test]
    fn hidden_terminal_cursor_is_not_drawn_over_an_apps_own_cursor() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 30, rows: 3 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, b"\x1b[?25lclaude");
        let view = PaneView {
            rect: (0, 0, 500, 120),
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: true,
            bordered: false,
            claude: true,
            claude_from: None,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let mut out = Vec::new();
        r.draw_pane(&mut out, &view, &t);
        assert!(!out.iter().any(|v| v.color == c4(r.fg, 170)));
    }

    fn row_cells(text: &str, start: usize) -> Vec<CellInfo> {
        text.chars()
            .enumerate()
            .map(|(i, c)| CellInfo {
                col: start + i,
                w: 1,
                c,
                zw: None,
                fg: FG,
                bg: BG,
                style: 0,
                ul: FG,
            })
            .collect()
    }

    #[test]
    fn tui_fields_respect_pane_edges_and_leave_vertical_room_for_marks() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let clip = (100, 20, 90, 150);
        let cells = row_cells("مَرْحَبًا بالعالم", 6);
        let mut out = Vec::new();
        r.draw_line_tui(
            &mut out,
            clip,
            100,
            40,
            &cells,
            false,
            false,
            None,
            ParagraphDir::Default,
            None,
        );
        assert!(!out.is_empty());
        assert!(out.iter().all(|v| v.pos[0] >= 100.0
            && v.pos[0] <= 190.0
            && v.pos[1] >= 20.0
            && v.pos[1] <= 170.0));
    }

    #[test]
    fn prose_with_double_spaces_is_not_classified_as_tui() {
        assert!(!is_tui_row(&row_cells("مرحبا بالعالم  هذا نثر عربي", 0)));
        assert!(is_tui_row(&row_cells("│ مرحبا بالعالم │", 0)));
        assert!(is_tui_row(&row_cells("مرحبا   STATUS", 0)));
    }

    #[test]
    fn claude_visual_arabic_field_renders_like_its_logical_text() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let cells = row_cells("ابحرم", 2);
        let logical = row_cells("مرحبا", 2);
        let clip = (0, 0, 500, 200);
        let left = (2.0 * r.cell_w).round() as i32;
        let width = (7.0 * r.cell_w).round() as i32 - left;
        let mut actual = Vec::new();
        r.draw_line_tui(
            &mut actual,
            clip,
            0,
            40,
            &cells,
            true,
            false,
            None,
            ParagraphDir::Default,
            None,
        );
        let mut expected = Vec::new();
        r.draw_line_bidi(
            &mut expected,
            (left, 0, width, 200),
            left,
            40,
            width,
            &logical,
            false,
            None,
            ParagraphDir::Default,
            None,
            false,
        );
        assert!(!actual.is_empty());
        let geometry = |out: Vec<Vertex>| {
            out.into_iter()
                .map(|v| (v.pos, v.uv, v.color, v.layer))
                .collect::<Vec<_>>()
        };
        assert_eq!(geometry(actual), geometry(expected));
    }

    /// An Arabic line that ends in a Latin word starts with that word in
    /// Claude's visual order. Reading the direction there made the row LTR
    /// and drew the sentence backwards. The rows are what Claude Code
    /// 2.1.358 sent for these texts, its caret cell first.
    #[test]
    fn claude_arabic_ending_in_latin_keeps_claudes_own_order() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let size = crate::term::TermSize { cols: 40, rows: 3 };
        let pane = (0, 0, 800, 120);
        for sent in [
            "❯\u{a0} test 123 ابحرم",
            "❯\u{a0} test ابحرم 123",
            "❯\u{a0} 123 ابحرم",
            "❯\u{a0} 45 مث test بتكا",
            "❯\u{a0}test 123 ابحرمو الهاو ab",
            "● test ملاعلاب ابحرم",
        ] {
            let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let mut p: Processor = Processor::new();
            p.advance(&mut t, sent.as_bytes());
            // Claude's caret, on the last cell of the first two rows
            p.advance(&mut t, b"\x1b[17G");
            let view = PaneView {
                rect: pane,
                focused: true,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: true,
                bordered: false,
                claude: true,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            r.draw_pane(&mut Vec::new(), &view, &t);
            // and none of it left of the field, where the clip hides it
            let left = (2.0 * r.cell_w).round() as i32;
            for (i, c) in sent.chars().enumerate().skip(2) {
                let x = r.cell_geometry[&(pane, 0, i)][0].0;
                assert!(x >= left, "{sent:?} hides {c:?} at {x}");
            }
            // words are drawn in the order Claude sent them, left to right
            let words: Vec<i32> = sent
                .chars()
                .collect::<Vec<_>>()
                .iter()
                .enumerate()
                .filter(|(i, c)| {
                    **c != ' '
                        && (*i == 0 || matches!(sent.chars().nth(i - 1), Some(' ' | '\u{a0}')))
                })
                .skip(1)
                .map(|(i, _)| {
                    let (x, w, _) = r.cell_geometry[&(pane, 0, i)][0];
                    x + w / 2
                })
                .collect();
            assert!(words.len() >= 2, "{sent:?}");
            assert!(words.is_sorted(), "{sent:?} drew its words at {words:?}");
        }
    }

    /// A table left on the screen after Claude, or printed by any program:
    /// an Arabic cell that starts with a number has it on the right, also
    /// when the first cell of the row is English.
    #[test]
    fn a_box_cell_has_a_direction_of_its_own() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let size = crate::term::TermSize { cols: 60, rows: 3 };
        let pane = (0, 0, 1200, 120);
        let row = "│ D │ 256 سطرا │";
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, row.as_bytes());
        let mut digit_right_of_word = |line_dir: &[ParagraphDir]| {
            let view = PaneView {
                rect: pane,
                focused: true,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: true,
                bordered: false,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir,
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            r.draw_pane(&mut Vec::new(), &view, &t);
            let x = |col: usize| r.cell_geometry[&(pane, 0, col)][0].0;
            x(6) > x(10)
        };
        assert!(digit_right_of_word(&[]));
        assert!(!digit_right_of_word(&[ParagraphDir::Ltr; 3]));
    }

    /// A header Claude mirrored: its inner border is drawn under the one of
    /// the rows around it, and each letter is still found by its grid column.
    #[test]
    fn a_mirrored_claude_table_row_is_drawn_in_its_columns() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let size = crate::term::TermSize { cols: 60, rows: 3 };
        let pane = (0, 0, 1200, 120);
        let sent = "  │             فصولا             │ ةادألا │";
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, sent.as_bytes());
        let view = PaneView {
            rect: pane,
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: true,
            bordered: false,
            claude: true,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        r.draw_pane(&mut Vec::new(), &view, &t);
        let x = |col: usize| r.cell_geometry[&(pane, 0, col)][0].0;
        let at = |col: usize| (col as f32 * r.cell_w).round() as i32;
        let borders: Vec<usize> = (sent.chars().enumerate())
            .filter(|(_, c)| *c == '│')
            .map(|(i, _)| i)
            .collect();
        assert_eq!(borders, [2, 34, 43]);
        assert_eq!(x(2), at(2));
        assert_eq!(x(34), at(11), "the inner border goes back to its column");
        assert_eq!(x(43), at(43));
        // the first header word is left of that border, the second right
        for col in 36..42 {
            assert!(x(col) > at(2) && x(col) < at(11), "column {col}");
        }
        for col in 16..21 {
            assert!(x(col) > at(11) && x(col) < at(43), "column {col}");
        }
    }

    /// Marks take no column of their own, whichever side of the text the
    /// padding ends up on.
    #[test]
    fn a_table_row_with_marks_keeps_its_last_border() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        for logical in [
            "│ A    │ قديم عند الهدوء │ 256 سطرًا لكل قفل │",
            "│ C    │ قديم عند الهدوء │ سطرًا لكل قفل     │",
            "│ C    │ قديم عند الهدوء │ سطرا لكل قفل     │",
            "│ D    │ قديم جدًا        │ 256 سطرا لكل قفل │",
        ] {
            let clusters = |s: &str| {
                let mut v: Vec<String> = Vec::new();
                for c in s.chars() {
                    match v.last_mut() {
                        Some(l) if crate::bidi::is_combining(c) => l.push(c),
                        _ => v.push(c.to_string()),
                    }
                }
                v
            };
            let info = unicode_bidi::BidiInfo::new(logical, None);
            let para = &info.paragraphs[0];
            let (levels, runs) = info.visual_runs(para, para.range.clone());
            let sent: String = runs
                .into_iter()
                .flat_map(|run| {
                    let mut c = clusters(&logical[run.clone()]);
                    if levels[run.start].is_rtl() {
                        c.reverse();
                    }
                    c
                })
                .collect();
            let size = crate::term::TermSize { cols: 60, rows: 3 };
            let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let mut p: Processor = Processor::new();
            p.advance(&mut t, sent.as_bytes());
            let view = PaneView {
                rect: (0, 0, 1200, 120),
                focused: true,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: true,
                bordered: false,
                claude: true,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            r.draw_pane(&mut Vec::new(), &view, &t);
            let last = clusters(&sent).len() - 1;
            let x = r.cell_geometry[&((0, 0, 1200, 120), 0, last)][0].0;
            assert_eq!(x, (last as f32 * r.cell_w).round() as i32, "{logical}");
        }
    }

    #[test]
    fn close_guard_buttons_stay_inside_and_hit_the_drawn_regions() {
        use crate::keep::Answer;
        for scale in [1.0, 1.5, 2.0] {
            let mut r = Renderer::new(scale, &crate::config::UserConfig::default(), 0.0);
            for (fw, fh) in [(300, 400), (800, 600), (1600, 900)] {
                let lay = r.close_guard_layout(fw, fh, false);
                let (x, y, w, h) = lay.card;
                assert!(x >= 0 && y >= 0 && x + w <= fw as i32 && y + h <= fh as i32);
                for (rect, confirm) in [(lay.keep, Answer::Cancel), (lay.close, Answer::Stop)] {
                    let (bx, by, bw, bh) = rect;
                    assert!(bx >= x && by >= y && bw > 0 && bh >= 44);
                    assert!(bx + bw <= x + w && by + bh <= y + h);
                    assert_eq!(
                        lay.hit((bx + bw / 2) as f64, (by + bh / 2) as f64),
                        Some(confirm)
                    );
                }
                // Arabic: the first answer is the one on the right, or on top
                // where the window has no room for a row
                let (stop, stay) = (lay.close, lay.keep);
                assert!(stay.0 + stay.2 <= stop.0 || stop.1 + stop.3 <= stay.1);
                assert!(lay.text.1 + lay.text.3 <= lay.keep.1);
                assert_eq!(lay.hit(0.0, 0.0), None);
            }
        }
    }

    /// The card that can keep the programs: three buttons that never touch,
    /// and labels whole in every language, in a row or stacked.
    #[test]
    fn theme_names_are_arabic_only_in_the_arabic_interface() {
        let before = crate::lang::get();
        for lang in crate::lang::Lang::ALL {
            crate::lang::set(lang);
            for t in THEMES {
                let arabic = t.label().chars().any(crate::bidi::is_rtl_script);
                assert!(!arabic || lang.id() == "ar", "{}: {}", lang.id(), t.label());
            }
        }
        crate::lang::set(before);
    }

    #[test]
    fn the_keep_card_shows_every_label_whole_in_every_language() {
        use crate::keep::Answer;
        use crate::lang::{set, Lang};
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for lang in Lang::ALL {
            set(lang);
            r.language_changed();
            for (fw, fh) in [(420, 420), (1100, 700)] {
                let lay = r.close_guard_layout(fw, fh, true);
                let (x, y, w, h) = lay.card;
                assert!(x >= 0 && y >= 0 && x + w <= fw as i32 && y + h <= fh as i32);
                let buttons = [
                    (lay.run, Answer::Keep),
                    (lay.close, Answer::Stop),
                    (lay.keep, Answer::Cancel),
                ];
                for (i, (rect, answer)) in buttons.into_iter().enumerate() {
                    let (bx, by, bw, bh) = rect;
                    assert!(bx >= x + 16 && bx + bw <= x + w - 16, "{lang:?}");
                    assert!(by >= lay.text.1 + lay.text.3 && by + bh <= y + h);
                    let middle = ((bx + bw / 2) as f64, (by + bh / 2) as f64);
                    assert_eq!(lay.hit(middle.0, middle.1), Some(answer));
                    for (other, _) in &buttons[i + 1..] {
                        let apart = bx + bw < other.0 || other.0 + other.2 < bx;
                        assert!(apart || by + bh < other.1, "{lang:?} {fw}: buttons touch");
                    }
                    let label = &keep_card_labels()[i];
                    r.use_ui_metrics(true); // as the card is drawn
                    let shown = r.guard_label(label, (bw - 12) as f32);
                    r.use_ui_metrics(false);
                    assert_eq!(&shown, label, "{lang:?} {fw}");
                }
            }
        }
        set(Lang::Ar);
    }

    #[test]
    fn close_guard_truncates_long_commands_without_overflow() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let label = r.guard_label(&"أمر طويل جداً mixed-command ".repeat(100), 180.0);
        assert!(label.ends_with('…'));
        let seg = [Seg {
            text: label,
            fg: r.fg,
            style: ST_BOLD,
        }];
        assert!(r.measure(&seg, true) <= 180.0);
    }

    #[test]
    fn arabic_tui_text_does_not_move_an_anchored_status() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 80, rows: 4 };
        let mut status_x = |prefix: &str, claude: bool| {
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let bytes = format!("\x1b[?1049h\x1b[2;3H{prefix}\x1b[2;41H\x1b[31mSTATUS");
            let mut processor: Processor = Processor::new();
            processor.advance(&mut t, bytes.as_bytes());
            let view = PaneView {
                rect: (0, 0, 1000, 120),
                focused: false,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: false,
                claude,
                claude_from: None,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            let mut out = Vec::new();
            r.draw_pane(&mut out, &view, &t);
            let red = c4(r.ansi_rgb(AnsiColor::Named(NamedColor::Red)), 255);
            out.iter()
                .filter(|v| v.color == red)
                .map(|v| v.pos[0])
                .fold(f32::INFINITY, f32::min)
        };
        for claude in [false, true] {
            let expected = status_x("", claude);
            let actual = status_x("مرحبا بالعالم", claude);
            assert!(expected.is_finite() && actual.is_finite());
            assert!(
                (expected - actual).abs() <= 1.0,
                "Arabic moved the status from {expected} to {actual}, claude={claude}"
            );
        }
    }

    /// On the primary screen only Box Drawing makes a row TUI fields:
    /// prose gaps, Powerline prompts, and block-element bars stay one line.
    #[test]
    fn primary_screen_box_rows_take_the_field_path() {
        let p = |t: &str| tui_path(false, false, &row_cells(t, 0));
        assert!(p("│ 1. Trust folder (سلام abc مرحبا) │"));
        assert!(p("╭── سلام"));
        assert!(p("├── ملف.txt"));
        assert!(p("───── مرحبا"));
        assert!(!p("مرحبا بالعالم  هذا نثر"));
        assert!(!p("مرحبا   STATUS"));
        assert!(!p("\u{e0b0} C:\\سلام"));
        assert!(!p("████ تحميل"));
        for (claude, alt) in [(true, false), (false, true), (true, true)] {
            for t in [
                "│ مرحبا بالعالم │",
                "مرحبا   STATUS",
                "مرحبا بالعالم  هذا نثر",
            ] {
                let cells = row_cells(t, 0);
                assert_eq!(
                    tui_path(claude, alt, &cells),
                    is_tui_row(&cells),
                    "{t:?} claude={claude} alt={alt}"
                );
            }
        }
    }

    /// An inline TUI (Gemini CLI's dialogs) draws boxes on the primary
    /// screen. Arabic inside the box must not drag its closing border.
    #[test]
    fn primary_screen_box_border_stays_on_its_column() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 80, rows: 4 };
        let mut border_x = |prefix: &str| {
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let bytes = format!("\x1b[2;1H│ {prefix}\x1b[2;41H\x1b[31m│");
            let mut processor: Processor = Processor::new();
            processor.advance(&mut t, bytes.as_bytes());
            let view = PaneView {
                rect: (0, 0, 1000, 120),
                focused: false,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: false,
                claude: false,
                claude_from: None,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            let mut out = Vec::new();
            r.draw_pane(&mut out, &view, &t);
            let red = c4(r.ansi_rgb(AnsiColor::Named(NamedColor::Red)), 255);
            out.iter()
                .filter(|v| v.color == red)
                .map(|v| v.pos[0])
                .fold(f32::INFINITY, f32::min)
        };
        let expected = border_x("");
        let actual = border_x("1. Trust (سلام abc مرحبا)");
        assert!(expected.is_finite() && actual.is_finite());
        assert!(
            (expected - actual).abs() <= 1.0,
            "Arabic moved the border from {expected} to {actual}"
        );
    }

    /// Grid-drawn cells of a field row (borders, box glyphs) answer
    /// `hit_cell` with their own column, so a click there does not fall
    /// back to whole-line shaping and land cells away.
    #[test]
    fn primary_screen_field_rows_click_on_their_grid_cells() {
        use alacritty_terminal::{
            event::VoidListener,
            term::{Config, Term},
            vte::ansi::Processor,
        };
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 80, rows: 4 };
        let rect = (0, 0, 1000, 120);
        for (bytes, col) in [
            ("\x1b[2;1H\x1b[31m├\x1b[0m── ملف.txt", 0),
            ("\x1b[2;1H│ 1. Trust (سلام abc مرحبا)\x1b[2;41H\x1b[31m│", 40),
        ] {
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let mut processor: Processor = Processor::new();
            processor.advance(&mut t, bytes.as_bytes());
            let view = PaneView {
                rect,
                focused: false,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: false,
                claude: false,
                claude_from: None,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            r.begin_frame();
            let mut out = Vec::new();
            r.draw_pane(&mut out, &view, &t);
            let red = c4(r.ansi_rgb(AnsiColor::Named(NamedColor::Red)), 255);
            let x = out
                .iter()
                .filter(|v| v.color == red)
                .map(|v| v.pos[0])
                .fold(f32::INFINITY, f32::min);
            assert!(x.is_finite(), "{bytes:?}: no red glyph drawn");
            assert_eq!(
                r.hit_cell(rect, 1, x as f64 + 1.0).map(|h| h.0),
                Some(col),
                "{bytes:?}"
            );
        }
    }

    /// A prompt glyph after a box's left border (`│ > …`, Gemini's input)
    /// stays on its column instead of joining the Arabic field.
    #[test]
    fn boxed_prompt_glyph_stays_on_its_column() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let marker = (250, 10, 10);
        let mut cells = row_cells("│ > مرحبا      │", 0);
        cells[2].fg = marker;
        let mut out = Vec::new();
        r.draw_line_tui(
            &mut out,
            (0, 0, 1000, 120),
            100,
            40,
            &cells,
            false,
            false,
            None,
            ParagraphDir::Rtl,
            None,
        );
        let x = out
            .iter()
            .filter(|v| v.color == c4(marker, 255))
            .map(|v| v.pos[0])
            .fold(f32::INFINITY, f32::min);
        let grid = 100.0 + 2.0 * r.cell_w;
        assert!(
            x.is_finite() && (x - grid).abs() < r.cell_w,
            "prompt at {x}, its column starts at {grid}"
        );
    }

    /// A click resolves through the path the row was drawn with.
    #[test]
    fn snapshot_and_paint_agree_on_the_tui_path() {
        let texts = [
            "│ 1. Trust folder (سلام abc مرحبا) │",
            "╭── سلام",
            "├── ملف.txt",
            "───── مرحبا",
            "مرحبا بالعالم  هذا نثر",
            "مرحبا   STATUS",
            "\u{e0b0} C:\\سلام",
            "████ تحميل",
        ];
        for t in texts {
            let snaps: Vec<SnapCell> = t
                .chars()
                .enumerate()
                .map(|(i, c)| SnapCell {
                    col: i,
                    w: 1,
                    c,
                    zw: vec![],
                    fg: AnsiColor::Named(NamedColor::Foreground),
                    bg: AnsiColor::Named(NamedColor::Background),
                    flags: Flags::empty(),
                })
                .collect();
            for (claude, alt) in [(false, false), (true, false), (false, true)] {
                assert_eq!(
                    snap_tui_path(claude, alt, &snaps),
                    tui_path(claude, alt, &row_cells(t, 0)),
                    "{t:?} claude={claude} alt={alt}"
                );
            }
        }
    }

    #[test]
    fn tab_viewport_keeps_active_visible_and_clear_of_controls() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let titles = vec!["a long terminal title"; 20];
        for width in [400, 800, 1600] {
            for active in 0..titles.len() {
                let rects = r.tab_rects(width, &titles, active);
                assert!(rects.iter().any(|(i, _, _)| *i == active));
                r.tabs_hidden = titles.len() - rects.len();
                r.tabs_end = r.end_of_tabs(width, &rects);
                let search = r.tabs_button_rect(width);
                for control in r.tab_controls(width) {
                    let apart = |a: Rect, b: Rect| a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0;
                    assert!(apart(control, search), "{control:?} over {search:?}");
                    for &(_, x, w) in &rects {
                        assert!(x >= 0 && w > 0 && x + w <= width as i32);
                        assert!(control.2 == 0 || apart(control, (x, 0, w, 0)));
                    }
                }
            }
        }
    }

    #[test]
    fn the_new_tab_button_follows_the_last_tab_and_the_count_follows_it() {
        let tab = |i: usize| TabInfo {
            title: format!("tab number {i}"),
            color: None,
            busy: false,
            attention: false,
            active: i == 0,
            progress: None,
            icon: crate::icons::TERMINAL,
        };
        for lang in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
            crate::lang::set(lang);
            let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
            for count in [1, 40] {
                let tabs: Vec<_> = (0..count).map(tab).collect();
                r.draw_chrome(&mut Vec::new(), 1000, 700, &tabs, None, None);
                let titles: Vec<_> = tabs.iter().map(|t| t.title.as_str()).collect();
                let shown = r.tab_rects(1000, &titles, 0);
                let end = r.end_of_tabs(1000, &shown);
                let [plus, more] = r.tab_controls(1000);
                assert_eq!(r.flip(plus, 1000).0, end);
                let centre = |b: Rect| ((b.0 + b.2 / 2) as f64, (b.1 + b.3 / 2) as f64);
                let hit = |r: &Renderer, b| {
                    let (x, y) = centre(b);
                    r.tab_control_hit(1000, x, y)
                };
                assert_eq!(hit(&r, plus), Some(0));
                assert_eq!(
                    more.2 > 0,
                    shown.len() < count,
                    "only for tabs out of sight"
                );
                if more.2 > 0 {
                    assert_eq!(hit(&r, more), Some(1));
                }
                r.set_bar_hidden(true);
                assert_eq!(hit(&r, plus), None);
                r.set_bar_hidden(false);
            }
        }
        crate::lang::set(crate::lang::Lang::Ar);
    }

    #[test]
    fn chrome_buttons_hit_where_they_were_drawn() {
        // Drawn under UI metrics, hit-tested from event handlers under the
        // terminal's: the geometry must not depend on which is active.
        let mut r = Renderer::new(1.5, &crate::config::UserConfig::default(), 0.0);
        r.use_ui_metrics(true);
        let drawn = (r.settings_button_rect(1200), r.tab_controls(1200));
        r.use_ui_metrics(false);
        assert_eq!((r.settings_button_rect(1200), r.tab_controls(1200)), drawn);
    }

    #[test]
    fn tab_close_hits_the_drawn_control_and_misses_the_title() {
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let titles = ["shell-one", "shell-two", "shell-three"];
        let closes = r.tab_close_rects(900, &titles, 1);
        assert_eq!(closes.len(), 3, "each tab gets a close control");
        for &(i, (x, y, w, h)) in &closes {
            assert_eq!(
                r.tab_close_at(900, &titles, 1, (x + w / 2) as f64, (y + h / 2) as f64),
                Some(i)
            );
        }
        // the icon of the active tab is not the close control
        let rects = r.tab_rects(900, &titles, 1);
        let &(_, tx, tw) = rects.iter().find(|(i, _, _)| *i == 1).unwrap();
        let icon = crate::lang::lead_x(tx, tw, 20, 0);
        assert_eq!(r.tab_close_at(900, &titles, 1, icon as f64, 20.0), None);
    }

    #[test]
    fn english_counts_and_menus_open_toward_the_reading_direction() {
        use crate::lang::{set, Lang};
        assert_eq!(english_count(1, "line"), "1 line");
        assert_eq!(english_count(3, "char"), "3 chars");
        assert_eq!(english_count(0, "line"), "0 lines");
        let frame = (1000, 800);
        set(Lang::En);
        // room on the right: the menu opens right of the pointer
        assert_eq!(menu_origin((600.0, 300.0), (250, 400), frame), (600, 300));
        // no room on the right: it flips left
        assert_eq!(menu_origin((900.0, 300.0), (250, 400), frame), (650, 300));
        assert_eq!(palette_hint(0), "No results · Esc close");
        set(Lang::Ar);
        assert_eq!(menu_origin((600.0, 300.0), (250, 400), frame), (350, 300));
    }

    #[test]
    fn the_group_chip_pushes_the_tabs_along_and_hits_where_it_is_drawn() {
        const W: usize = 900;
        let titles = ["shell-one", "shell-two"];
        for lang in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
            crate::lang::set(lang);
            let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
            // read from the bar's start, whichever edge that is
            let start = |r: &Renderer, rect: Rect| r.flip(rect, W).0;
            let end = |r: &Renderer, rect: Rect| r.flip(rect, W).0 + rect.2;
            let slot = |(_, x, w): (usize, i32, i32)| (x, 0, w, 0);
            let mid = |rect: Rect| (rect.0 + rect.2 / 2) as f64;
            let first = r.tab_rects(W, &titles, 0)[0];
            let button = r.side_button_rect(W);
            assert!(start(&r, slot(first)) >= end(&r, button));
            assert!(r.side_button_hit(W, mid(button), 20.0));
            assert!(!r.side_button_hit(W, mid(slot(first)), 20.0));
            assert!(!r.group_chip_hit(W, mid(slot(first)), 20.0));
            r.set_group_chip(Some(("مجموعة 2".into(), false)));
            let chip = r.group_chip_rect(W).unwrap();
            let rects = r.tab_rects(W, &titles, 0);
            assert!(start(&r, slot(rects[0])) >= end(&r, chip));
            assert_eq!(rects.len(), 2);
            assert!(r.group_chip_hit(W, mid(chip), 20.0));
            assert!(!r.group_chip_hit(W, mid(slot(rects[0])), 20.0));
            // the close controls moved with their tabs
            for (_, close) in r.tab_close_rects(W, &titles, 0) {
                assert!(start(&r, close) > end(&r, chip));
            }
            // a hidden bar has no chip to hit
            r.set_bar_hidden(true);
            assert!(!r.group_chip_hit(W, mid(chip), 20.0));
            assert!(!r.side_button_hit(W, mid(button), 20.0));
        }
        crate::lang::set(crate::lang::Lang::Ar);
    }

    /// An image in some cells of a row must not change how the Arabic in
    /// the other cells is shaped. The grid still holds logical text, and
    /// the bidi path produces the same boxes it would without the image.
    #[test]
    fn arabic_beside_an_image_keeps_the_same_shaping() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        use base64::Engine;

        let size = crate::term::TermSize { cols: 40, rows: 4 };
        let mut with_img = Term::new(Config::default(), &size, VoidListener);
        let mut plain = Term::new(Config::default(), &size, VoidListener);
        let mut p1 = Processor::new();
        let mut p2 = Processor::new();
        let mut m1 = crate::term::SessionMeta::default();
        let mut m2 = crate::term::SessionMeta::default();
        let mut c1 = Vec::new();
        let mut c2 = Vec::new();
        let px = base64::engine::general_purpose::STANDARD.encode([255u8, 0, 0]);
        let img = format!("\x1b_Ga=T,f=24,s=1,v=1,c=2,r=1,C=1,q=2;{px}\x1b\\");
        let arabic = "\x1b[1;12Hمرحبا";
        crate::term::process_chunk(&mut p1, &mut with_img, &mut m1, &mut c1, img.as_bytes());
        crate::term::process_chunk(&mut p1, &mut with_img, &mut m1, &mut c1, arabic.as_bytes());
        crate::term::process_chunk(&mut p2, &mut plain, &mut m2, &mut c2, arabic.as_bytes());
        assert_eq!(m1.images.placement_count(), 1);

        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane = (0, 0, 800, 200);
        let view = PaneView {
            rect: pane,
            focused: true,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let boxes = |r: &mut Renderer, term: &Term<VoidListener>| {
            r.begin_frame();
            r.draw_pane(&mut Vec::new(), &view, term);
            (11..16)
                .map(|col| r.cell_geometry.get(&(pane, 0, col)).cloned())
                .collect::<Vec<_>>()
        };
        let shaped = boxes(&mut r, &with_img);
        let alone = boxes(&mut r, &plain);
        assert!(
            shaped.iter().any(|b| b.is_some()),
            "the row took the bidi path"
        );
        assert_eq!(
            shaped, alone,
            "Arabic boxes changed because an image shared the row"
        );
    }

    /// Arabic must shape to real glyphs (no .notdef) through the fallback
    /// chain — this is Bayan's reason to exist. If this fails, the renderer
    /// is drawing blank lines for Arabic output.
    #[test]
    fn arabic_shapes_to_real_glyphs() {
        let mut fs = FontSystem::new();
        fs.db_mut().load_font_data(AMIRI.to_vec());
        let metrics = Metrics::new(15.0, 21.0);
        let mut b = Buffer::new(&mut fs, metrics);
        b.set_wrap(Wrap::None);
        b.set_size(Some(500.0), Some(21.0));
        b.set_text("مرحبا بالعالم", &base_attrs(), Shaping::Advanced, None);
        b.shape_until_scroll(&mut fs, false);
        let run = b.layout_runs().next().expect("one layout run");
        assert!(!run.glyphs.is_empty(), "no glyphs laid out at all");
        let notdef = run.glyphs.iter().filter(|g| g.glyph_id == 0).count();
        assert_eq!(
            notdef, 0,
            ".notdef glyphs: Arabic fell through the fallback"
        );
        assert!(
            run.line_w > 10.0,
            "line width {} suspiciously small",
            run.line_w
        );
    }

    /// Latin text must keep working through the same path.
    #[test]
    fn latin_shapes_to_real_glyphs() {
        let mut fs = FontSystem::new();
        fs.db_mut().load_font_data(AMIRI.to_vec());
        let metrics = Metrics::new(15.0, 21.0);
        let mut b = Buffer::new(&mut fs, metrics);
        b.set_wrap(Wrap::None);
        b.set_size(Some(500.0), Some(21.0));
        b.set_text("Hello Bayan 123", &base_attrs(), Shaping::Advanced, None);
        b.shape_until_scroll(&mut fs, false);
        let run = b.layout_runs().next().expect("one layout run");
        assert_eq!(run.glyphs.iter().filter(|g| g.glyph_id == 0).count(), 0);
    }

    /// The cursor on an RTL row must map through the layout: logical char 0
    /// (rightmost visually) sits at a HIGHER x than the last logical char.
    /// This is what makes the block cursor land on the letter it edits.
    #[test]
    fn rtl_cursor_maps_through_the_layout() {
        let mut fs = FontSystem::new();
        fs.db_mut().load_font_data(AMIRI.to_vec());
        let mut b = Buffer::new(&mut fs, Metrics::new(15.0, 21.0));
        b.set_wrap(Wrap::None);
        b.set_size(Some(1_000_000.0), Some(21.0));
        let text = "مرحبا"; // 5 chars x 2 bytes
        b.set_text(text, &base_attrs(), Shaping::Advanced, Some(Align::Left));
        b.shape_until_scroll(&mut fs, false);
        let hl = |b: &Buffer, b0: usize, b1: usize| -> f32 {
            for run in b.layout_runs() {
                // 0.19: highlight is an iterator of segment rects
                if let Some((x, _)) = run
                    .highlight(
                        cosmic_text::Cursor::new(0, b0),
                        cosmic_text::Cursor::new(0, b1),
                    )
                    .next()
                {
                    return x;
                }
            }
            panic!("no highlight for byte range {b0}..{b1}");
        };
        let first = hl(&b, 0, 2); // م — visually rightmost
        let last = hl(&b, 8, 10); // ا — visually leftmost
        assert!(
            first > last,
            "RTL mapping inverted: first logical char at x={first}, last at x={last}"
        );
    }

    /// A numeric host has no strong LTR character. One Hebrew or Arabic
    /// letter in the path used to make the whole status line RTL, so
    /// `github.com` drew on the left. The status line forces paragraph LTR
    /// and isolates the path, so the host stays first.
    #[test]
    fn status_bar_shapes_ipv4_host_before_rtl_path() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let parts = crate::link::host_tooltip("https://1.2.3.4/א/github.com/ا/login");
        let line = status_line_text(&parts, 80);
        assert!(line.starts_with("https://1.2.3.4"), "{line}");
        assert!(
            line.contains('\u{2066}') && line.contains('\u{2069}'),
            "{line}"
        );
        let key = r.ensure_shaped_dir(&[Seg::plain(line.clone(), FG)], false, true);
        let buffer = &r.cache_hot[&key].buffer;
        assert_eq!(buffer.is_rtl(0), Some(false));
        let host_end = "https://1.2.3.4".len();
        let git = line.find("github.com").expect("path tail");
        let host_x = min_glyph_x(buffer, 0, host_end);
        let git_x = min_glyph_x(buffer, git, git + "github.com".len());
        assert!(
            host_x < git_x,
            "host x {host_x} is not left of github x {git_x}: {line}"
        );

        let raw = "1.2.3.4/א/github.com/ا/login";
        let raw_key = r.ensure_shaped(&[Seg::plain(raw, FG)], false);
        assert_eq!(
            r.cache_hot[&raw_key].buffer.is_rtl(0),
            Some(true),
            "auto direction should still flip a numeric host"
        );
        // The scheme is a strong LTR letter. This line has none, so only the
        // forced paragraph level keeps it LTR.
        let forced = r.ensure_shaped_dir(&[Seg::plain("א/1.2.3.4", FG)], false, true);
        assert_eq!(r.cache_hot[&forced].buffer.is_rtl(0), Some(false));
        let auto = r.ensure_shaped(&[Seg::plain("א/1.2.3.4", FG)], false);
        assert_eq!(r.cache_hot[&auto].buffer.is_rtl(0), Some(true));
    }

    fn min_glyph_x(buffer: &Buffer, start: usize, end: usize) -> f32 {
        let mut best = f32::MAX;
        for run in buffer.layout_runs() {
            for g in run.glyphs {
                if g.end > start && g.start < end {
                    best = best.min(g.x);
                }
            }
        }
        assert!(best < f32::MAX, "no glyphs in {start}..{end}");
        best
    }

    /// A click on the left of an RTL word is the last logical column, and
    /// Arabic-Indic digits stay left-to-right. This is the inverse of the
    /// cursor mapping above: the pointer has to land on the glyph it sees.
    #[test]
    fn shaped_rtl_pointer_maps_to_the_logical_column() {
        let mut fs = FontSystem::new();
        fs.db_mut().load_font_data(AMIRI.to_vec());
        let shape = |fs: &mut FontSystem, text: &str| {
            let mut b = Buffer::new(fs, Metrics::new(15.0, 21.0));
            b.set_wrap(Wrap::None);
            b.set_size(Some(1_000_000.0), Some(21.0));
            b.set_text(text, &base_attrs(), Shaping::Advanced, Some(Align::Left));
            b.shape_until_scroll(fs, false);
            let mut spans = Vec::new();
            let mut bstart = 0usize;
            for (i, ch) in text.chars().enumerate() {
                let len = ch.len_utf8();
                spans.push((bstart, bstart + len, i));
                bstart += len;
            }
            let mut glyphs = Vec::new();
            for run in b.layout_runs() {
                for g in run.glyphs.iter() {
                    glyphs.push(crate::mouse::GlyphSpan {
                        x: g.x,
                        w: g.w,
                        start: g.start,
                        end: g.end,
                        rtl: g.level.is_rtl(),
                    });
                }
            }
            crate::mouse::boxes_for_glyphs(&glyphs, 1.0, |byte| {
                crate::mouse::col_for_byte(&spans, byte)
            })
        };
        let boxes = shape(&mut fs, "مرحبا");
        assert!(!boxes.is_empty(), "Arabic shaped to no glyphs");
        let left = boxes
            .iter()
            .min_by(|a, c| a.x0.partial_cmp(&c.x0).unwrap())
            .unwrap();
        let right = boxes
            .iter()
            .max_by(|a, c| a.x1.partial_cmp(&c.x1).unwrap())
            .unwrap();
        assert_eq!(
            left.col, 4,
            "leftmost glyph should be the last logical char"
        );
        assert_eq!(
            right.col, 0,
            "rightmost glyph should be the first logical char"
        );
        assert_eq!(
            crate::mouse::column_for_click(left.x0 + 0.1, &boxes, 10.0, 5, 80, 0),
            4
        );
        assert_eq!(
            crate::mouse::column_for_click(right.x0 + 0.1, &boxes, 10.0, 5, 80, 0),
            0
        );

        // ١٧٥ is a weak LTR run. Mirroring it would hand the program ٥.
        let digits = shape(&mut fs, "١٧٥");
        assert!(!digits.is_empty());
        let dleft = digits
            .iter()
            .min_by(|a, c| a.x0.partial_cmp(&c.x0).unwrap())
            .unwrap();
        let dright = digits
            .iter()
            .max_by(|a, c| a.x1.partial_cmp(&c.x1).unwrap())
            .unwrap();
        assert_eq!(dleft.col, 0, "digit ١ stays on the left");
        assert_eq!(dright.col, 2, "digit ٥ stays on the right");
    }

    /// Claude stores visual order. After restoration the shaped string is
    /// logical, but each byte still names the grid column Claude wrote.
    #[test]
    fn claude_plan_maps_shaped_bytes_back_to_grid_columns() {
        let cells = |s: &str| -> Vec<CellInfo> {
            s.chars()
                .enumerate()
                .map(|(col, c)| CellInfo {
                    col,
                    w: 1,
                    c,
                    zw: None,
                    fg: (0, 0, 0),
                    bg: BG,
                    style: 0,
                    ul: (0, 0, 0),
                })
                .collect()
        };
        // non-Claude: the grid IS logical, byte 0 is column 0
        let logical = bidi_plan(
            &cells("مرحبا"),
            false,
            (1, 1, 1),
            None,
            ParagraphDir::Default,
            crate::config::DigitShaping::None,
        )
        .unwrap();
        assert_eq!(logical.byte_cols[0].2, 0);
        assert_eq!(logical.byte_cols.last().unwrap().2, 4);
        assert_eq!(logical.first_blank, 5);

        // Claude wrote the visual order of مرحبا, which is ابحرم.
        // Restoration yields مرحبا; its first char (م) is grid column 4
        // and its last char (ا) is grid column 0 — the left of the screen
        // once cosmic-text shapes the restored line.
        let claude = bidi_plan(
            &cells("ابحرم"),
            true,
            (1, 1, 1),
            None,
            ParagraphDir::Default,
            crate::config::DigitShaping::None,
        )
        .unwrap();
        assert_eq!(claude.segs.len(), 1);
        assert_eq!(claude.segs[0].text, "مرحبا");
        assert_eq!(claude.byte_cols[0].2, 4);
        assert_eq!(claude.byte_cols.last().unwrap().2, 0);
        assert!(claude.cursor_bytes.is_none());

        // trailing blanks are not part of the shaped run
        let mut padded = cells("مرحبا");
        padded.push(CellInfo {
            col: 5,
            w: 1,
            c: ' ',
            zw: None,
            fg: (0, 0, 0),
            bg: BG,
            style: 0,
            ul: (0, 0, 0),
        });
        let plan = bidi_plan(
            &padded,
            false,
            (1, 1, 1),
            Some(0),
            ParagraphDir::Default,
            crate::config::DigitShaping::None,
        )
        .unwrap();
        assert_eq!(plan.first_blank, 5);
        assert_eq!(plan.cursor_bytes, Some((0, "م".len())));

        // SCP's RLM sits in front of the line. Cursor bytes and the column
        // map shift by the mark; the mark itself names the first cell.
        let rtl = bidi_plan(
            &cells("مرحبا"),
            false,
            (1, 1, 1),
            Some(0),
            ParagraphDir::Rtl,
            crate::config::DigitShaping::None,
        )
        .unwrap();
        let n = '\u{200F}'.len_utf8();
        assert!(rtl.segs[0].text.starts_with('\u{200F}'));
        assert_eq!(rtl.cursor_bytes, Some((n, n + "م".len())));
        assert_eq!(rtl.byte_cols[0], (0, n, 0));
        assert_eq!(rtl.byte_cols[1].2, 0);
    }

    /// Cairo Regular, subset to Arabic, SIL OFL (`tests/fixtures/OFL-Cairo.txt`).
    /// The block-cursor test loads it itself so CI does not need the font installed.
    const CAIRO_ARABIC: &[u8] = include_bytes!("../tests/fixtures/Cairo-Arabic.ttf");

    fn box_of(r: &Renderer, pane: Rect, col: usize) -> (i32, i32) {
        if let Some(&(x, w, _)) = r.click_boxes.get(&(pane, 0, col)) {
            return (x, w);
        }
        let spans = &r.cell_geometry[&(pane, 0, col)];
        let left = spans.iter().map(|s| s.0).min().unwrap();
        let right = spans.iter().map(|s| s.0 + s.1).max().unwrap();
        (left, right - left)
    }

    fn cairo_renderer() -> Renderer {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        r.font_system.db_mut().load_font_data(CAIRO_ARABIC.to_vec());
        r.arabic_family = Some("Cairo".into());
        r
    }

    /// The advance box `draw_line_bidi` stored before ink was united with it.
    /// Rounded the same way as the cell quads: each edge, then the gap.
    fn advance_box(r: &mut Renderer, text: &str, ch: char) -> (i32, i32) {
        let b0 = text.find(ch).unwrap_or_else(|| panic!("no {ch}"));
        let b1 = b0 + ch.len_utf8();
        let key = r.ensure_shaped(&[Seg::plain(text, FG)], true);
        let mut left = i32::MAX;
        let mut right = i32::MIN;
        let buffer = &r.cache_hot[&key].buffer;
        for run in buffer.layout_runs() {
            let spans = run_spans(&run);
            for (x, w) in highlight_spans(&spans, run.text, b0, b1) {
                left = left.min(x.round() as i32);
                right = right.max((x + w).round() as i32);
            }
        }
        (left, (right - left).max(1))
    }

    fn cursor_on(r: &mut Renderer, pane: Rect, cells: &[CellInfo], col: usize) -> (i32, i32) {
        r.draw_line_bidi(
            &mut Vec::new(),
            pane,
            0,
            0,
            pane.2,
            cells,
            false,
            Some(col),
            ParagraphDir::Default,
            None,
            true,
        )
        .unwrap_or_else(|| panic!("no block on col {col}"))
    }

    /// Cairo reh joins outside its advance. The block must be that ink,
    /// which is wider than the cell box the advance path draws. On
    /// 22bc5d66 the block is the cell box, so this fails there.
    #[test]
    fn cairo_reh_block_extends_outside_its_cell() {
        let mut r = cairo_renderer();
        let pane = (0, 0, 800, 140);
        let text = "go مرحبا";
        let cells = row_cells(text, 0);
        let reh = cells.iter().position(|c| c.c == 'ر').unwrap();
        r.mapping_context = Some((pane, 0));
        let (bx, bw) = advance_box(&mut r, text, 'ر');
        let cursor = cursor_on(&mut r, pane, &cells, cells[reh].col);
        r.finish_pane_layout(pane);
        let (hx, hw) = box_of(&r, pane, cells[reh].col);
        assert_eq!(
            (hx, hw),
            cursor,
            "a click on reh must use the same box as the block"
        );
        assert!(
            cursor.0 < bx,
            "reh block x {} did not move left of the cell {bx}",
            cursor.0
        );
        let overhang = (cursor.0..bx).find(|&x| {
            r.hit_cell(pane, 0, x as f64 + 0.5).map(|hit| hit.0) == Some(cells[reh].col)
        });
        assert!(
            overhang.is_some(),
            "no point of the ink left of the cell hits reh"
        );
        assert!(
            cursor.1 >= bw + 2,
            "reh block width {} is not wider than its cell {bw}",
            cursor.1
        );
        assert!(
            cursor.0 < bx + bw / 2 && cursor.0 + cursor.1 > bx + bw / 2,
            "reh block {cursor:?} does not cover the cell center {bx}+{bw}"
        );
        assert_ne!(
            (cursor.0, cursor.1),
            (bx, bw),
            "reh block is still the cell box"
        );
    }

    /// Cairo seen is the wide join. Its ink runs past the cell on both
    /// sides; the base build's block is that cell.
    #[test]
    fn cairo_seen_block_extends_outside_its_cell() {
        let mut r = cairo_renderer();
        let pane = (0, 0, 800, 140);
        let text = "go السلام";
        let cells = row_cells(text, 0);
        let seen = cells.iter().position(|c| c.c == 'س').unwrap();
        r.mapping_context = Some((pane, 0));
        let (bx, bw) = advance_box(&mut r, text, 'س');
        let cursor = cursor_on(&mut r, pane, &cells, cells[seen].col);
        r.finish_pane_layout(pane);
        assert!(
            cursor.1 >= bw + 2,
            "seen block width {} is not wider than its cell {bw}",
            cursor.1
        );
        assert!(
            cursor.0 < bx && cursor.0 + cursor.1 > bx + bw,
            "seen block {cursor:?} does not stick out of the cell {bx}+{bw}"
        );
    }

    /// Each half of Cairo «لا» is half of one ink box, lam on the right and
    /// alef on the left. The base build's halves are the advance split, which
    /// is a different width from the ink split.
    #[test]
    fn cairo_lam_alef_halves_split_the_ink_right_to_left() {
        let mut r = cairo_renderer();
        let pane = (0, 0, 800, 140);
        let text = "go لا";
        let cells = row_cells(text, 0);
        let lam = cells.iter().position(|c| c.c == 'ل').unwrap();
        r.mapping_context = Some((pane, 0));
        let (lx, lw) = advance_box(&mut r, text, 'ل');
        let (ax, aw) = advance_box(&mut r, text, 'ا');
        let on_lam = cursor_on(&mut r, pane, &cells, cells[lam].col);
        let on_alef = cursor_on(&mut r, pane, &cells, cells[lam + 1].col);
        assert!(
            on_alef.0 + on_alef.1 <= on_lam.0 + 1,
            "ا {on_alef:?} must be the left half of ل {on_lam:?}"
        );
        assert!(
            on_lam.0 - on_alef.0 >= 4,
            "the halves are not split, ا {on_alef:?} ل {on_lam:?}"
        );
        assert!(
            (on_lam.1 - lw).abs() >= 1 || (on_alef.1 - aw).abs() >= 1 || on_lam.0 != lx,
            "lam-alef block is still the cell split ل {on_lam:?}/{lx}+{lw} ا {on_alef:?}/{ax}+{aw}"
        );
        let cell_w = r.cell_w.round() as i32;
        assert!(
            on_lam.1 + 2 < cell_w && on_alef.1 + 2 < cell_w,
            "a half is still a cell: ل {on_lam:?} ا {on_alef:?} cell {cell_w}"
        );
    }

    /// Beh's ink is a pixel narrower than its advance. The block is the
    /// union, so it still covers the cell instead of shrinking into a bar.
    #[test]
    fn cairo_beh_block_covers_its_cell() {
        let mut r = cairo_renderer();
        let pane = (0, 0, 800, 140);
        let text = "go ب";
        let cells = row_cells(text, 0);
        let beh = cells.iter().position(|c| c.c == 'ب').unwrap();
        let (bx, bw) = advance_box(&mut r, text, 'ب');
        let cursor = cursor_on(&mut r, pane, &cells, cells[beh].col);
        assert!(
            cursor.1 >= bw,
            "beh block width {} shrank under its cell {bw}",
            cursor.1
        );
        assert!(
            cursor.0 <= bx && cursor.0 + cursor.1 >= bx + bw,
            "beh block {cursor:?} does not cover its cell {bx}+{bw}"
        );
    }

    /// A mixed line shapes the Latin too. `l` and `.` have ink a few pixels
    /// wide; the block must stay at least the advance cell, or it reads as
    /// the bar cursor. Fails when the block is the ink alone.
    #[test]
    fn mixed_line_thin_latin_block_keeps_the_cell() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane = (0, 0, 900, 140);
        let text = "C:\\Users\\me.l>مرحبا";
        let cells = row_cells(text, 0);
        for ch in ['.', 'l'] {
            let col = cells.iter().position(|c| c.c == ch).unwrap();
            let (bx, bw) = advance_box(&mut r, text, ch);
            let cursor = cursor_on(&mut r, pane, &cells, cells[col].col);
            assert!(
                cursor.1 >= bw,
                "{ch:?} block width {} shrank under its cell {bw}",
                cursor.1
            );
            assert!(
                cursor.0 <= bx && cursor.0 + cursor.1 >= bx + bw,
                "{ch:?} block {cursor:?} does not cover its cell {bx}+{bw}"
            );
        }
    }

    /// «لَا» is lam, a fatha, then alef. The fatha used to hide the lam from
    /// the ligature check, so the two halves were not one ink box.
    #[test]
    fn lam_alef_with_fatha_still_splits_right_to_left() {
        let text = "لَا";
        let lam_end = "لَ".len();
        let spans = vec![
            crate::mouse::GlyphSpan {
                x: 8.0,
                w: 10.0,
                start: 0,
                end: lam_end,
                rtl: true,
            },
            crate::mouse::GlyphSpan {
                x: 0.0,
                w: 6.0,
                start: lam_end,
                end: text.len(),
                rtl: true,
            },
        ];
        let merged = merge_lam_alef(spans, text);
        assert_eq!(merged.len(), 1, "fatha kept lam and alef apart: {merged:?}");
        assert_eq!(merged[0].start, 0);
        assert_eq!(merged[0].end, text.len());
        assert!(merged[0].rtl);
    }

    /// Amiri, the bundled face, gets the same union: a thin alef does not
    /// shrink under its cell, and «لا» still splits with alef on the left.
    #[test]
    fn amiri_block_covers_the_cell_and_splits_lam_alef() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        r.font_system.db_mut().load_font_data(AMIRI.to_vec());
        r.arabic_family = Some("Amiri".into());
        let pane = (0, 0, 800, 140);
        let text = "go ا";
        let cells = row_cells(text, 0);
        let alef = cells.iter().position(|c| c.c == 'ا').unwrap();
        let (bx, bw) = advance_box(&mut r, text, 'ا');
        let cursor = cursor_on(&mut r, pane, &cells, cells[alef].col);
        assert!(
            cursor.1 >= bw,
            "Amiri alef width {} shrank under its cell {bw}",
            cursor.1
        );
        assert!(
            cursor.0 <= bx && cursor.0 + cursor.1 >= bx + bw,
            "Amiri alef {cursor:?} does not cover its cell {bx}+{bw}"
        );

        let lig = "go لا";
        let lig_cells = row_cells(lig, 0);
        let lam = lig_cells.iter().position(|c| c.c == 'ل').unwrap();
        let on_lam = cursor_on(&mut r, pane, &lig_cells, lig_cells[lam].col);
        let on_alef = cursor_on(&mut r, pane, &lig_cells, lig_cells[lam + 1].col);
        assert!(
            on_alef.0 + on_alef.1 <= on_lam.0 + 1,
            "Amiri ا {on_alef:?} must be left of ل {on_lam:?}"
        );
        assert!(
            on_lam.0 - on_alef.0 >= 4,
            "Amiri halves are not split, ا {on_alef:?} ل {on_lam:?}"
        );
    }

    /// Amiri puts tanween on the alef inside the lam's cluster, so the two
    /// byte ranges share an end. They still have to merge, or the alef block
    /// overlaps the lam. «أهلاً» and «مثلاً» are the same cluster.
    #[test]
    fn lam_alef_with_tanween_is_one_cluster() {
        let text = "abcلاً";
        assert_eq!("abc".len(), 3, "the lam cluster starts at byte 3");
        let lam_cluster = crate::mouse::GlyphSpan {
            x: 37.0,
            w: 7.0,
            start: 3,
            end: 9,
            rtl: true,
        };
        let alef_cluster = crate::mouse::GlyphSpan {
            x: 30.0,
            w: 11.0,
            start: 5,
            end: 9,
            rtl: true,
        };
        let merged = merge_lam_alef(vec![lam_cluster, alef_cluster], text);
        assert_eq!(
            merged.len(),
            1,
            "tanween kept lam and alef apart: {merged:?}"
        );
        assert_eq!(merged[0].start, 3);
        assert_eq!(merged[0].end, 9);
        assert!(merged[0].rtl);
    }

    /// The live Amiri face: «لاً» splits with alef on the left and the two
    /// blocks do not overlap.
    #[test]
    fn amiri_lam_alef_tanween_halves_do_not_overlap() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        r.font_system.db_mut().load_font_data(AMIRI.to_vec());
        r.arabic_family = Some("Amiri".into());
        let pane = (0, 0, 800, 140);
        let text = "go لاً";
        let cells = row_cells(text, 0);
        let lam = cells.iter().position(|c| c.c == 'ل').unwrap();
        let on_lam = cursor_on(&mut r, pane, &cells, cells[lam].col);
        let on_alef = cursor_on(&mut r, pane, &cells, cells[lam + 1].col);
        assert!(
            on_alef.0 < on_lam.0,
            "Amiri اً {on_alef:?} is not left of ل {on_lam:?}"
        );
        assert!(
            on_alef.0 + on_alef.1 <= on_lam.0 + 1,
            "Amiri اً {on_alef:?} overlaps ل {on_lam:?}"
        );
    }

    /// A click in the left quarter of «ك» belongs to «ك» even when «م»'s ink
    /// reaches it. The advance wins; ink is only the overhang.
    #[test]
    fn amiri_click_on_the_left_of_kaf_stays_on_kaf() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        r.font_system.db_mut().load_font_data(AMIRI.to_vec());
        r.arabic_family = Some("Amiri".into());
        let pane = (0, 0, 800, 140);
        let text = "مرحبا بكم";
        let cells = row_cells(text, 0);
        let kaf = cells.iter().position(|c| c.c == 'ك').unwrap();
        let meem = cells.iter().rposition(|c| c.c == 'م').unwrap();
        r.begin_frame();
        r.mapping_context = Some((pane, 0));
        r.draw_line_bidi(
            &mut Vec::new(),
            pane,
            0,
            0,
            pane.2,
            &cells,
            false,
            None,
            ParagraphDir::Default,
            None,
            true,
        );
        r.finish_pane_layout(pane);
        r.warm_row_ink(pane, 0);
        let (kx, kw, _) = r.cell_geometry[&(pane, 0, cells[kaf].col)][0];
        let x = kx as f64 + (kw as f64 / 8.0);
        let meem_box = r.click_boxes[&(pane, 0, cells[meem].col)];
        assert!(
            (meem_box.0 as f64) <= x && x < (meem_box.0 + meem_box.1) as f64,
            "meem ink {meem_box:?} does not cover the left quarter of kaf at {x} ({kx}+{kw})"
        );
        assert_eq!(
            r.hit_cell(pane, 0, x).map(|hit| hit.0),
            Some(cells[kaf].col),
            "the left of kaf was given to meem"
        );
    }

    /// Paint measures ink for the cursor cell and no other. The next frame
    /// reuses the box cached on the shaped line.
    #[test]
    fn ink_is_measured_only_for_the_cursor_cell() {
        let mut r = cairo_renderer();
        let pane = (0, 0, 1600, 140);
        let text = "مرحبا بالعالم مرحبا بالعالم مرحبا بالعالم";
        let cells = row_cells(text, 0);
        assert!(
            cells.len() > 8,
            "the line has to be long enough to show the old cost"
        );
        let draw = |r: &mut Renderer, col: Option<usize>| {
            r.begin_frame();
            r.mapping_context = Some((pane, 0));
            r.draw_line_bidi(
                &mut Vec::new(),
                pane,
                0,
                0,
                pane.2,
                &cells,
                false,
                col,
                ParagraphDir::Default,
                None,
                true,
            );
        };
        draw(&mut r, None);
        assert_eq!(r.ink_cells, 0, "a frame with no cursor measured ink");
        draw(&mut r, Some(cells[0].col));
        assert_eq!(
            r.ink_cells, 1,
            "a frame measured ink for cells other than the cursor"
        );
        draw(&mut r, Some(cells[0].col));
        assert_eq!(
            r.ink_cells, 0,
            "the cursor cell was measured again instead of using the shaped line"
        );
        draw(&mut r, Some(cells[4].col));
        assert_eq!(
            r.ink_cells, 1,
            "moving the cursor measured more than that cell"
        );
    }

    /// Selection (and search, which reads the same spans) draws one rect per
    /// cell. On 80e64f0 the ink box was stored next to the advance, so an
    /// Arabic line went from 78 rect-vertices to 156 and a mixed line from
    /// 114 to 228.
    #[test]
    fn selection_on_arabic_and_mixed_lines_is_one_rect_per_cell() {
        fn rects_for(text: &str) -> usize {
            use alacritty_terminal::{
                event::VoidListener,
                index::{Column, Point, Side},
                selection::{Selection, SelectionType},
                term::{Config, Term},
                vte::ansi::Processor,
            };
            let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
            let size = crate::term::TermSize { cols: 80, rows: 3 };
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let mut p: Processor = Processor::new();
            p.advance(&mut t, text.as_bytes());
            let n = text.chars().count();
            let mut sel = Selection::new(
                SelectionType::Simple,
                Point::new(alacritty_terminal::index::Line(0), Column(0)),
                Side::Left,
            );
            sel.update(
                Point::new(alacritty_terminal::index::Line(0), Column(n - 1)),
                Side::Right,
            );
            t.selection = Some(sel);
            let pane = (0, 0, 2400, 400);
            let view = PaneView {
                rect: pane,
                focused: true,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: true,
                bordered: false,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            let mut out = Vec::new();
            r.begin_frame();
            r.draw_pane(&mut out, &view, &t);
            let color = c4(SELECTION_RGBA.0, SELECTION_RGBA.1 as u8);
            let verts = out.iter().filter(|v| v.color == color).count();
            assert_eq!(verts % 6, 0, "{text}: a selection rect is 6 vertices");
            let rects = verts / 6;
            let spans: usize = r
                .cell_geometry
                .iter()
                .filter(|((p, row, col), _)| *p == pane && *row == 0 && *col < n)
                .map(|(_, spans)| spans.len())
                .sum();
            // A Latin row is a grid: it has no shaped spans and the overlay
            // draws one rect per cell anyway. An Arabic or mixed row stores
            // the spans the overlay walks, and there must be one per cell.
            if spans > 0 {
                assert_eq!(spans, n, "{text}: overlay source has one span per cell");
            }
            assert!(
                r.ink_cells <= 1,
                "{text}: painting measured ink for {} cells",
                r.ink_cells
            );
            rects
        }
        let arabic = "مرحبا بالعالم";
        let mixed = r"C:\Users\me.l>مرحبا";
        let latin = "hello world abc";
        assert_eq!(rects_for(arabic), arabic.chars().count());
        assert_eq!(rects_for(mixed), mixed.chars().count());
        assert_eq!(rects_for(latin), latin.chars().count());
    }

    /// The line classifier: Arabic rows take the BiDi path, others the grid.
    #[test]
    fn arabic_detection_ranges() {
        assert!(is_arabic('م'));
        assert!(is_arabic('ﻻ')); // presentation form
        assert!(is_arabic('\u{0870}'), "Arabic Extended-B");
        assert!(is_arabic('\u{10EC0}'), "Arabic Extended-C");
        assert!(!is_arabic('a'));
        assert!(!is_arabic('\u{e0b0}')); // powerline triangle -> grid path
        assert!(!is_arabic('─')); // box drawing -> grid path
    }
}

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
pub(crate) mod cache_tests {
    use super::*;
    use std::time::Instant;

    fn test_renderer() -> Renderer {
        Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0)
    }

    #[test]
    fn arabic_counted_nouns_agree() {
        // "3 سطراً" is wrong Arabic, and an Arabic-first terminal has no
        // excuse for it: 1 and 2 take their own forms, 3-10 the plural,
        // 11 and above the accusative singular.
        assert_eq!(arabic_lines(1), "سطراً واحداً");
        assert_eq!(arabic_lines(2), "سطرين");
        assert_eq!(arabic_lines(3), "3 أسطر");
        assert_eq!(arabic_lines(10), "10 أسطر");
        assert_eq!(arabic_lines(11), "11 سطراً");
        assert_eq!(arabic_lines(293), "293 سطراً");
        assert_eq!(arabic_chars(2), "حرفين");
        assert_eq!(arabic_chars(7), "7 أحرف");
        assert_eq!(arabic_chars(293), "293 حرفاً");
    }

    /// The family each glyph of a terminal run was drawn with, paired with
    /// whether that glyph's text is Arabic.
    fn glyph_families(r: &mut Renderer, text: &str) -> Vec<(String, bool)> {
        let key = r.ensure_shaped(&[Seg::plain(text, (255, 255, 255))], false);
        let run = r.cache_hot.get(&key).expect("shaped");
        let db = r.font_system.db();
        run.buffer
            .layout_runs()
            .flat_map(|lr| lr.glyphs.iter())
            .map(|g| {
                let fam = db
                    .face(g.font_id)
                    .and_then(|f| f.families.first().map(|(n, _)| n.clone()))
                    .unwrap_or_default();
                (fam, text[g.start..g.end].chars().any(is_arabic))
            })
            .collect()
    }

    #[test]
    fn the_arabic_font_setting_draws_terminal_arabic_and_only_arabic() {
        let cfg = crate::config::UserConfig {
            arabic_font: Some("Amiri".into()),
            ..Default::default()
        };
        let mut r = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(r.arabic_family(), Some("Amiri"));
        let glyphs = glyph_families(&mut r, "echo مرحبا");
        assert!(glyphs.iter().any(|(_, ar)| *ar), "no Arabic glyphs shaped");
        for (fam, arabic) in &glyphs {
            if *arabic {
                assert_eq!(fam, "Amiri", "Arabic drawn with {fam}");
            } else {
                assert_ne!(fam, "Amiri", "Latin text left the terminal font");
            }
        }
        // a name that is not installed is Auto, not a broken font
        let stale = crate::config::UserConfig {
            arabic_font: Some("No Such Font 123".into()),
            ..Default::default()
        };
        assert_eq!(Renderer::new(1.0, &stale, 0.0).arabic_family(), None);
    }

    /// Logical endpoints of an aligned terminal row: x of the first char,
    /// x of the last char, natural width, whether the paragraph is RTL,
    /// and how many .notdef glyphs were produced.
    fn arabic_row_shape(r: &mut Renderer, text: &str) -> (f32, f32, f32, bool, usize) {
        let key = r.ensure_shaped(&[Seg::plain(text, (255, 255, 255))], true);
        let shaped = r.cache_hot.get(&key).expect("shaped");
        let buf = &shaped.buffer;
        let hl = |b0: usize, b1: usize| -> f32 {
            for run in buf.layout_runs() {
                if let Some((x, _)) = run
                    .highlight(
                        cosmic_text::Cursor::new(0, b0),
                        cosmic_text::Cursor::new(0, b1),
                    )
                    .next()
                {
                    return x;
                }
            }
            panic!("no highlight for byte range {b0}..{b1}");
        };
        let first_len = text.chars().next().expect("text").len_utf8();
        let last_len = text.chars().next_back().expect("text").len_utf8();
        let notdef = buf
            .layout_runs()
            .flat_map(|run| run.glyphs.iter())
            .filter(|glyph| glyph.glyph_id == 0)
            .count();
        (
            hl(0, first_len),
            hl(text.len() - last_len, text.len()),
            shaped.natw,
            buf.is_rtl(0) == Some(true),
            notdef,
        )
    }

    /// A font-size reload rebuilds the renderer. The one already drawing
    /// keeps its Arabic fallback and the row it has shaped; the replacement
    /// shapes that row again at the new size, still RTL, still Amiri.
    #[test]
    fn font_size_reload_reshapes_an_arabic_row_without_changing_bidi_or_fallback() {
        let before = crate::config::UserConfig {
            font_size: Some(16.0),
            arabic_font: Some("Amiri".into()),
            bidi: Some(crate::config::BidiConfig {
                honor_bdsm: false,
                mode: crate::bidi_ctl::BidiReorder::Full,
            }),
            ..Default::default()
        };
        let before_bytes = crate::config::encode(&before).unwrap();
        let mut live = Renderer::new(1.0, &before, 0.0);
        assert_eq!(live.arabic_family(), Some("Amiri"));
        let text = "مرحبا";
        let old = arabic_row_shape(&mut live, text);
        let (old_first, old_last, old_w, old_rtl, old_notdef) = old;
        assert!(old_rtl, "مرحبا is an RTL paragraph");
        assert!(
            old_first > old_last,
            "logical start x {old_first} is not right of the logical end {old_last}"
        );
        assert_eq!(
            old_notdef, 0,
            "Arabic fell through to .notdef before the reload"
        );
        assert!(old_w > 0.0);

        let after = crate::config::UserConfig {
            font_size: Some(28.0),
            ..before.clone()
        };
        let next = crate::config::encode(&after).unwrap();
        let msg = crate::config_watch::reload_from_bytes(before, &before_bytes, &next)
            .expect("a font-size change reloads");
        let crate::config_watch::ReloadMsg::Applied {
            config,
            plan,
            deferred,
            ..
        } = msg
        else {
            panic!("font-size reload was rejected");
        };
        assert!(plan.font);
        assert!(deferred.is_empty());
        assert_eq!(config.font_size, Some(28.0));
        assert_eq!(config.arabic_font.as_deref(), Some("Amiri"));
        assert!(
            !config.honor_bdsm(),
            "the reload must not flip the BiDi policy back to the default"
        );

        // The renderer that is mid-frame is not retargeted: same fallback,
        // same shaped row.
        assert_eq!(live.arabic_family(), Some("Amiri"));
        assert_eq!(arabic_row_shape(&mut live, text), old);

        let mut replaced = Renderer::new(1.0, &config, 0.0);
        assert_eq!(replaced.arabic_family(), Some("Amiri"));
        assert!(
            replaced.cell_h > live.cell_h,
            "the replacement is built at the new size"
        );
        let (new_first, new_last, new_w, new_rtl, new_notdef) =
            arabic_row_shape(&mut replaced, text);
        assert!(new_rtl);
        assert!(
            new_first > new_last,
            "re-shaped row is still RTL: start {new_first}, end {new_last}"
        );
        assert_eq!(new_notdef, 0);
        assert!(
            new_w > old_w,
            "the row was shaped again at 28pt ({new_w}) rather than reused at 16pt ({old_w})"
        );
        let families = {
            let key = replaced.ensure_shaped(&[Seg::plain(text, (255, 255, 255))], true);
            let shaped = replaced.cache_hot.get(&key).expect("shaped");
            let db = replaced.font_system.db();
            shaped
                .buffer
                .layout_runs()
                .flat_map(|run| run.glyphs.iter())
                .map(|glyph| {
                    db.face(glyph.font_id)
                        .and_then(|face| face.families.first().map(|(name, _)| name.clone()))
                        .unwrap_or_default()
                })
                .collect::<Vec<_>>()
        };
        assert!(!families.is_empty());
        assert!(
            families.iter().all(|family| family == "Amiri"),
            "Arabic fallback changed across the reload: {families:?}"
        );
    }

    /// x of every glyph in a shaped run, relative to where it is drawn.
    fn glyph_xs(r: &mut Renderer, text: &str, align_left: bool) -> (Vec<f32>, f32) {
        let key = r.ensure_shaped(&[Seg::plain(text, (255, 255, 255))], align_left);
        let run = r.cache_hot.get(&key).expect("shaped");
        let xs = run
            .buffer
            .layout_runs()
            .flat_map(|lr| lr.glyphs.iter())
            .map(|g| g.x)
            .collect();
        (xs, run.natw)
    }

    #[test]
    fn error_detail_wraps_to_measured_width_and_preserves_line_breaks() {
        let mut r = test_renderer();
        let fg = r.fg;
        let width = r.measure(&[Seg::plain("first second", fg)], true).ceil();
        let rows = r.wrap_error_detail(
            "first second third\nFix config.json and restart Bayan\nإعداداتبيانإعداداتبيان",
            width,
        );
        assert_eq!(&rows[..2], &["first second", "third"]);
        assert_eq!(rows[2], "Fix");
        assert_eq!(
            rows[2..].join("").replace(' ', ""),
            "Fixconfig.jsonandrestartBayanإعداداتبيانإعداداتبيان"
        );
        assert!(rows
            .iter()
            .all(|row| r.measure(&[Seg::plain(*row, fg)], true) <= width));
    }

    #[test]
    fn an_all_arabic_value_is_drawn_inside_its_measured_width() {
        // the settings values («تلقائي» on the Arabic-font row) shape left-
        // aligned; an RTL paragraph shaped without it sits at the far end
        // of the 1,000,000 px buffer, which is how that row went blank
        let mut r = test_renderer();
        let (xs, natw) = glyph_xs(&mut r, "تلقائي", true);
        assert!(!xs.is_empty() && natw > 0.0);
        // half a pixel of slack: advances round to 1/64 px, so an RTL line's
        // last glyph can start a few 64ths left of zero. That draws in the
        // same pixel; the bug this guards puts it a million pixels away.
        assert!(
            xs.iter().all(|&x| (-0.5..=natw + 0.5).contains(&x)),
            "{xs:?} vs {natw}"
        );
        let (far, _) = glyph_xs(&mut r, "تلقائي", false);
        assert!(
            far.iter().all(|&x| x > 10_000.0),
            "the cause, pinned: {far:?}"
        );
    }

    #[test]
    fn font_lists_find_arabic_fonts_and_every_installed_monospace() {
        let r = test_renderer();
        let db = r.font_system.db();
        // the bundled Amiri and Kawkab Mono are always Arabic choices;
        // nonsense never is
        assert!(face_covers_arabic(db, "Amiri"));
        assert!(face_covers_arabic(db, "Kawkab Mono"));
        assert!(!face_covers_arabic(db, "No Such Font 123"));
        let arabic = r.arabic_font_choices();
        assert!(arabic.iter().any(|f| f == "Amiri"));
        assert!(arabic.iter().any(|f| f == "Kawkab Mono"));
        assert!(arabic.iter().all(|f| listable_family(f)));
        let mut sorted = arabic.clone();
        sorted.dedup();
        assert_eq!(sorted.len(), arabic.len(), "duplicates in the Arabic list");
        // the cycler: known candidates first in preference order, no
        // duplicates, the current family always present
        let mono = r.font_choices();
        assert!(mono.contains(&r.family().to_string()));
        let known: Vec<&String> = mono
            .iter()
            .filter(|f| FONT_CANDIDATES.contains(&f.as_str()))
            .collect();
        let expect: Vec<&str> = FONT_CANDIDATES
            .iter()
            .copied()
            .filter(|c| known.iter().any(|k| k == c))
            .collect();
        assert!(known.iter().map(|s| s.as_str()).eq(expect.iter().copied()));
        let mut uniq = mono.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), mono.len(), "duplicates in the font cycler");
    }

    #[test]
    fn a_script_the_interface_font_lacks_gets_its_own_font_runs() {
        let runs = |t: &str| -> Vec<(String, bool)> {
            font_runs(t, ui_family)
                .into_iter()
                .map(|(r, f)| (t[r].to_string(), f.is_some()))
                .collect()
        };
        crate::lang::set(crate::lang::Lang::En);
        // the interface font has Arabic itself: one font for a mixed label
        assert_eq!(runs("Enter تأكيد"), vec![("Enter تأكيد".into(), false)]);
        assert_eq!(runs("設定"), vec![("設定".into(), true)]);
        assert_eq!(runs("フォント (大)"), {
            vec![("フォント (".into(), true), ("大)".into(), true)]
        });
        assert_eq!(
            runs("Enter 確認"),
            vec![("Enter ".into(), false), ("確認".into(), true)]
        );
        assert!(runs("").is_empty());
        // every byte is covered exactly once
        let t = "إضافة — Build 2";
        let covered: usize = font_runs(t, ui_family).iter().map(|(r, _)| r.len()).sum();
        assert_eq!(covered, t.len());
    }

    #[test]
    fn a_short_name_is_whole_however_many_tabs_there_are() {
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let mut r = Renderer::new(scale, &crate::config::UserConfig::default(), 0.0);
            r.use_ui_metrics(true);
            let titles = ["demo"; 30];
            let rects = r.tab_rects((1200.0 * scale) as usize, &titles, 3);
            assert!(rects.len() < titles.len(), "the bar is full");
            for (i, _, w) in rects {
                let room = r.title_room(w, i == 3, false) as f32;
                let quiet = r.fit_title("demo", (0, 0, 0), room);
                assert_eq!(quiet, "demo", "cut at {scale}");
                // a dot may cost letters, never the whole name
                let room = r.title_room(w, i == 3, true) as f32;
                assert!(r.fit_title("demo", (0, 0, 0), room).chars().count() > 2);
            }
        }
    }

    #[test]
    fn a_tab_sized_for_its_title_draws_all_of_it() {
        // "Bayan" drew as "Baya" and "Desktop" as "Deskto": the title is now
        // fitted by its measured width, so a tab sized for it shows all of it
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let mut r = Renderer::new(scale, &crate::config::UserConfig::default(), 0.0);
            r.use_ui_metrics(true);
            for title in ["Bayan", "sh", "Desktop", "Admin", "projects-2026", "مشروع"] {
                let tw = r.tab_width(title);
                let has_close = r.tab_has_close(tw);
                let avail = r.title_room(tw, has_close, false) as f32;
                assert_eq!(
                    r.fit_title(title, (255, 255, 255), avail),
                    title,
                    "{title:?} cut at scale {scale} in a {tw}px tab"
                );
                // the busy-dot budget is the same helper, just tighter
                assert!(r.title_room(tw, has_close, true) <= r.title_room(tw, has_close, false));
            }
            // a title longer than its tab is cut with an ellipsis that fits
            let long = "a-very-long-directory-name-that-cannot-fit";
            let fitted = r.fit_title(long, (255, 255, 255), 120.0);
            assert!(fitted.ends_with('…') && fitted.chars().count() < long.chars().count());
            assert!(r.measure(&[Seg::plain(&fitted, (255, 255, 255))], true) <= 120.0);
            // a second fit must not walk prefixes back into the shaped cache
            let hot = r.cache_hot.len();
            assert_eq!(r.fit_title(long, (255, 255, 255), 120.0), fitted);
            assert_eq!(r.cache_hot.len(), hot, "the (title, avail) cache hit");
        }
    }

    #[test]
    fn tabs_with_the_same_start_show_where_they_differ() {
        let mut r = test_renderer();
        r.use_ui_metrics(true);
        let fg = (255, 255, 255);
        let titles = ["project-folder-1", "project-folder-2", "notes-of-the-week"];
        let room = r.measure(&[Seg::plain("project…", fg)], true);
        let shown: Vec<_> = (0..3)
            .map(|i| r.fit_tab_title(i, &titles, fg, room))
            .collect();
        assert!(
            shown[0].starts_with('…') && shown[0].ends_with("-1"),
            "{shown:?}"
        );
        assert!(
            shown[1].starts_with('…') && shown[1].ends_with("-2"),
            "{shown:?}"
        );
        assert!(
            shown[2].starts_with("no") && shown[2].ends_with('…'),
            "{shown:?}"
        );
        for title in &shown {
            assert!(r.measure(&[Seg::plain(title.as_str(), fg)], true) <= room);
        }
        // with room for all of it nothing is cut
        assert_eq!(r.fit_tab_title(0, &titles, fg, 1000.0), titles[0]);
        // nor when the name itself ends in an ellipsis
        let dots = ["Build…", "Builder"];
        assert_eq!(r.fit_tab_title(0, &dots, fg, 1000.0), dots[0]);
        // the start is the first that fits: one more letter would not
        let more = format!(
            "…{}",
            &titles[0][titles[0].len() - shown[0].chars().count()..]
        );
        assert!(
            r.measure(&[Seg::plain(more.as_str(), fg)], true) > room,
            "{more}"
        );

        // the difference is far from the end: the text goes on from it
        let far = ["shop-api-server-main", "shop-web-server-main"];
        assert_eq!(differs_after(far[0], Some("shop-"), &far), Some(5));
        // already told apart, the same name twice, and one inside the other
        assert_eq!(differs_after(far[0], Some("shop-a"), &far), None);
        assert_eq!(differs_after("same", Some("sa"), &["same", "same"]), None);
        assert_eq!(differs_after("shop", Some("sh"), &["shop", "shop-2"]), None);
        assert_eq!(
            differs_after("shop-2", Some("sh"), &["shop", "shop-2"]),
            Some(4)
        );
        // a mark is not parted from its letter
        let marked = ["بب\u{64E}ج", "بب\u{64F}ج"];
        assert_eq!(differs_after(marked[0], Some("ب"), &marked), Some(1));
    }

    #[test]
    fn a_fitted_title_does_not_split_a_combining_mark_from_its_letter() {
        let mut r = test_renderer();
        r.use_ui_metrics(true);
        // beh + fatha, then ASCII. The cut has to land on a cluster boundary.
        let title = "ب\u{064E}cdefghijklmnopqrstuvwxyz";
        let fg = (255, 255, 255);
        let chars: Vec<char> = title.chars().collect();
        let full_w = r.measure(&[Seg::plain(title, fg)], true);
        let check = |fitted: &str| {
            if fitted.is_empty() {
                return;
            }
            if let Some(prefix) = fitted.strip_suffix('…') {
                assert!(title.starts_with(prefix), "{fitted}");
                let k = prefix.chars().count();
                assert!(
                    k > 0 && !is_combining_mark(chars[k]),
                    "cut before a mark: {fitted:?}"
                );
            } else {
                assert_eq!(fitted, title);
            }
        };
        check(&r.fit_title(title, fg, full_w));
        let cut = r.fit_title(title, fg, (full_w * 0.45).max(1.0));
        assert!(cut.ends_with('…') || cut.is_empty(), "{cut}");
        check(&cut);
        assert_eq!(cluster_ends(&['ب', '\u{064E}', 'x']), vec![2, 3]);
    }

    /// The rows of a Lua script or of a plugin's command come wrapped. A row
    /// cut at the card's edge would hide what the question is about.
    #[test]
    fn what_a_card_asks_to_run_is_never_cut() {
        for width in [500, 900, 1400] {
            let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
            let row = "bayan.bind(\"ctrl+alt+g\", function() os.execute(\"x\") end)␊";
            r.draw_paste_guard(
                &mut Vec::new(),
                width,
                900,
                &PasteCard {
                    lines: 1,
                    chars: 56,
                    reason: "config.lua",
                    preview: &[row.into()],
                    heading: Some("Run this Lua script?"),
                    hint: None,
                },
            );
            let drawn: Vec<String> = (r.cache_hot.keys())
                .map(|k| k.0.iter().map(|s| s.text.as_str()).collect())
                .collect();
            assert!(drawn.iter().any(|t| t == row), "{width}: {drawn:?}");
            assert!(!drawn.iter().any(|t| t.contains('…')), "{width}");
        }
    }

    /// Trusting a folder is a choice: its sentence is read whole in every
    /// language, at the narrowest panel there is, and a click anywhere on it
    /// is a click on it.
    #[test]
    fn the_side_panels_question_is_never_cut() {
        use crate::side::{Hit, Kind, Row, Section};
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for lang in crate::lang::Lang::ALL {
            crate::lang::set(lang);
            let text = crate::lang::tr(
                "ثق بهذا المجلد واعرض تغييراته",
                "Trust this folder and show its changes",
            );
            let row = Row {
                name: text.into(),
                path: "C:\\shop".into(),
                depth: 0,
                kind: Kind::Trust,
            };
            r.wrap_side_sentence(170, &[row]);
            let lines = r.side_sentence.1.clone();
            let bare = |s: &str| s.split_whitespace().collect::<String>();
            assert_eq!(bare(&lines.concat()), bare(text), "{}", lang.id());
            r.use_ui_metrics(true);
            for line in &lines {
                assert!(r.measure(&[Seg::plain(line.as_str(), r.fg)], true) <= 150.0);
            }
            r.use_ui_metrics(false);
            let geo = r.side_geo(170, (900, 600), Section::Changes, false);
            let (x, y, _, h) = geo.row(0, 0);
            assert!(h >= lines.len() as i32 * r.ui_cell_h() as i32);
            let at = (f64::from(x + 20), f64::from(y + h - 3));
            let hit = geo.hit(Section::Changes, 1, 0, at.0, at.1);
            assert_eq!(hit, Some(Hit::Row(0)), "{}", lang.id());
        }
        crate::lang::set(crate::lang::Lang::Ar);
        r.wrap_side_sentence(170, &[]);
        assert!(r.side_sentence.1.is_empty());
    }

    #[test]
    fn the_cockpit_keeps_the_chosen_tab_in_a_short_window() {
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for (fh, n) in [(300, 20), (900, 40), (900, 3), (120, 5)] {
            let (x, y, w, h) = r.cockpit_rect(900, fh, n);
            assert!(fh < 200 || y + h <= fh as i32, "{fh} {n}: {}", y + h);
            let shown = r.cockpit_shown(fh, n);
            for sel in 0..n {
                let first = r.cockpit_first(fh, n, sel);
                assert!((first..first + shown).contains(&sel), "{fh} {n} {sel}");
                let line = y + r.cockpit_head_h() + (sel - first) as i32 * r.cockpit_row_h();
                let at = (f64::from(x + w / 2), f64::from(line + 2));
                assert_eq!(r.cockpit_row_at(900, fh, (n, sel), at), Some(sel));
            }
        }
    }

    #[test]
    fn a_wide_script_gets_a_tab_as_wide_as_its_name() {
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        assert_eq!(r.tab_width("项目文件夹"), r.tab_width("project-ab"));
    }

    #[test]
    fn tab_width_follows_the_title_within_bounds() {
        let r = test_renderer();
        let short = r.tab_width("sh");
        let normal = r.tab_width("Admin");
        let huge = r.tab_width(&"x".repeat(200));
        // clamped at both ends
        assert_eq!(
            short,
            (r.ui_cell_w() * TAB_MIN_CELLS) as i32,
            "short titles hit the floor"
        );
        assert_eq!(
            huge,
            (r.ui_cell_w() * TAB_CELLS) as i32,
            "long titles hit the ceiling"
        );
        // and vary in between, which is the whole point of M26
        assert!(
            normal > short && normal < huge,
            "Admin={normal} short={short} huge={huge}"
        );
        // monotonic: a longer title is never narrower
        let mut last = 0;
        for n in 1..40 {
            let w = r.tab_width(&"x".repeat(n));
            assert!(w >= last, "width shrank at n={n}");
            last = w;
        }
        // the draw loop derives its truncation budget as (w / cell_w) - 4, so
        // the narrowest tab must still leave that positive
        assert!((short as f32 / r.cell_w) as usize > 4);
    }

    /// Same content -> same cached run (no re-shape); different colors or
    /// styles are different runs (both bake into the shaped buffer).
    #[test]
    fn shaped_runs_are_cached_by_content_color_and_style() {
        let mut r = test_renderer();
        let a = [Seg::plain("hello بيان", FG)];
        let w1 = r.measure(&a, false);
        assert_eq!(r.cache_hot.len(), 1);
        let w2 = r.measure(&a, false);
        assert_eq!(r.cache_hot.len(), 1, "second measure must hit the cache");
        assert_eq!(w1, w2);
        let b = [Seg::plain("hello بيان", (0xff, 0, 0))];
        r.measure(&b, false);
        assert_eq!(r.cache_hot.len(), 2, "a different color is a new run");
        // bold is a different run too (and usually a different width)
        let bold = [Seg {
            text: "hello بيان".into(),
            fg: FG,
            style: ST_BOLD,
        }];
        r.measure(&bold, false);
        assert_eq!(r.cache_hot.len(), 3, "a different style is a new run");
        // alignment is part of the key too
        r.measure(&a, true);
        assert_eq!(r.cache_hot.len(), 4);
    }

    /// The generational cap keeps the hot set: overflow demotes, a hit on a
    /// demoted run promotes it back instead of re-shaping.
    #[test]
    fn cache_overflow_keeps_the_working_set() {
        let mut r = test_renderer();
        let hot = [Seg::plain("keep me", FG)];
        r.measure(&hot, false);
        for i in 0..CACHE_CAP {
            r.measure(&[Seg::plain(format!("filler {i}"), FG)], false);
        }
        assert!(r.cache_hot.len() <= CACHE_CAP);
        // "keep me" was demoted to cold; hitting it promotes without growth
        let before = r.cache_hot.len();
        r.measure(&hot, false);
        assert_eq!(r.cache_hot.len(), before + 1);
    }

    /// Glyph IDs of a shaped run, in layout order.
    fn glyph_ids(r: &mut Renderer, text: &str) -> Vec<u16> {
        let key = r.ensure_shaped(&[Seg::plain(text, FG)], false);
        r.cache_hot[&key]
            .buffer
            .layout_runs()
            .flat_map(|run| run.glyphs.iter().map(|g| g.glyph_id).collect::<Vec<_>>())
            .collect()
    }

    fn quad_has(out: &[crate::gpu::Vertex], rgb: (u8, u8, u8)) -> bool {
        let want = c4(rgb, 255);
        out.chunks(6).any(|q| {
            q.iter().all(|v| {
                (v.color[0] - want[0]).abs() < 0.01
                    && (v.color[1] - want[1]).abs() < 0.01
                    && (v.color[2] - want[2]).abs() < 0.01
            })
        })
    }

    #[test]
    fn settings_card_survives_a_narrow_window_and_stays_on_screen() {
        let cases = [
            (1.0_f32, 1.0_f32, 480usize, 700usize),
            (1.5, 1.0, 700, 800),
            (2.25, 1.0, 1000, 800),
            (1.25, 1.5, 1920, 1030),
            (2.25, 1.0, 1920, 1080),
        ];
        for (ts, dpi, fw, fh) in cases {
            let snap = crate::a11y::A11ySnapshot {
                text_scale: ts,
                ..crate::a11y::A11ySnapshot::neutral()
            };
            let mut r = Renderer::with_a11y(dpi, &crate::config::UserConfig::default(), 0.0, snap);
            let lay = r.settings_layout(fw, fh, "");
            let (x, y, w, h) = lay.card;
            assert!(x >= 0 && y >= 0, "origin {ts} {dpi} {fw}x{fh}");
            assert!(x + w <= fw as i32, "width {x}+{w} > {fw}");
            assert!(y + h <= fh as i32, "settings bottom {} > {fh}", y + h);
            let (_, ly, _, lh) = lay.language;
            assert!(ly + lh <= y + h, "the column of pages leaves the card");
            let keys = r.shortcuts_layout(fw, fh, 24);
            let (sx, sy, sw, sh) = keys.card;
            assert!(sx >= 0 && sy >= 0 && sx + sw <= fw as i32);
            assert!(sy + sh <= fh as i32, "shortcuts bottom {} > {fh}", sy + sh);
            let (_, vy, _, vh) = keys.view;
            assert!(vy >= sy && vy + vh <= sy + sh, "the rows leave the card");
        }
    }

    #[test]
    fn high_contrast_draw_path_paints_system_colors() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        let sys = crate::a11y::SystemColors {
            window: (255, 255, 255),
            window_text: (0, 0, 0),
            highlight: (0, 0, 180),
            highlight_text: (255, 255, 255),
            hotlight: (0, 0, 128),
            gray_text: (90, 90, 90),
            btn_face: (255, 255, 255),
        };
        let mut r = Renderer::with_a11y(
            1.0,
            &crate::config::UserConfig::default(),
            0.0,
            crate::a11y::A11ySnapshot {
                high_contrast: true,
                colors: sys,
                text_scale: 1.0,
            },
        );
        let mut out = Vec::new();
        r.use_ui_metrics(true);
        r.draw_chrome(
            &mut out,
            1400,
            800,
            &[TabInfo {
                title: "بيان".into(),
                color: None,
                busy: false,
                attention: false,
                active: true,
                progress: None,
                icon: crate::icons::TERMINAL,
            }],
            None,
            None,
        );
        assert!(
            quad_has(&out, sys.window),
            "the tab bar was not painted with COLOR_WINDOW"
        );
        assert!(
            quad_has(&out, sys.highlight),
            "the tab on screen was not COLOR_HIGHLIGHT"
        );
        out.clear();
        let rows = [ShortcutRow {
            label: "تبويب جديد".into(),
            chord: "Ctrl+T".into(),
            custom: false,
        }];
        r.draw_shortcuts(&mut out, 1400, 800, &rows, 0, false, None);
        assert!(
            quad_has(&out, sys.highlight),
            "the selected shortcut row was not COLOR_HIGHLIGHT"
        );

        let size = crate::term::TermSize { cols: 20, rows: 2 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, b"\x1b[38;2;255;255;255mX");
        let mut glyphs = Vec::new();
        let view = PaneView {
            rect: (0, 0, 400, 80),
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        r.draw_pane(&mut glyphs, &view, &t);
        let painted = glyphs.iter().any(|v| {
            let c = (
                (v.color[0] * 255.0).round() as u8,
                (v.color[1] * 255.0).round() as u8,
                (v.color[2] * 255.0).round() as u8,
            );
            c != sys.window
                && crate::a11y::contrast_ratio(c, sys.window) >= crate::a11y::MIN_CELL_CONTRAST
        });
        assert!(painted, "white-on-white cell text was left unreadable");
    }

    fn cached_text_colors(r: &Renderer, needle: &str) -> Vec<(u8, u8, u8)> {
        let mut colors = Vec::new();
        for (segs, _, _, _, _) in r.cache_hot.keys() {
            for seg in segs {
                if seg.text.contains(needle) {
                    colors.push(seg.fg);
                }
            }
        }
        colors
    }

    /// Light page, dark page, and High Contrast on a light window whose
    /// hot accent does not yet clear the bar.
    fn bar_cases() -> [(&'static str, bool, (u8, u8, u8)); 3] {
        [
            ("light", false, (0, 0, 128)),
            ("dark", false, (0, 0, 128)),
            ("light", true, (255, 220, 80)),
        ]
    }

    fn renderer_for_bar(theme: &str, high_contrast: bool, hotlight: (u8, u8, u8)) -> Renderer {
        let cfg = crate::config::UserConfig {
            theme: Some(theme.into()),
            ..crate::config::UserConfig::default()
        };
        let colors = crate::a11y::SystemColors {
            window: (255, 255, 255),
            window_text: (0, 0, 0),
            hotlight,
            ..crate::a11y::A11ySnapshot::neutral().colors
        };
        Renderer::with_a11y(
            1.0,
            &cfg,
            0.0,
            crate::a11y::A11ySnapshot {
                high_contrast,
                colors,
                text_scale: 1.0,
            },
        )
    }

    #[test]
    fn elevated_badge_keeps_contrast_on_light_dark_and_high_contrast() {
        let label = "مسؤول";
        for (theme, high_contrast, hotlight) in bar_cases() {
            let mut r = renderer_for_bar(theme, high_contrast, hotlight);
            let bar = r.skin.frame;
            let expected = r.skin.warn;
            let mut out = Vec::new();
            r.use_ui_metrics(true);
            r.draw_chrome(
                &mut out,
                1600,
                800,
                &[TabInfo {
                    title: "بيان".into(),
                    color: None,
                    busy: false,
                    attention: false,
                    active: true,
                    progress: None,
                    icon: crate::icons::TERMINAL,
                }],
                None,
                Some(label),
            );
            let found = cached_text_colors(&r, label);
            assert!(
                !found.is_empty(),
                "the badge was neither measured nor drawn"
            );
            assert!(
                found.iter().all(|c| *c == expected),
                "measure and draw diverged: {found:?} expected {expected:?}"
            );
            for c in &found {
                let ratio = crate::a11y::contrast_ratio(*c, bar);
                assert!(ratio >= 4.6, "{c:?} on the bar {bar:?} is {ratio}");
            }
            let _ = out;
        }
    }

    #[test]
    fn contrast_cache_returns_the_same_adjusted_color() {
        let mut r = Renderer::with_a11y(
            1.0,
            &crate::config::UserConfig::default(),
            0.0,
            crate::a11y::A11ySnapshot {
                high_contrast: true,
                colors: crate::a11y::A11ySnapshot::neutral().colors,
                text_scale: 1.0,
            },
        );
        let white = (255, 255, 255);
        let first = r.cached_cell_contrast(white, white);
        let second = r.cached_cell_contrast(white, white);
        assert_eq!(first, second);
        assert_eq!(r.contrast_cache.len(), 1);
        let other = r.cached_cell_contrast((255, 0, 0), white);
        assert_eq!(r.contrast_cache.len(), 2);
        assert_eq!(r.cached_cell_contrast((255, 0, 0), white), other);
        assert!(crate::a11y::contrast_ratio(first, white) >= crate::a11y::MIN_CELL_CONTRAST);
    }

    #[test]
    fn contrast_cache_drops_entries_past_4096_pairs() {
        let mut r = Renderer::with_a11y(
            1.0,
            &crate::config::UserConfig::default(),
            0.0,
            crate::a11y::A11ySnapshot::neutral(),
        );
        let bg = (255, 255, 255);
        for i in 0..=CONTRAST_CACHE_CAP {
            let fg = (i as u8, (i >> 8) as u8, 1);
            r.cached_cell_contrast(fg, bg);
        }
        assert_eq!(r.contrast_cache.len(), CONTRAST_CACHE_CAP + 1);
        let extra = (0, 0, 2);
        let drawn = r.cached_cell_contrast(extra, bg);
        assert_eq!(r.contrast_cache.len(), 1);
        assert_eq!(
            drawn,
            crate::a11y::ensure_contrast(extra, bg, crate::a11y::MIN_CELL_CONTRAST)
        );
        assert_eq!(r.cached_cell_contrast(extra, bg), drawn);
    }

    #[test]
    fn paused_progress_bar_clears_three_to_one_on_the_bar() {
        for (theme, high_contrast, hotlight) in bar_cases() {
            let mut r = renderer_for_bar(theme, high_contrast, hotlight);
            let bar = r.skin.sel;
            let expected = if high_contrast {
                r.skin.sel_text
            } else {
                r.skin.warn
            };
            let ratio = crate::a11y::contrast_ratio(expected, bar);
            assert!(
                ratio >= 3.0,
                "paused progress {expected:?} on the bar {bar:?} is {ratio}"
            );
            let mut out = Vec::new();
            r.use_ui_metrics(true);
            r.draw_chrome(
                &mut out,
                1200,
                600,
                &[TabInfo {
                    title: "عمل".into(),
                    color: None,
                    busy: false,
                    attention: false,
                    active: true,
                    progress: Some(crate::term::Progress {
                        state: crate::term::ProgressState::Paused,
                        percent: 40,
                    }),
                    icon: crate::icons::TERMINAL,
                }],
                None,
                None,
            );
            assert!(
                quad_has(&out, expected),
                "paused progress painted something other than {expected:?} on {bar:?}"
            );
        }
    }

    /// M20: cosmic-text 0.19 shapes through harfrust with default OpenType
    /// features, so the ordinary batched ASCII run ligates — the M18
    /// rustybuzz bypass is retired. `->` must substitute to different
    /// glyph IDs than '-','>' in a calt font, stay on the grid, and
    /// ligatures-off (per-cell shaping) must keep the plain glyphs.
    #[test]
    fn cosmic_ligates_batched_ascii_runs() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        assert!(r.ligatures);
        // two distinct letters never merge — the run really is being shaped
        assert_eq!(glyph_ids(&mut r, "ab").len(), 2);
        // a ligature keeps per-cell advances: natw stays n_cells x cell_w
        // (that's what makes programming ligatures terminal-safe)
        let natw = r.measure(&[Seg::plain("a -> b", FG)], false);
        assert!(
            (natw - 6.0 * r.cell_w).abs() <= 1.0,
            "natw {natw} left the grid"
        );
        let fam = r.family.clone();
        if fam.contains("Cascadia") || fam.contains("Fira") || fam.contains("JetBrains") {
            let arrow = glyph_ids(&mut r, "->");
            let mut apart = glyph_ids(&mut r, "-");
            apart.extend(glyph_ids(&mut r, ">"));
            assert_ne!(arrow, apart, "calt must substitute -> in {fam}");
            eprintln!("M20: ligatures via cosmic 0.19 — {arrow:?} vs {apart:?} in {fam}");
            // ligatures OFF shapes per cell — a lone '-' and '>' have no
            // context, so the plain glyphs survive
            let cfg = crate::config::UserConfig {
                ligatures: Some(false),
                ..Default::default()
            };
            let mut r2 = Renderer::new(1.0, &cfg, 0.0);
            assert!(!r2.ligatures);
            let mut cells = glyph_ids(&mut r2, "-");
            cells.extend(glyph_ids(&mut r2, ">"));
            assert_eq!(cells.len(), 2, "per-cell shaping: one glyph per char");
        } else {
            eprintln!("NOTE: {fam} has no calt — the ID check is skipped here");
        }
    }

    /// The settings→look path: a config with a theme name (or explicit
    /// colors) must actually change the renderer's bg/fg/palette. This is the
    /// heart of "settings change the appearance" — the complaint that started
    /// M15. Verified without any GUI.
    #[test]
    fn the_query_table_holds_the_colours_this_renderer_paints() {
        let dracula = theme_by_name("Dracula").unwrap();
        let cfg = crate::config::UserConfig {
            theme: Some("Dracula".into()),
            ..Default::default()
        };
        let r = Renderer::new(1.0, &cfg, 0.0);
        let q = r.query_colors();
        assert_eq!(q[257], dracula.bg, "OSC 11 hears the painted background");
        assert_eq!(q[256], dracula.fg, "OSC 10");
        assert_eq!(q[258], dracula.fg, "OSC 12: the cursor is drawn in fg");
        assert_eq!(&q[..16], &dracula.palette[..]);
        for i in [16u8, 100, 231, 232, 255] {
            assert_eq!(q[i as usize], r.ansi_rgb(AnsiColor::Indexed(i)), "{i}");
        }
    }

    #[test]
    fn a_theme_changes_the_renderer_colors() {
        // default theme = بيان (dark GitHub-ish)
        let def = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        assert_eq!(def.bg, theme_by_name(DEFAULT_THEME).unwrap().bg);
        // The Blow scheme's five MEASURED colours, sampled from captures of his
        // editor. Pinned so a future palette tweak cannot quietly drift off the
        // reference: background, the two greens that carry the scheme, the tan
        // foreground, and the keyword white.
        assert_eq!(BG, (0x06, 0x26, 0x26), "measured background");
        assert_eq!(FG, (0xc2, 0xb7, 0x96), "measured foreground tan");
        assert_eq!(
            PALETTE[2],
            (0x62, 0xcc, 0x54),
            "darker grass green (comments)"
        );
        assert_eq!(
            PALETTE[6],
            (0x58, 0xd1, 0xc0),
            "lighter mint (strings, types)"
        );
        assert_eq!(PALETTE[15], (0xee, 0xfb, 0xfa), "keyword white");
        // and THEMES[0] must be that same scheme, since it is the first look
        assert_eq!(THEMES[0].name, "Jonathan Blow");
        assert_eq!(THEMES[0].fg, FG);
        assert_eq!(THEMES[0].palette, PALETTE);

        // a named theme flows all the way to the renderer's colors
        let dracula = theme_by_name("Dracula").unwrap();
        let mut cfg = crate::config::UserConfig {
            theme: Some("Dracula".into()),
            ..Default::default()
        };
        let r = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(r.bg, dracula.bg, "theme bg must reach the renderer");
        assert_eq!(r.fg, dracula.fg);
        assert_eq!(r.palette, dracula.palette);
        assert_eq!(
            r.ansi_rgb(AnsiColor::Named(NamedColor::Red)),
            dracula.palette[1]
        );

        // an explicit bg overrides the theme (config precedence)
        cfg.bg = Some("#123456".into());
        let r2 = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(r2.bg, (0x12, 0x34, 0x56));
        assert_eq!(r2.fg, dracula.fg, "unset fg still comes from the theme");

        // the settings config round-trips through the file format
        let saved: crate::config::UserConfig =
            serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert_eq!(saved.theme.as_deref(), Some("Dracula"));
        assert_eq!(saved.bg.as_deref(), Some("#123456"));
    }

    #[test]
    fn high_contrast_renderer_maps_chrome_and_keeps_the_theme_when_off() {
        let sys = crate::a11y::SystemColors {
            window: (0x00, 0x00, 0x00),
            window_text: (0xff, 0xff, 0x00),
            highlight: (0x00, 0x00, 0xff),
            highlight_text: (0xff, 0xff, 0xff),
            hotlight: (0xff, 0x00, 0xff),
            gray_text: (0x80, 0x80, 0x80),
            btn_face: (0xff, 0xff, 0xff),
        };
        let off = Renderer::with_a11y(
            1.0,
            &crate::config::UserConfig::default(),
            0.0,
            crate::a11y::A11ySnapshot::neutral(),
        );
        let theme = theme_by_name(DEFAULT_THEME).unwrap();
        assert!(!off.high_contrast);
        assert_eq!(off.bg, theme.bg);
        assert_eq!(off.fg, theme.fg);
        assert_eq!(off.chrome.focus, off.skin.accent);

        let on = Renderer::with_a11y(
            1.0,
            &crate::config::UserConfig::default(),
            0.0,
            crate::a11y::A11ySnapshot {
                high_contrast: true,
                colors: sys,
                text_scale: 1.0,
            },
        );
        assert!(on.high_contrast);
        assert!(on.grid_follows_hc);
        assert_eq!(on.bg, sys.window);
        assert_eq!(on.fg, sys.window_text);
        assert_eq!(on.chrome.tab_bar, sys.window);
        assert_eq!(on.chrome.title_bar, sys.window);
        assert_eq!(on.chrome.palette, sys.btn_face);
        assert_eq!(on.chrome.card, sys.btn_face);
        assert_eq!(on.chrome.scrollbar, sys.gray_text);
        assert_eq!(on.chrome.focus, sys.highlight);
        assert_eq!(on.chrome.selection, sys.highlight);
        assert_eq!(on.chrome.cursor, sys.window_text);
        assert_eq!(on.cursor_color(), sys.window_text);
        assert_eq!(on.scrollbar_paint().0, sys.gray_text);

        let keep = crate::config::UserConfig {
            terminal_follow_high_contrast: Some(false),
            ..Default::default()
        };
        let grid = Renderer::with_a11y(
            1.0,
            &keep,
            0.0,
            crate::a11y::A11ySnapshot {
                high_contrast: true,
                colors: sys,
                text_scale: 1.0,
            },
        );
        assert!(grid.high_contrast);
        assert!(!grid.grid_follows_hc);
        assert_eq!(grid.bg, theme.bg, "the grid keeps the theme");
        assert_eq!(grid.fg, theme.fg);
        assert_eq!(grid.chrome.tab_bar, sys.window, "chrome still follows");
        assert_eq!(grid.cursor_color(), theme.fg);
    }

    #[test]
    fn text_scale_150_composes_with_dpi_and_leaves_palette_compression_alone() {
        let snap = crate::a11y::A11ySnapshot {
            text_scale: 1.5,
            ..crate::a11y::A11ySnapshot::neutral()
        };
        let mut r = Renderer::with_a11y(1.5, &crate::config::UserConfig::default(), 0.0, snap);
        assert!((r.terminal_metrics.font_size - 36.0).abs() < 0.01);
        assert!((r.ui_font_px() - 31.5).abs() < 0.01);
        assert!((r.ui_cell_h() - 20.0 * 1.5 * 1.5).abs() < 0.01);
        // A roomy window does not compress the palette. That field stays the
        // compact factor, not the 1.5 system text size.
        let layout = r.palette_layout(1400, 900, 4, 0);
        assert!(
            (layout.text_scale - 1.0).abs() < 0.05,
            "palette compression was {0}, system text scale must not land here",
            layout.text_scale
        );
        let arabic = glyph_ids(&mut r, "مرحبا");
        assert!(
            arabic.iter().any(|id| *id != 0),
            "Arabic still shapes at the larger size"
        );
    }

    #[test]
    fn follow_system_text_size_off_keeps_an_explicit_point_size() {
        let cfg = crate::config::UserConfig {
            font_size: Some(16.0),
            follow_system_text_size: Some(false),
            ..Default::default()
        };
        let snap = crate::a11y::A11ySnapshot {
            text_scale: 1.5,
            ..crate::a11y::A11ySnapshot::neutral()
        };
        let held = Renderer::with_a11y(1.5, &cfg, 0.0, snap);
        assert!((held.terminal_metrics.font_size - 24.0).abs() < 0.01);
        assert!((held.ui_font_px() - 21.0).abs() < 0.01);

        let follow = crate::config::UserConfig {
            font_size: Some(16.0),
            ..Default::default()
        };
        let grown = Renderer::with_a11y(1.5, &follow, 0.0, snap);
        assert!((grown.terminal_metrics.font_size - 36.0).abs() < 0.01);
        assert!((grown.ui_font_px() - 31.5).abs() < 0.01);
    }

    /// A system light sample reaches the renderer. A named scheme, and an
    /// explicit dark/light word, do not move when that sample disagrees.
    #[test]
    fn system_light_reaches_the_renderer_unless_the_user_locked_a_theme() {
        let mut cfg = crate::config::UserConfig {
            system_apps_light: Some(true),
            ..Default::default()
        };
        let r = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(r.bg, crate::theme::LIGHT.bg);
        assert_eq!(r.fg, crate::theme::LIGHT.fg);
        assert_eq!(r.palette, crate::theme::LIGHT.palette);

        cfg.theme = Some("Dracula".into());
        let locked = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(locked.bg, theme_by_name("Dracula").unwrap().bg);

        cfg.theme = Some("dark".into());
        let forced = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(forced.bg, crate::theme::DARK.bg);
        assert_eq!(forced.palette, crate::theme::DARK.palette);

        // The event path's new colours land on the renderer the app paints.
        let mut live = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let before = crate::theme::ThemeSurface {
            colors: resolved_colors(&crate::config::UserConfig::default()),
            follows_system: true,
        };
        let after = before.apply_event(crate::theme::SystemThemeEvent::Winit { light: true });
        live.set_colors(after.colors.bg, after.colors.fg, after.colors.palette);
        assert_eq!(live.palette, crate::theme::LIGHT.palette);
        assert!(!after.colors.title_bar_dark);
    }

    fn vertex_rgb(c: [f32; 4]) -> (u8, u8, u8) {
        (
            (c[0] * 255.0).round() as u8,
            (c[1] * 255.0).round() as u8,
            (c[2] * 255.0).round() as u8,
        )
    }

    /// Everything on the bar takes its ink from the skin, in both themes: a
    /// mark with a colour of its own vanishes on one of them.
    #[test]
    fn the_bar_draws_every_mark_in_the_colours_of_the_theme() {
        for theme in ["dark", "light"] {
            let cfg = crate::config::UserConfig {
                theme: Some(theme.into()),
                ..Default::default()
            };
            let mut r = Renderer::new(1.0, &cfg, 0.0);
            r.use_ui_metrics(true);
            let skin = r.skin;
            let paint = |r: &mut Renderer, attention, busy| -> Vec<(u8, u8, u8)> {
                let tab = TabInfo {
                    title: "hi".into(),
                    color: None,
                    busy,
                    attention,
                    active: true,
                    progress: None,
                    icon: crate::icons::TERMINAL,
                };
                let mut out = Vec::new();
                r.draw_chrome(&mut out, 1400, 800, &[tab], Some(Corner::Hint("بحث")), None);
                out.iter().map(|v| vertex_rgb(v.color)).collect()
            };
            let plain = paint(&mut r, false, false);
            assert!(plain.contains(&skin.frame) && plain.contains(&skin.text));
            assert!(plain.contains(&skin.sel), "the tab on screen, {theme}");
            assert!(
                plain.contains(&skin.card),
                "the card in the corner, {theme}"
            );
            assert!(!plain.contains(&skin.warn) && !plain.contains(&skin.accent));
            assert!(paint(&mut r, true, false).contains(&skin.warn));
            assert!(paint(&mut r, false, true).contains(&skin.accent));
            r.hover_caption = Some(0);
            assert!(paint(&mut r, false, false).contains(&skin.hover));
            r.hover_caption = Some(2);
            assert!(paint(&mut r, false, false).contains(&CLOSE_HOVER));
            assert!(crate::a11y::contrast_ratio((0xff, 0xff, 0xff), CLOSE_HOVER) >= 3.0);
        }
    }

    #[test]
    fn underlines_clear_three_to_one() {
        let light = crate::theme::LIGHT.bg;
        let dark = crate::theme::DARK.bg;
        for (ink, ground, name) in [
            (
                link_underline(light),
                light,
                "link underline on the light page",
            ),
            (
                link_underline(dark),
                dark,
                "link underline on the dark page",
            ),
            (
                spell_underline(light),
                light,
                "spelling wave on the light page",
            ),
            (
                spell_underline(dark),
                dark,
                "spelling wave on the dark page",
            ),
        ] {
            let ratio = crate::a11y::contrast_ratio(ink, ground);
            assert!(ratio >= 3.0, "{name} is {ratio}:1, want >= 3");
        }
    }

    /// Glyph quads against the opaque fill behind them. A 4.5:1 miss is the
    /// light-page foreground sitting on a dark card.
    /// `verts` without the corners of rounded rects, which sample the atlas
    /// as text does.
    fn without_corners(r: &Renderer, verts: &[crate::gpu::Vertex]) -> Vec<crate::gpu::Vertex> {
        let corner = |v: &crate::gpu::Vertex| {
            r.atlas.drawn.iter().any(|(key, e)| {
                key.0 == DISC
                    && v.layer == e.layer as f32
                    && (e.u0..e.u1).contains(&v.uv[0])
                    && (e.v0..e.v1).contains(&v.uv[1])
            })
        };
        let quads = verts.as_chunks::<6>().0.iter();
        quads
            .filter(|q| !corner(&q[0]))
            .flatten()
            .copied()
            .collect()
    }

    fn card_text_failures(verts: &[crate::gpu::Vertex]) -> (usize, Vec<String>) {
        card_text_on(verts, None)
    }

    /// `only` limits the check to one fill, so a frame that also draws the
    /// tab bar does not score bar glyphs as card text.
    fn card_text_on(
        verts: &[crate::gpu::Vertex],
        only: Option<(u8, u8, u8)>,
    ) -> (usize, Vec<String>) {
        let mut solids = Vec::new();
        let mut glyphs = Vec::new();
        for quad in verts.as_chunks::<6>().0 {
            let x0 = quad.iter().map(|v| v.pos[0]).fold(f32::MAX, f32::min);
            let y0 = quad.iter().map(|v| v.pos[1]).fold(f32::MAX, f32::min);
            let x1 = quad.iter().map(|v| v.pos[0]).fold(f32::MIN, f32::max);
            let y1 = quad.iter().map(|v| v.pos[1]).fold(f32::MIN, f32::max);
            let rgb = vertex_rgb(quad[0].color);
            let alpha = quad[0].color[3];
            let solid =
                (quad[0].uv[0] - WHITE_UV).abs() < 1e-5 && (quad[0].uv[1] - WHITE_UV).abs() < 1e-5;
            if solid {
                solids.push((x0, y0, x1, y1, rgb, alpha));
            } else if alpha > 0.2 && x1 > x0 && y1 > y0 {
                glyphs.push(((x0 + x1) * 0.5, (y0 + y1) * 0.5, rgb));
            }
        }
        let mut checked = 0usize;
        let mut bad = Vec::new();
        for (x, y, ink) in glyphs {
            let ground = solids.iter().rev().find(|s| {
                s.5 >= 0.75
                    && s.2 - s.0 >= 8.0
                    && s.3 - s.1 >= 8.0
                    && x >= s.0
                    && x < s.2
                    && y >= s.1
                    && y < s.3
            });
            let Some(fill) = ground else { continue };
            if only.is_some_and(|want| fill.4 != want) {
                continue;
            }
            checked += 1;
            let ratio = crate::a11y::contrast_ratio(ink, fill.4);
            if ratio < 4.5 {
                bad.push(format!("{ink:?} on {:?} is {ratio:.2}:1", fill.4));
            }
        }
        (checked, bad)
    }

    /// The settings with every kind of control in both of its states.
    pub(crate) fn sample_setting(row: settings::Row) -> settings::Value {
        use settings::{Control, Row, Value};
        match row.control() {
            Control::Tiles => Value::Pick(Some(1)),
            Control::Segments(_) => Value::Pick(Some(0)),
            Control::Toggle => Value::On(!(row as usize).is_multiple_of(3)),
            Control::Stepper | Control::Choice => Value::Text(
                match row {
                    Row::Font => "Cascadia Mono",
                    Row::Shell => "PowerShell",
                    Row::FontSize => "16",
                    Row::Padding => "8",
                    Row::Contrast => "4.5:1",
                    Row::BoldWeight => "700",
                    Row::Scrollback => "10000",
                    Row::PasteWarn => "2000",
                    Row::PaneBorder => "1",
                    Row::StartCols => "110",
                    Row::StartRows => "32",
                    _ if row.control() == Control::Choice => crate::lang::tr("تلقائي", "Auto"),
                    _ => "100%",
                }
                .into(),
            ),
        }
    }

    pub(crate) fn settings_view<'a>() -> settings::View<'a> {
        settings::View {
            value: &sample_setting,
            query: "",
            focus: None,
            hover: None,
            menu: None,
        }
    }

    /// Every card and popup in the light-theme checklist. Text is read off
    /// the quads, not off a helper, so a header that goes back to the page
    /// foreground fails here.
    /// Claude's question went past the card's edge with nothing to say that
    /// it had been cut.
    #[test]
    fn a_long_cockpit_status_ends_inside_the_card() {
        let mut r = test_renderer();
        for status in [
            "Waiting for you · claude-code · ",
            "بانتظارك · claude-code · سؤال ",
        ] {
            for (fw, active) in [(1400, true), (1400, false), (420, true)] {
                let entry = CockpitEntry {
                    title: "a tab with a long title".into(),
                    icon: crate::icons::TERMINAL,
                    status: status.repeat(12),
                    busy: false,
                    attention: true,
                    active,
                    progress: None,
                };
                let mut out = Vec::new();
                r.draw_cockpit(&mut out, fw, 900, &[entry], 0);
                let (x, _, w, _) = r.cockpit_rect(fw, 900, 1);
                let end = without_corners(&r, &out)
                    .iter()
                    .filter(|v| v.uv != [WHITE_UV, WHITE_UV])
                    .map(|v| v.pos[0])
                    .fold(0.0, f32::max);
                assert!(
                    end <= (x + w) as f32,
                    "{fw}: ink to {end}, card to {}",
                    x + w
                );
            }
        }
    }

    /// Every key a card names is a button, in every language, inside the
    /// window even when it is narrow, and a click between two hits neither.
    #[test]
    fn the_keys_of_a_card_are_buttons_that_can_be_clicked() {
        use crate::lang::{self, tr, Lang};
        let before = lang::get();
        let mut r = test_renderer();
        let mut out = Vec::new();
        for lang in Lang::ALL {
            lang::set(lang);
            for fw in [1100, 420] {
                for (hint, count) in [
                    (
                        tr(
                            "Enter تأكيد · Esc إلغاء · Ctrl+E تحرير",
                            "Enter confirm · Esc cancel · Ctrl+E edit",
                        ),
                        3,
                    ),
                    (
                        tr(
                            "Enter إرسال · Esc رجوع · Shift+Enter سطر جديد",
                            "Enter send · Esc back · Shift+Enter new line",
                        ),
                        3,
                    ),
                ] {
                    out.clear();
                    r.clear_card_buttons();
                    r.draw_paste_guard(
                        &mut out,
                        fw,
                        700,
                        &PasteCard {
                            lines: 2,
                            chars: 16,
                            reason: "",
                            preview: &["x".to_string()],
                            heading: None,
                            hint: Some(hint),
                        },
                    );
                    let buttons = r.card_buttons.clone();
                    assert_eq!(buttons.len(), count, "{hint}");
                    for (i, &(x, y, w, h)) in buttons.iter().enumerate() {
                        assert!(w > 0 && h > 0, "{hint} at {fw}");
                        assert!(x > 20 && x + w < fw as i32 - 20, "{hint} at {fw}");
                        let middle = (x as f64 + w as f64 / 2.0, y as f64 + h as f64 / 2.0);
                        assert_eq!(r.card_button_at(middle.0, middle.1), Some(i));
                        assert_eq!(r.card_button_at(x as f64 - 1.0, middle.1), None);
                    }
                    // the first key is where reading starts
                    for pair in buttons.windows(2) {
                        let (first, next) = match lang::rtl() {
                            true => (pair[1], pair[0]),
                            false => (pair[0], pair[1]),
                        };
                        assert!(first.0 + first.2 < next.0, "{hint} at {fw}");
                    }
                }
            }
        }
        lang::set(before);
        r.clear_card_buttons();
        r.draw_link_block(&mut out, 1100, 700, "r", "https://a.example", true);
        assert_eq!(r.card_buttons.len(), 2, "open or close");
        r.clear_card_buttons();
        r.draw_link_block(&mut out, 1100, 700, "r", "x", false);
        assert_eq!(r.card_buttons.len(), 1, "a refused link only closes");
        r.clear_card_buttons();
        r.draw_app_error(&mut out, 1100, 700, "t", "d");
        assert_eq!(r.card_buttons.len(), 1);
    }

    #[test]
    fn card_text_clears_four_point_five_against_its_background() {
        let paint = |light: bool| {
            let cfg = crate::config::UserConfig {
                system_apps_light: Some(light),
                theme: if light { None } else { Some("dark".into()) },
                ..Default::default()
            };
            let mut r = Renderer::new(1.0, &cfg, 0.0);
            r.use_ui_metrics(true);
            let mut frames: Vec<(&str, Vec<crate::gpu::Vertex>)> = Vec::new();
            let mut out = Vec::new();
            r.draw_settings(&mut out, 1400, 900, &settings_view());
            frames.push(("settings", std::mem::take(&mut out)));
            r.draw_shortcuts(
                &mut out,
                1400,
                900,
                &[ShortcutRow {
                    label: "تبويب جديد".into(),
                    chord: "Ctrl+T".into(),
                    custom: false,
                }],
                0,
                false,
                None,
            );
            frames.push(("shortcuts", std::mem::take(&mut out)));
            r.draw_cockpit(
                &mut out,
                1400,
                900,
                &[CockpitEntry {
                    title: "الصدفة".into(),
                    icon: crate::icons::TERMINAL,
                    status: "جاهز".into(),
                    busy: false,
                    attention: false,
                    active: true,
                    progress: None,
                }],
                0,
            );
            frames.push(("cockpit", std::mem::take(&mut out)));
            r.draw_palette(
                &mut out,
                1400,
                900,
                "نسخ",
                &[MenuRow {
                    quick: false,
                    label: "نسخ".into(),
                    hint: "Ctrl+C".into(),
                    separator: false,
                    destructive: false,
                    icon: Some(crate::icons::COPY),
                    submenu: true,
                    aside: false,
                    swatch: None,
                }],
                0,
                Some(0),
            );
            frames.push(("palette", std::mem::take(&mut out)));
            r.draw_posh(
                &mut out,
                1400,
                900,
                &["موجّه".into()],
                &[Some(b"ready".to_vec())],
                0,
            );
            frames.push(("posh", std::mem::take(&mut out)));
            r.draw_close_guard(&mut out, 1400, 900, "ثلاثة تبويبات ما زالت تعمل", true);
            frames.push(("close", std::mem::take(&mut out)));
            let preview = vec!["سطر أول".into(), "سطر ثانٍ".into()];
            r.draw_paste_guard(
                &mut out,
                1400,
                900,
                &PasteCard {
                    lines: 2,
                    chars: 16,
                    reason: "أكثر من سطر",
                    preview: &preview,
                    heading: None,
                    hint: None,
                },
            );
            frames.push(("paste", std::mem::take(&mut out)));
            r.draw_app_error(&mut out, 1400, 900, "تعذّر الحفظ", "المجلد غير متاح");
            frames.push(("error", std::mem::take(&mut out)));
            r.draw_link_block(&mut out, 1400, 900, "ليس محلياً", "\\\\server\\share", false);
            frames.push(("link", std::mem::take(&mut out)));
            r.hover_tab = Some(0);
            r.draw_chrome(
                &mut out,
                1400,
                800,
                &[TabInfo {
                    title: "عنوان طويل جداً لهذا التبويب حتى يُقص ويظهر التلميح".into(),
                    color: None,
                    busy: false,
                    attention: false,
                    active: true,
                    progress: None,
                    icon: crate::icons::TERMINAL,
                }],
                None,
                None,
            );
            // Phase 3: the tip paints topmost via draw_tip; age the hover
            // past the delay so the contrast frame includes it.
            if let Some(t) = r.tip.as_mut() {
                t.since =
                    Instant::now() - crate::tooltip::DELAY - std::time::Duration::from_millis(1);
            }
            r.draw_tip(&mut out, 1400, 800);
            frames.push(("tab tip", std::mem::take(&mut out)));
            r.hover_tab = None;
            for (_, verts) in &mut frames {
                *verts = without_corners(&r, verts);
            }
            frames
        };
        for light in [true, false] {
            let colors = if light {
                crate::theme::LIGHT
            } else {
                crate::theme::DARK
            };
            let skin = crate::skin::Skin::of(colors.bg, colors.fg, &colors.palette);
            for (name, verts) in paint(light) {
                let (checked, bad) = if name == "tab tip" {
                    card_text_on(&verts, Some(skin.card))
                } else {
                    card_text_failures(&verts)
                };
                assert!(checked > 0, "{name} (light={light}) drew no text on a card");
                assert!(
                    bad.is_empty(),
                    "{name} (light={light}) text is under 4.5:1: {bad:?}"
                );
            }
        }
        let mut hc = Renderer::with_a11y(
            1.0,
            &crate::config::UserConfig {
                system_apps_light: Some(true),
                ..Default::default()
            },
            0.0,
            crate::a11y::A11ySnapshot {
                high_contrast: true,
                colors: crate::a11y::SystemColors {
                    window: (0xff, 0xff, 0xff),
                    window_text: (0x00, 0x00, 0x00),
                    highlight: (0x00, 0x00, 0x80),
                    highlight_text: (0xff, 0xff, 0xff),
                    hotlight: (0x00, 0x00, 0x80),
                    gray_text: (0x40, 0x40, 0x40),
                    btn_face: (0xff, 0xff, 0xff),
                },
                text_scale: 1.0,
            },
        );
        hc.use_ui_metrics(true);
        let mut out = Vec::new();
        hc.draw_settings(&mut out, 1400, 900, &settings_view());
        let (checked, bad) = card_text_failures(&without_corners(&hc, &out));
        assert!(checked > 0, "high contrast settings drew no text");
        assert!(bad.is_empty(), "high contrast settings: {bad:?}");
    }

    #[test]
    fn hovered_link_underline_comes_from_the_drawn_row() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        let cfg = crate::config::UserConfig {
            system_apps_light: Some(true),
            ..Default::default()
        };
        let mut r = Renderer::new(1.0, &cfg, 0.0);
        let size = crate::term::TermSize { cols: 20, rows: 2 };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, b"hello");
        let mut out = Vec::new();
        r.draw_pane(
            &mut out,
            &PaneView {
                rect: (0, 0, 400, 80),
                focused: true,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: false,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: Some((0, 0, 5)),
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                link_tip: None,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            },
            &term,
        );
        let painted: Vec<(u8, u8, u8)> = out.iter().map(|v| vertex_rgb(v.color)).collect();
        assert!(
            painted.contains(&link_underline(r.bg)),
            "the hover underline was not drawn"
        );
        assert!(
            !painted.contains(&LINK_UNDER),
            "a light page must not keep the mint underline"
        );
    }

    fn with_font(name: Option<&str>) -> Renderer {
        let cfg = crate::config::UserConfig {
            font_family: name.map(str::to_string),
            ..Default::default()
        };
        Renderer::new(1.0, &cfg, 0.0)
    }

    #[test]
    fn who_never_chose_a_font_gets_the_default_and_who_chose_keeps_it() {
        use crate::bundled_fonts::{DEFAULT, FAMILIES};
        assert_eq!(with_font(None).family(), DEFAULT);
        assert_eq!(with_font(Some("No Such Font 123")).family(), DEFAULT);
        // installed, and in no list of ours
        assert_eq!(with_font(Some("Amiri")).family(), "Amiri");
        for family in FAMILIES {
            assert_eq!(with_font(Some(family.name)).family(), family.name);
        }
    }

    /// The fonts not in use stay out of the database: no memory, and no
    /// letter borrowed from one of them.
    #[test]
    fn only_the_fonts_in_use_are_loaded() {
        let r = with_font(None);
        let db = r.font_system.db();
        let loaded = |name| crate::bundled_fonts::installed(db, name);
        assert!(loaded(crate::bundled_fonts::DEFAULT));
        assert!(loaded(crate::bundled_fonts::ARABIC));
        // a PC may have one of the others installed, never all of them
        let count = crate::bundled_fonts::FAMILIES
            .iter()
            .filter(|f| loaded(f.name))
            .count();
        assert!(count < 8, "{count} families loaded");
        assert!(crate::bundled_fonts::FAMILIES
            .iter()
            .all(|f| r.font_choices().iter().any(|c| c == f.name)));
    }

    /// Settings offers bolds from 100 to 900; most fonts have 400 and 700.
    #[test]
    fn any_bold_weight_stays_in_the_chosen_font() {
        for weight in [100, 300, 500, 600, 800, 900] {
            for family in crate::bundled_fonts::FAMILIES {
                let cfg = crate::config::UserConfig {
                    font_family: Some(family.name.into()),
                    bold_weight: Some(weight),
                    ..Default::default()
                };
                let mut r = Renderer::new(1.0, &cfg, 0.0);
                let mut from = |text: &str| {
                    let seg = Seg {
                        style: ST_BOLD,
                        ..Seg::plain(text, FG)
                    };
                    let key = r.ensure_shaped(&[seg], true);
                    let mut lines = r.cache_hot[&key].buffer.layout_runs();
                    let id = lines.next().unwrap().glyphs[0].font_id;
                    let face = r.font_system.db().face(id).unwrap();
                    face.families[0].0.clone()
                };
                assert_eq!(from("bold"), family.name, "{weight}");
                assert_eq!(from("\u{f09b}"), SYMBOLS_FAMILY, "{weight}");
                let arabic = from("نص");
                assert!(
                    arabic == family.name || arabic == crate::bundled_fonts::ARABIC,
                    "{} {weight}: Arabic from {arabic}",
                    family.name
                );
            }
        }
    }

    /// Seen on the hosted runner: a Cascadia Mono without Arabic was there, and its
    /// name alone sent the Arabic to Segoe UI.
    #[test]
    fn an_installed_cascadia_without_arabic_gives_way_to_the_bundled_one() {
        use crate::bundled_fonts::ARABIC;
        let mut db = cosmic_text::fontdb::Database::new();
        // the italic has the right name and no Arabic, like the old version
        let old = include_bytes!("../fonts/terminal/CascadiaMono-Italic.ttf");
        db.load_font_data(old.to_vec());
        assert!(!face_covers_arabic(&db, ARABIC));
        load_auto_arabic(&mut db);
        assert!(face_covers_arabic(&db, ARABIC));
        let faces = db.faces().count();
        load_auto_arabic(&mut db);
        assert_eq!(db.faces().count(), faces, "a copy with Arabic is kept");
        // both versions at once: an upright one without Arabic, by that name
        let mut old = db.faces().next().unwrap().clone();
        old.source = cosmic_text::fontdb::Source::Binary(std::sync::Arc::new(include_bytes!(
            "../fonts/terminal/CascadiaMono-Italic.ttf"
        )));
        old.style = Style::Normal;
        db.push_face_info(old);
        load_auto_arabic(&mut db);
        assert_eq!(db.faces().count(), faces, "the mixed copies are replaced");
    }

    #[test]
    fn a_chosen_arabic_font_that_is_too_old_gives_way_and_others_stay() {
        let mut db = cosmic_text::fontdb::Database::new();
        let old = include_bytes!("../fonts/terminal/CascadiaCode-Italic.ttf");
        db.load_font_data(old.to_vec());
        assert!(!face_covers_arabic(&db, "Cascadia Code"));
        load_chosen_arabic(&mut db, "Cascadia Code");
        assert!(face_covers_arabic(&db, "Cascadia Code"));
        // the bundled Hack has no Arabic either: the user's copy stays
        let mut db = cosmic_text::fontdb::Database::new();
        db.load_font_data(include_bytes!("../fonts/terminal/Hack-Bold.ttf").to_vec());
        load_chosen_arabic(&mut db, "Hack");
        assert_eq!(db.faces().count(), 1);
    }

    #[test]
    fn a_bold_past_the_end_of_the_axis_is_the_end_of_the_axis() {
        assert_eq!(reach(400, Some((200, 700)), 900), 700);
        assert_eq!(reach(400, Some((200, 700)), 600), 600);
        assert_eq!(reach(700, None, 900), 700);
        assert_eq!(reach(900, Some((200, 700)), 900), 900);
    }

    #[test]
    fn an_icon_in_the_last_column_is_squeezed_and_not_cut() {
        let mut r = test_renderer();
        let icon = |next: Option<char>| -> Vec<CellInfo> {
            [Some('\u{f09b}'), next]
                .into_iter()
                .flatten()
                .enumerate()
                .map(|(col, c)| CellInfo {
                    col,
                    w: 1,
                    c,
                    zw: None,
                    fg: (255, 255, 255),
                    bg: r.bg,
                    style: 0,
                    ul: (0, 0, 0),
                })
                .collect()
        };
        let (alone, beside) = (icon(None), icon(Some('x')));
        let draw = |r: &mut Renderer, columns: f32, cells: &[CellInfo]| {
            let mut out = Vec::new();
            let clip = (0, 0, (r.cell_w * columns).round() as i32, 400);
            r.draw_line_grid(&mut out, clip, 0, 0, cells, None);
            out.iter().map(|v| v.pos[0]).fold(0.0, f32::max)
        };
        let squeezed = draw(&mut r, 1.0, &alone);
        let mut out = Vec::new();
        r.draw_line_grid(&mut out, (0, 0, 900, 400), 0, 0, &beside, None);
        let icon_end = out[..6].iter().map(|v| v.pos[0]).fold(0.0, f32::max);
        assert_eq!(squeezed, icon_end);
        assert!(draw(&mut r, 3.0, &alone) > squeezed, "room for it: larger");
    }

    /// In every bundled font, in every style: Latin comes from the font
    /// itself on the grid, and Arabic from a font that has it, joined, its
    /// marks on their letters and nothing missing.
    #[test]
    fn every_bundled_font_draws_latin_and_arabic_in_every_style() {
        for family in crate::bundled_fonts::FAMILIES {
            let mut r = with_font(Some(family.name));
            let cell = r.cell_w;
            for style in [0, ST_BOLD, ST_ITALIC, ST_BOLD | ST_ITALIC] {
                let mut shape = |text: &str| -> (Vec<(String, u16, bool)>, f32) {
                    let seg = Seg {
                        style,
                        ..Seg::plain(text, FG)
                    };
                    let key = r.ensure_shaped(&[seg], true);
                    let run = &r.cache_hot[&key];
                    let glyphs: Vec<_> = run
                        .buffer
                        .layout_runs()
                        .flat_map(|l| l.glyphs.iter())
                        .map(|g| {
                            let face = r.font_system.db().face(g.font_id).unwrap();
                            // an installed copy may be one variable file
                            let bold = face.weight.0 == 700 || g.font_weight.0 == 700;
                            (face.families[0].0.clone(), g.glyph_id, bold)
                        })
                        .collect();
                    (glyphs, run.natw)
                };
                let name = family.name;
                let (latin, width) = shape("cargo test 0O1l");
                for (from, id, weight) in &latin {
                    assert_eq!(from, name, "style {style}");
                    assert_ne!(*id, 0, "{name} style {style}");
                    if style & ST_BOLD != 0 {
                        assert!(*weight, "{name} style {style}: not bold");
                    }
                }
                assert!(
                    (width - 15.0 * cell).abs() <= 1.0,
                    "{name} style {style}: {width} left a grid of {cell}"
                );
                let (arabic, _) = shape("مُحَمَّد");
                for (from, id, _) in &arabic {
                    assert_eq!(from, &arabic[0].0, "{name}: one word, two fonts");
                    assert_ne!(*id, 0, "{name} style {style}");
                }
                let own = with_font(Some(name)).auto_arabic.is_none();
                let expect = if own {
                    name
                } else {
                    crate::bundled_fonts::ARABIC
                };
                assert_eq!(arabic[0].0, expect, "{name} style {style}");
                // joined: the letters between others take their own shapes
                let (joined, _) = shape("بيت");
                let apart: Vec<_> = ["ب", "ي", "ت"].map(|c| shape(c).0[0].1).into();
                assert!(
                    joined.iter().all(|g| !apart.contains(&g.1)),
                    "{name} style {style}: letters stand apart"
                );
            }
        }
    }

    #[test]
    fn atlas_uploads_only_the_changed_page_but_restores_all_after_gpu_growth() {
        let mut atlas = Atlas::new();
        atlas.shelf_y = ATLAS_SIZE;
        atlas.alloc(8, 8).unwrap();
        assert_eq!(atlas.pages.len(), 2);
        atlas.uploaded();
        assert_eq!(atlas.uploads(false).count(), 0);
        atlas.alloc(8, 8).unwrap();
        let dirty: Vec<_> = atlas.uploads(false).map(|(page, _, _)| page).collect();
        assert_eq!(dirty, vec![1], "a glyph on page 1 must not upload page 0");
        let all: Vec<_> = atlas.uploads(true).map(|(page, _, _)| page).collect();
        assert_eq!(all, vec![0, 1], "a new GPU texture needs every page");
        assert!(atlas
            .uploads(true)
            .all(|(_, _, rect)| rect == AtlasRect::PAGE));
    }

    #[test]
    fn a_new_glyph_uploads_its_own_pixels_and_not_the_page() {
        let mut atlas = Atlas::new();
        let sent = |atlas: &Atlas| atlas.uploads(false).map(|(_, _, r)| r).collect::<Vec<_>>();
        let at = |x0, y0, x1, y1| AtlasRect { x0, y0, x1, y1 };
        // a fresh texture is zeroed by the GPU, so only the white texel goes
        assert_eq!(sent(&atlas), vec![at(0, 0, 3, 3)]);
        atlas.uploaded();
        let (_, ax, ay) = atlas.alloc(10, 20).unwrap();
        assert_eq!(sent(&atlas), vec![at(ax, ay, ax + 10, ay + 20)]);
        // two glyphs before the next frame: one rectangle over both
        let (_, bx, by) = atlas.alloc(12, 30).unwrap();
        assert_eq!(sent(&atlas), vec![at(ax, ay, bx + 12, by + 30)]);
        atlas.uploaded();
        assert!(sent(&atlas).is_empty());
    }

    #[test]
    fn icons_and_flags_come_from_the_bundled_fonts() {
        let mut r = Renderer::new(1.0, &Default::default(), 0.0);
        r.family = "Consolas".into();
        let families = |r: &mut Renderer, text: &str| -> Vec<String> {
            let glyphs = glyph_families(r, text);
            glyphs.into_iter().map(|(family, _)| family).collect()
        };
        assert_eq!(families(&mut r, "\u{f09b}"), [SYMBOLS_FAMILY]);
        assert_eq!(
            families(&mut r, "🇸🇦"),
            [FLAGS_FAMILY],
            "two letters, one flag"
        );
        assert_eq!(families(&mut r, "\u{f09b} a")[1..], ["Consolas"; 2]);
        // a terminal font with icons of its own keeps them
        r.family = SYMBOLS_FAMILY.into();
        assert!(family_has(r.font_system.db(), &r.family, '\u{f09b}'));
        assert!(!family_has(r.font_system.db(), "Consolas", '\u{f09b}'));
    }

    #[test]
    fn atlas_reset_keeps_the_solid_rect_texel_out_of_glyph_slots() {
        let mut atlas = Atlas::new();
        atlas.pages.resize_with(MAX_PAGES as usize, Vec::new);
        atlas.dirty.resize(MAX_PAGES as usize, None);
        atlas.cur = MAX_PAGES - 1;
        atlas.shelf_y = ATLAS_SIZE;
        let (layer, x, y) = atlas.alloc(8, 8).unwrap();
        assert_eq!(atlas.generation, 1, "the full atlas must actually reset");
        for row in y..y + 8 {
            for col in x..x + 8 {
                let offset = ((row * ATLAS_SIZE + col) * 4) as usize;
                atlas.pages[layer as usize][offset..offset + 4].fill(0);
            }
        }
        for row in 0..3 {
            for col in 0..3 {
                let offset = ((row * ATLAS_SIZE + col) * 4) as usize;
                assert_eq!(&atlas.pages[0][offset..offset + 4], &[255; 4]);
            }
        }
    }

    #[test]
    fn atlas_reuses_every_page_after_a_reset_and_rechecks_large_slots() {
        let mut atlas = Atlas::new();
        atlas.pages.resize_with(MAX_PAGES as usize, Vec::new);
        atlas.dirty.resize(MAX_PAGES as usize, None);
        atlas.cur = MAX_PAGES - 1;
        atlas.shelf_y = ATLAS_SIZE;
        let slot = atlas.alloc(ATLAS_SIZE - 1, ATLAS_SIZE - 1).unwrap();
        assert_eq!(
            slot,
            (1, 0, 0),
            "a full-page glyph cannot cover the white texel"
        );
        assert_eq!(atlas.generation, 1);
        assert_eq!(atlas.uploads(false).count(), MAX_PAGES as usize);
        for page in 2..MAX_PAGES {
            let slot = atlas.alloc(ATLAS_SIZE - 1, ATLAS_SIZE - 1).unwrap();
            assert_eq!(slot, (page, 0, 0));
            assert_eq!(
                atlas.generation, 1,
                "reuse the cleared pages before resetting"
            );
        }
    }

    /// The atlas grows a new page when one fills, keeping earlier glyphs —
    /// instead of M10's wipe-everything reset.
    #[test]
    fn atlas_grows_pages_without_losing_earlier_glyphs() {
        let mut a = Atlas::new();
        assert_eq!(a.pages.len(), 1);
        // pack rows of tall slots until the first page must overflow. A
        // near-full-width slot per shelf forces a new shelf each alloc.
        let (w, h) = (ATLAS_SIZE - 8, 64);
        let rows_per_page = (ATLAS_SIZE / (h + 1)) as usize;
        let first = a.alloc(10, 10).unwrap();
        assert_eq!(first.0, 0, "first glyph on page 0");
        for _ in 0..rows_per_page + 1 {
            a.alloc(w, h);
        }
        assert_eq!(a.pages.len(), 2, "a second page was grown");
        assert_eq!(a.generation, 0, "no wholesale reset while under the cap");
        // page 0's white texel survived the growth (still opaque white)
        assert_eq!(&a.pages[0][0..4], &[255, 255, 255, 255]);
    }

    /// The renderer reads the batch-3 appearance from config and defaults to
    /// the historical look (theme cursor, no unfocused cursor, 1px border).
    #[test]
    fn batch_three_appearance_reads_config_with_historical_defaults() {
        let d = crate::config::UserConfig::default();
        let r = Renderer::new(1.0, &d, 0.0);
        assert_eq!(r.cursor_color_override, None);
        assert!(!r.unfocused_cursor_hollow);
        let cfg: crate::config::UserConfig =
            serde_json::from_str(r##"{"cursor_color":"#22d3ee","unfocused_cursor":"hollow"}"##)
                .unwrap();
        let r2 = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(r2.cursor_color_override, Some((0x22, 0xd3, 0xee)));
        assert!(r2.unfocused_cursor_hollow);
        // the override wins over the theme-derived colour
        assert_eq!(r2.cursor_color(), (0x22, 0xd3, 0xee));
    }

    /// Bold-as-bright lifts the normal colours to their bright equivalents
    /// only when enabled and only for bold cells; true colour is untouched.
    #[test]
    fn bold_as_bright_lifts_normal_colours_only_when_enabled() {
        let d = crate::config::UserConfig::default();
        let r = Renderer::new(1.0, &d, 0.0);
        let red = AnsiColor::Named(NamedColor::Red);
        let bg = AnsiColor::Named(NamedColor::Background);
        // off: bold red stays the normal red palette entry
        let (fg_off, _, _) = r.cell_paint(red, bg, Flags::BOLD);
        assert_eq!(fg_off, r.palette[1]);
        let cfg: crate::config::UserConfig =
            serde_json::from_str(r#"{"bold_as_bright":true}"#).unwrap();
        let r2 = Renderer::new(1.0, &cfg, 0.0);
        assert!(r2.bold_as_bright);
        let (fg_on, _, _) = r2.cell_paint(red, bg, Flags::BOLD);
        assert_eq!(fg_on, r2.palette[9], "bold red becomes bright red");
        // non-bold is untouched even when enabled
        let (fg_plain, _, _) = r2.cell_paint(red, bg, Flags::empty());
        assert_eq!(fg_plain, r2.palette[1]);
        // true colour is left alone
        let spec = AnsiColor::Spec(alacritty_terminal::vte::ansi::Rgb {
            r: 10,
            g: 20,
            b: 30,
        });
        let (fg_spec, _, _) = r2.cell_paint(spec, bg, Flags::BOLD);
        assert_eq!(fg_spec, (10, 20, 30));
        // the helper lifts indexed 0..=7 and leaves bright colours alone
        assert_eq!(brightened(AnsiColor::Indexed(1)), AnsiColor::Indexed(9));
        assert_eq!(brightened(AnsiColor::Indexed(9)), AnsiColor::Indexed(9));
        assert_eq!(
            brightened(AnsiColor::Named(NamedColor::Green)),
            AnsiColor::Named(NamedColor::BrightGreen)
        );
    }

    /// The High Contrast cell-text floor comes from config: a lower ratio
    /// leaves a dim pair closer to its raw colour than the default 4.5 does.
    #[test]
    fn min_contrast_floor_comes_from_config() {
        let d = crate::config::UserConfig::default();
        let mut r = Renderer::new(1.0, &d, 0.0);
        assert_eq!(r.min_contrast, 4.5);
        let cfg: crate::config::UserConfig =
            serde_json::from_str(r#"{"min_contrast":2.0}"#).unwrap();
        let mut r2 = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(r2.min_contrast, 2.0);
        // a dim gray on white: the 4.5 floor lifts it more than the 2.0 floor
        let dim = (120u8, 120u8, 120u8);
        let white = (255u8, 255u8, 255u8);
        let strict = r.cached_cell_contrast(dim, white);
        let lax = r2.cached_cell_contrast(dim, white);
        assert!(
            crate::a11y::contrast_ratio(strict, white) >= 4.5,
            "default floor enforced"
        );
        assert!(
            crate::a11y::contrast_ratio(lax, white) >= 2.0,
            "custom floor enforced"
        );
        assert!(
            crate::a11y::contrast_ratio(lax, white) < crate::a11y::contrast_ratio(strict, white),
            "a lower floor leaves the pair closer to raw"
        );
    }

    /// The line-height multiplier scales the terminal row height (and only
    /// the terminal metrics — the chrome face is separate).
    #[test]
    fn line_height_multiplier_scales_the_terminal_cell() {
        let d = crate::config::UserConfig::default();
        let r = Renderer::new(1.0, &d, 0.0);
        let base = r.terminal_metrics.line_height;
        let cfg: crate::config::UserConfig =
            serde_json::from_str(r#"{"line_height":1.5}"#).unwrap();
        let r2 = Renderer::new(1.0, &cfg, 0.0);
        let scaled = r2.terminal_metrics.line_height;
        assert!(scaled > base, "1.5× line height grows the row");
        assert!(
            (scaled / base - 1.5).abs() < 0.1,
            "row height tracks the multiplier: {base} -> {scaled}"
        );
        // the chrome (UI) cell height is unaffected by the terminal setting
        assert_eq!(r.ui_cell_h(), r2.ui_cell_h());
    }

    /// The renderer reads the configured weight (default 700).
    #[test]
    fn the_bold_weight_comes_from_the_config() {
        let d = crate::config::UserConfig::default();
        let r = Renderer::new(1.0, &d, 0.0);
        assert_eq!(r.bold_weight, 700);
        let cfg: crate::config::UserConfig =
            serde_json::from_str(r#"{"bold_weight":600}"#).unwrap();
        let r2 = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(r2.bold_weight, 600);
    }

    /// Digit shaping is display-only: "arabic" always converts ASCII digits to
    /// Arabic-Indic, "context" only on rows with Arabic letters, "none" keeps
    /// them. The 1:1 conversion preserves the byte→column map.
    #[test]
    fn digit_shaping_converts_display_digits_only() {
        fn cell(col: usize, c: char) -> CellInfo {
            CellInfo {
                col,
                w: 1,
                c,
                zw: None,
                fg: (1, 1, 1),
                bg: (0, 0, 0),
                style: 0,
                ul: (0, 0, 0),
            }
        }
        let digits = vec![cell(0, '1'), cell(1, '7'), cell(2, '5')];
        let none = bidi_plan(
            &digits,
            false,
            (1, 1, 1),
            None,
            ParagraphDir::Default,
            crate::config::DigitShaping::None,
        )
        .unwrap();
        assert_eq!(none.segs[0].text, "175");
        let ar = bidi_plan(
            &digits,
            false,
            (1, 1, 1),
            None,
            ParagraphDir::Default,
            crate::config::DigitShaping::Arabic,
        )
        .unwrap();
        assert_eq!(ar.segs[0].text, "١٧٥");
        assert_eq!(ar.byte_cols.last().unwrap().2, 2, "column map preserved");
        let ctx_plain = bidi_plan(
            &digits,
            false,
            (1, 1, 1),
            None,
            ParagraphDir::Default,
            crate::config::DigitShaping::Context,
        )
        .unwrap();
        assert_eq!(
            ctx_plain.segs[0].text, "175",
            "no Arabic letter: stays ASCII"
        );
        let mixed = vec![cell(0, 'م'), cell(1, '1'), cell(2, '7')];
        let ctx_ar = bidi_plan(
            &mixed,
            false,
            (1, 1, 1),
            None,
            ParagraphDir::Default,
            crate::config::DigitShaping::Context,
        )
        .unwrap();
        assert!(
            ctx_ar.segs[0].text.contains('١'),
            "Arabic row converts digits"
        );
    }

    /// The inactive-pane dim and cursor thickness come from config and
    /// default to a quarter faded and the cursor's own thickness.
    #[test]
    fn dim_and_cursor_thickness_read_config_with_historical_defaults() {
        let d = crate::config::UserConfig::default();
        let mut r = Renderer::new(1.0, &d, 0.0);
        assert_eq!(r.inactive_dim, 64);
        assert_eq!(r.cursor_thickness, 100);
        let cfg: crate::config::UserConfig =
            serde_json::from_str(r#"{"inactive_dim":80,"cursor_thickness":200}"#).unwrap();
        let r2 = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(r2.inactive_dim, 80);
        assert_eq!(r2.cursor_thickness, 200);
        // High Contrast scales the fade: default 64 -> 72, and 0 stays 0
        for (dim, want) in [(64, 72), (0, 0), (120, 135)] {
            (r.inactive_dim, r.high_contrast) = (dim, true);
            assert_eq!(r.fade(), want, "dim {dim}");
        }
    }

    /// The settings and shortcuts panels are chrome, not content: zooming
    /// the terminal font must move the text UNDER them, never inflate the
    /// panels themselves. Ctrl+wheel used to carry the whole card with it
    /// until the ledger ran off the bottom of the window.
    #[test]
    fn a_trail_stretches_toward_the_cursor_and_lands_on_it() {
        let (from, to) = ((0, 0, 10, 20), (400, 0, 10, 20));
        let flight = Trail::corners(from, to, 0.03);
        let (behind, ahead) = (flight[0][0], flight[1][0]);
        assert!(behind > 0.0 && ahead < 410.0, "{flight:?}");
        assert!(ahead - behind > 30.0, "longer than the cursor: {flight:?}");
        let (lo, hi) = Trail::span(&flight, 10.0).unwrap();
        assert!((lo, hi) == (behind, ahead), "{lo}..{hi}");
        assert!(Trail::span(&flight, 21.0).is_none());
        let landed = Trail::corners(from, to, Trail::LIFE.as_secs_f32());
        assert!((landed[0][0] - 400.0).abs() < 0.5, "{landed:?}");
    }

    #[test]
    fn typing_leaves_no_trail_and_a_flight_ends() {
        let mut r = test_renderer();
        let pane = (0, 0, 900, 600);
        let mut out = Vec::new();
        let w = r.cell_w as i32;
        for col in 0..4 {
            r.draw_trail(&mut out, pane, (col * w, 0, w, 20));
        }
        assert!(out.is_empty() && r.trail_deadline(Instant::now()).is_none());
        r.draw_trail(&mut out, pane, (40 * w, 0, w, 20));
        assert!(!out.is_empty() && r.trail_deadline(Instant::now()).is_some());
        r.trail_frame_done();
        assert!(r.trail.is_some(), "a frame that drew it goes on");
        r.trail_frame_done();
        assert!(r.trail.is_none(), "the cursor was hidden in the last one");
        r.draw_trail(&mut out, pane, (0, 0, w, 20));
        r.draw_trail(&mut out, pane, (40 * w, 0, w, 20));
        r.trail.as_mut().unwrap().at -= Trail::LIFE;
        out.clear();
        r.draw_trail(&mut out, pane, (40 * w, 0, w, 20));
        assert!(out.is_empty() && r.trail_deadline(Instant::now()).is_none());
        // the same place in another pane is not a jump
        r.draw_trail(&mut out, (900, 0, 900, 600), (900, 0, w, 20));
        assert!(out.is_empty());
    }

    #[test]
    fn large_font_sizes_are_allowed_and_still_bounded() {
        assert_eq!(clamp_font_points(18.0), 18.0);
        assert_eq!(clamp_font_points(48.0), 48.0);
        assert_eq!(clamp_font_points(72.0), 72.0);
        assert_eq!(clamp_font_points(96.0), MAX_FONT_SIZE);
        assert_eq!(clamp_font_points(4.0), MIN_FONT_SIZE);
        // Live zoom and the settings stepper use this same bound.
        assert_eq!(clamp_font_points(DEFAULT_FONT_SIZE + 56.0), 72.0);
    }

    /// A see-through terminal is see-through to the edge of its sheet, its
    /// margin included, and nothing around the sheet is.
    #[test]
    fn the_frame_is_solid_around_the_sheet_and_leaves_all_of_it() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        r.content_alpha = 128;
        let (fw, fh) = (1000, 600);
        for side in [0, 200] {
            let sheet = r.sheet_rect(fw, fh, side);
            let mut out = Vec::new();
            r.draw_frame(&mut out, fw, fh, sheet);
            let solid = c4(r.skin.frame, 255);
            let mut around = 0.0;
            for quad in out.chunks(6).take(4) {
                let edge = |i: usize, f: fn(f32, f32) -> f32, from: f32| {
                    quad.iter().map(|v| v.pos[i]).fold(from, f)
                };
                let (x0, x1) = (edge(0, f32::min, 9e9), edge(0, f32::max, 0.0));
                let (y0, y1) = (edge(1, f32::min, 9e9), edge(1, f32::max, 0.0));
                assert!(quad.iter().all(|v| v.color == solid));
                let (x, y, w, h) = sheet;
                assert!(
                    x1 <= x as f32
                        || x0 >= (x + w) as f32
                        || y1 <= y as f32
                        || y0 >= (y + h) as f32,
                    "the frame covers part of the sheet"
                );
                around += (x1 - x0) * (y1 - y0);
            }
            assert_eq!(around as i32 + sheet.2 * sheet.3, fw * fh);
        }
    }

    /// UI/UX 2a: content alpha is premultiplied for the composition surface
    /// and exactly the historical opaque color at 255.
    #[test]
    fn content_bg_is_premultiplied_and_opaque_at_255() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        assert_eq!(r.content_bg((10, 20, 30)), c4((10, 20, 30), 255));
        r.content_alpha = 128;
        let got = r.content_bg((10, 20, 30));
        let a = 128.0 / 255.0;
        assert!((got[0] - 10.0 / 255.0 * a).abs() < 1e-6);
        assert!((got[3] - a).abs() < 1e-6);
    }

    /// A toggle's track is at least 3:1 on its card in BOTH states (the OFF
    /// track is the one that used to sit too close to it). The text is
    /// `skin.rs`'s, and is tested there on every theme.
    #[test]
    fn toggle_states_clear_wcag_on_every_theme() {
        for theme in [None, Some("dark".to_string()), Some("light".to_string())] {
            let cfg = crate::config::UserConfig {
                theme: theme.clone(),
                ..Default::default()
            };
            let r = Renderer::new(1.0, &cfg, 0.0);
            let ratio = crate::a11y::contrast_ratio;
            let skin = &r.skin;
            assert!(ratio(skin.accent, skin.frame) >= 3.0, "ON track {theme:?}");
            assert!(
                ratio(r.toggle_off_track(), skin.frame) >= 3.0,
                "OFF track {theme:?}"
            );
            assert!(ratio(r.link_ink(), skin.sheet) >= 4.5, "link {theme:?}");
        }
    }

    #[test]
    fn panels_ignore_the_terminal_font_size() {
        let cfg = crate::config::UserConfig::default();
        let mut small = Renderer::new(1.0, &cfg, 0.0);
        let mut big = Renderer::new(1.0, &cfg, 14.0);
        assert!(big.cell_h > small.cell_h, "the terminal font did grow");
        assert_eq!(
            small.ui_cell_h(),
            big.ui_cell_h(),
            "chrome metrics are fixed"
        );

        let (fw, fh) = (1400usize, 900usize);
        let a = small.settings_layout(fw, fh, "");
        let b = big.settings_layout(fw, fh, "");
        assert_eq!(
            (a.card.2, a.card.3),
            (b.card.2, b.card.3),
            "card size moved"
        );
        let places = |lay: &settings::Layout| {
            let rows = lay.lines.iter();
            rows.map(|l| (l.row, l.area, l.control, l.parts.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(places(&a), places(&b), "a row moved");
        // a click reads the layout outside the chrome pass: same rects
        big.use_ui_metrics(true);
        let drawn = big.settings_layout(fw, fh, "");
        big.use_ui_metrics(false);
        assert_eq!(b.card, drawn.card, "clicks miss what is drawn");
        assert_eq!(places(&b), places(&drawn));
        assert_eq!((b.nav, b.language), (drawn.nav, drawn.language));
        // the card still clears the tab bar, which DOES follow the font
        assert!(a.card.1 >= small.tab_bar_h() as i32);
        assert!(b.card.1 >= big.tab_bar_h() as i32);

        let n = crate::keybinds::Action::ALL.len();
        let sa = small.shortcuts_layout(fw, fh, n);
        let sb = big.shortcuts_layout(fw, fh, n);
        assert_eq!((sa.card.2, sa.card.3), (sb.card.2, sb.card.3));
        assert_eq!(sa.rowh, sb.rowh);
        // and the whole shortcuts ledger still fits on screen at 29pt
        assert!(
            sb.card.1 + sb.card.3 <= fh as i32,
            "the editor runs off-screen"
        );
    }

    /// The right-click menu: every row inside the card, hit-testable, and
    /// a short window shows the rows that fit.
    #[test]
    fn the_menu_layout_lists_every_row_inside_its_card() {
        use crate::menu::Shape;
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let lay = r.menu_layout(1400, 900, &[Shape::Row; 12], 0, (700.0, 200.0), 288);
        assert_eq!(lay.rows.len(), 12);
        let (cx, cy, cw, ch) = lay.card;
        assert!(cx >= 0 && cy >= 0 && cx + cw <= 1400 && cy + ch <= 900);
        for &(_, (x, y, w, h)) in &lay.rows {
            assert!(x >= cx && y >= cy && x + w <= cx + cw && y + h <= cy + ch);
        }
        // the row under a point inside it is that row
        let (_, (x, y, w, h)) = lay.rows[3];
        assert_eq!(lay.row_at((x + w / 2) as f64, (y + h / 2) as f64), Some(3));
        // wherever the pointer is, the menu touches it: a click too low for
        // the menu to fit below and too high for it to fit above used to
        // send it to the top of the window
        for l in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
            crate::lang::set(l);
            for py in [10.0, 250.0, 450.0, 600.0, 750.0] {
                let lay = r.menu_layout(1100, 760, &[Shape::Row; 15], 0, (600.0, py), 288);
                let (x, y, w, h) = lay.card;
                assert!(y as f64 <= py && py <= (y + h) as f64, "{py}: {y} {h}");
                assert!(y >= 0 && y + h <= 760);
                let again = menu_anchor_for((x as f64, y as f64), w);
                assert_eq!(
                    r.menu_layout(1100, 760, &[Shape::Row; 15], 0, again, 288)
                        .card,
                    lay.card
                );
            }
        }
        // a window too short for all of them shows the ones that fit
        let short = r.menu_layout(1400, 160, &[Shape::Row; 12], 0, (700.0, 10.0), 288);
        assert!(short.rows.len() < 12 && !short.rows.is_empty());
        // and the rest of them once it is scrolled, never past the last
        let end = r.menu_layout(1400, 160, &[Shape::Row; 12], 99, (700.0, 10.0), 288);
        assert_eq!(end.rows.last().map(|r| r.0), Some(11));
        assert_eq!(end.card, short.card);
        // a menu whose last rows are just out of reach still scrolls to them
        let mut shapes = vec![Shape::Quick; 4];
        shapes.extend([Shape::Rule, Shape::Row, Shape::Row, Shape::Row, Shape::Row]);
        let tall = r
            .menu_layout(1400, 900, &shapes, 0, (700.0, 10.0), 288)
            .card
            .3 as usize;
        for less in [0, 10, 40, 70, 100] {
            let fh = tall + 8 - less;
            let fit = r.menu_fit(fh, &shapes);
            let first = fit.reveal(0, shapes.len() - 1);
            let lay = r.menu_layout(1400, fh, &shapes, first, (700.0, 10.0), 288);
            assert_eq!(lay.rows.last().map(|r| r.0), Some(8), "{less} px short");
            assert_eq!(fit.reveal(first, 0), 0, "and back to the quick actions");
            assert_eq!(fit.at(fit.line(fit.last())), fit.last());
        }
    }

    /// The shortcuts editor: one strip per action, never squeezed. What does
    /// not fit is a scroll away, and only what is in sight takes a click.
    #[test]
    fn the_shortcuts_scroll_to_every_action_in_any_window() {
        let n = crate::keybinds::Action::ALL.len();
        for (dpi, fw, fh) in [(1.0, 1400, 900), (1.0, 480, 360), (1.5, 480, 360)] {
            let mut r = Renderer::new(dpi, &crate::config::UserConfig::default(), 0.0);
            for i in [0, n / 2, n - 1, 3] {
                r.reveal_shortcut((fw, fh), n, i);
                let lay = r.shortcuts_layout(fw, fh, n);
                let (cx, cy, cw, ch) = lay.card;
                assert!(cx >= 0 && cy >= 0 && cx + cw <= fw as i32 && cy + ch <= fh as i32);
                assert_eq!(lay.rows.len(), n);
                assert!(lay.rowh as f32 >= r.ui_cell_h(), "a row holds its text");
                assert!(lay.rows.windows(2).all(|p| p[1].1 == p[0].1 + p[0].3));
                let (x, y, w, h) = lay.rows[i];
                let (_, vy, _, vh) = lay.view;
                assert!(y >= vy && y + h <= vy + vh, "row {i} is not in sight");
                let (mx, my) = ((x + w / 2) as f64, (y + h / 2) as f64);
                assert_eq!(lay.row_at(mx, my), Some(i));
                // the title and the keys at the foot are no rows
                assert_eq!(lay.row_at(mx, (cy + 1) as f64), None);
                assert_eq!(lay.row_at(mx, (cy + ch - 1) as f64), None);
            }
            r.scroll_shortcuts((fw, fh), n, i32::MAX);
            let lay = r.shortcuts_layout(fw, fh, n);
            assert_eq!(lay.scroll, lay.scroll_max);
            r.scroll_shortcuts((fw, fh), n, i32::MIN);
            assert_eq!(r.shortcuts_scroll, 0);
        }
    }

    #[test]
    fn session_color_is_drawn_by_chrome_and_yields_to_high_contrast() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let tab = TabInfo {
            title: "prod".into(),
            color: Some((251, 17, 83)),
            busy: false,
            attention: false,
            active: true,
            progress: None,
            icon: crate::icons::TERMINAL,
        };
        let mut out = Vec::new();
        r.draw_chrome(&mut out, 1400, 900, std::slice::from_ref(&tab), None, None);
        // on its icon, lifted only as far as it takes to be seen there
        let seen = crate::a11y::ensure_contrast((251, 17, 83), r.skin.sel, 3.0);
        assert!(out.iter().any(|v| vertex_rgb(v.color) == seen));
        r.high_contrast = true;
        out.clear();
        r.draw_chrome(&mut out, 1400, 900, &[tab], None, None);
        assert!(!out.iter().any(|v| vertex_rgb(v.color) == seen));
    }

    /// The menu button: a click on it registers, a click elsewhere on the bar
    /// does not (so settings is reachable by mouse on any keyboard layout).
    #[test]
    fn settings_button_is_clickable() {
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let w = 1000;
        let (bx, by, bw, bh) = r.settings_button_rect(w);
        // a point inside the button hits
        assert!(r.settings_button_hit(w, (bx + bw / 2) as f64, (by + bh / 2) as f64));
        // where the tabs start does not
        let start = r.flip((20, 0, 1, 1), w).0;
        assert!(!r.settings_button_hit(w, start as f64, (by + bh / 2) as f64));
        // the button is in the bar's far half
        assert!(r.flip((bx, by, bw, bh), w).0 > w as i32 / 2);
    }

    #[test]
    fn many_tabs_share_the_bar_before_any_is_hidden() {
        let r = Renderer::new(1.5, &crate::config::UserConfig::default(), 0.0);
        let titles = ["a long folder name here"; 12];
        let shown = r.tab_rects(2200, &titles, 3);
        assert_eq!(shown.len(), 12, "none is out of sight");
        let shown = r.tab_rects(1500, &titles, 3).len();
        assert!(shown >= 7, "{shown}");
        // with room to spare each has the width it asks for
        let few = r.tab_rects(3000, &titles[..2], 0);
        assert!(few.iter().all(|t| t.2 == r.tab_width(titles[0])));
        // the widest give way first
        assert_eq!(share_bar(&[(10, 100), (10, 40)], 100), [60, 40]);
        assert_eq!(share_bar(&[(10, 100), (10, 100)], 100), [50, 50]);
        assert_eq!(share_bar(&[(30, 100), (10, 100)], 45), [30, 15]);
        assert_eq!(share_bar(&[(30, 100)], 20), [20]);
        assert!(share_bar(&[], 20).is_empty());
    }

    #[test]
    fn one_tab_shows_in_the_narrowest_window() {
        for (dpi, width) in [(1.0, 360), (1.5, 540), (1.0, 480), (1.5, 640), (2.0, 720)] {
            let mut r = Renderer::new(dpi, &crate::config::UserConfig::default(), 0.0);
            let shown = r.tab_rects(width, &["Admin"], 0);
            assert_eq!(shown.len(), 1);
            r.tabs_end = r.end_of_tabs(width, &shown);
            let icon = r.px(pt::TAB_PAD + pt::TAB_ICON);
            assert!(shown[0].2 >= icon, "{dpi} {width}: {}", shown[0].2);
            let [plus, _] = r.tab_controls(width);
            let end = r.flip(plus, width).0 + plus.2;
            assert!(end <= r.flip(r.tabs_button_rect(width), width).0);
        }
    }

    #[test]
    fn tabs_that_do_not_fit_are_counted() {
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let titles = ["PowerShell"; 30];
        let shown = r.tab_rects(1100, &titles, 0).len();
        assert!(shown > 0 && shown < titles.len());
        assert_eq!(
            hidden_tabs_badge(titles.len() - shown).chars().next(),
            Some('+')
        );
        assert_eq!(hidden_tabs_badge(8), "+8");
        assert_eq!(
            hidden_tabs_badge(4000),
            "+99",
            "never wider than the button"
        );
    }

    #[test]
    fn the_search_button_is_clickable_and_clear_of_the_others() {
        const W: usize = 1000;
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for lang in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
            crate::lang::set(lang);
            let search = r.tabs_button_rect(W);
            let (x, y) = (
                (search.0 + search.2 / 2) as f64,
                (search.1 + search.3 / 2) as f64,
            );
            assert!(r.tabs_button_hit(W, x, y));
            assert!(!r.settings_button_hit(W, x, y));
            let end = |rect: Rect| r.flip(rect, W).0 + rect.2;
            let start = r.flip(search, W).0;
            assert!(end(search) <= r.flip(r.settings_button_rect(W), W).0);
            assert!(end(r.settings_button_rect(W)) <= r.flip(r.window_buttons(W)[0], W).0);
            for control in r.tab_controls(W) {
                assert!(control.2 == 0 || end(control) <= start, "{control:?}");
            }
        }
        crate::lang::set(crate::lang::Lang::Ar);
    }

    /// SGR 2 on a bright foreground used to overflow `u8 * 2` (a debug
    /// panic on the first faint character, wrapped garbage in release).
    #[test]
    fn dim_never_overflows_and_darkens() {
        assert_eq!(dim((255, 255, 255)), (170, 170, 170));
        // the measured tan foreground: every channel is above 127
        assert_eq!(dim(FG), (129, 122, 100));
        assert_eq!(dim((0, 0, 0)), (0, 0, 0));
        for c in [128u8, 200, 254] {
            let d = dim((c, c, c));
            let want = (c as u16 * 2 / 3) as u8;
            assert!(d.0 < c && d.0 == want, "dim({c}) = {d:?}, want {want}");
        }
    }

    /// The wave sits under the misspelled word of an Arabic sentence, where
    /// the shaped layout put it, and under nothing else.
    #[test]
    fn a_misspelled_word_is_waved_where_it_is_drawn() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 40, rows: 4 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        let rule = "─".repeat(40);
        p.advance(&mut t, format!("❯\u{a0}فلم teh حلص\r\n{rule}").as_bytes());
        let mut frame = crate::pane_frame::PaneFrame::new();
        frame.capture_grid(&t);
        frame.claude = true;
        let word = crate::spell::scan(&frame).words.remove(0);
        assert_eq!(word.word, "teh");
        frame.spell = vec![word];
        let rect = (0, 0, 800, 200);
        let view = PaneView {
            rect,
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: true,
            claude_from: None,
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let red = c4(spell_underline(r.bg), 255);
        let mut out = Vec::new();
        r.draw_pane_with_selection(&mut out, &view, &frame, None);
        let wave: Vec<_> = out.iter().filter(|v| v.color == red).collect();
        let x0 = wave.iter().map(|v| v.pos[0]).fold(f32::MAX, f32::min);
        let x1 = wave.iter().map(|v| v.pos[0]).fold(0.0, f32::max);
        let boxes: Vec<_> = (6..9)
            .flat_map(|c| r.cell_geometry[&(rect, 0, c)].clone())
            .collect();
        let left = boxes.iter().map(|b| b.0).min().unwrap() as f32;
        let right = boxes.iter().map(|b| b.0 + b.1).max().unwrap() as f32;
        assert!(
            (x0 - left).abs() <= 2.0 && (x1 - right).abs() <= 2.0,
            "wave {x0}..{x1}, word {left}..{right}"
        );
        frame.spell.clear();
        out.clear();
        r.draw_pane_with_selection(&mut out, &view, &frame, None);
        assert!(out.iter().all(|v| v.color != red));
    }

    /// The suggestion is painted after what is typed, also behind an Arabic
    /// folder name, and the cells under it stay as they were.
    #[test]
    fn a_suggestion_is_painted_after_the_cursor() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 40, rows: 3 };
        for prompt in ["C:\\>git", "C:\\مشروع>git"] {
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let mut p: Processor = Processor::new();
            p.advance(&mut t, prompt.as_bytes());
            let mut frame = crate::pane_frame::PaneFrame::new();
            frame.capture_grid(&t);
            let view = PaneView {
                rect: (0, 0, 800, 200),
                focused: false,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: false,
                claude: false,
                claude_from: None,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            let grey = c4(faded(r.fg, r.bg), 255);
            let mut xs = |frame: &crate::pane_frame::PaneFrame, grey_only: bool| {
                let mut out = Vec::new();
                r.draw_pane_with_selection(&mut out, &view, frame, None);
                out.iter()
                    .filter(|v| (v.color == grey) == grey_only)
                    .map(|v| v.pos[0])
                    .collect::<Vec<f32>>()
            };
            assert!(xs(&frame, true).is_empty(), "{prompt}");
            let typed_end = xs(&frame, false).into_iter().fold(0.0, f32::max);
            frame.ghost = " status".into();
            let ghost = xs(&frame, true);
            let from = ghost.iter().copied().fold(f32::MAX, f32::min);
            assert!(from + 1.0 >= typed_end, "{prompt}: {from} < {typed_end}");
            assert_eq!(frame.cells.iter().filter(|c| c.c == 's').count(), 0);

            // the branch: at the far end, and gone when the row is needed
            frame.ghost.clear();
            frame.branch = "main".into();
            assert!(
                xs(&frame, true).is_empty(),
                "{prompt}: no prompt, no branch"
            );
            frame.input_at = Some((0, 4));
            let branch = xs(&frame, true);
            let from = branch.iter().copied().fold(f32::MAX, f32::min);
            assert!(from > typed_end, "{prompt}: {from} < {typed_end}");
            frame.ghost = "long".repeat(8);
            let both = xs(&frame, true);
            frame.branch.clear();
            assert_eq!(both, xs(&frame, true), "{prompt}: the text comes first");
        }
    }

    /// Underline on an Arabic row used to vanish: the BiDi path shaped the
    /// text and drew no decorations at all. It must emit underline rects,
    /// placed through the layout (so they sit under the RTL glyphs).
    #[test]
    fn underline_survives_on_a_bidi_row() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 30, rows: 3 };
        let count_rows = |r: &mut Renderer, bytes: &[u8]| -> usize {
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let mut p: Processor = Processor::new();
            p.advance(&mut t, bytes);
            let mut out = Vec::new();
            let view = PaneView {
                rect: (0, 0, 600, 90),
                focused: false,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: false,
                claude: false,
                claude_from: None,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            // an underline is a solid quad (page 0, white texel) th px tall
            let th = (r.cell_h / 14.0).max(1.0) as i32;
            r.draw_pane(&mut out, &view, &t);
            out.chunks(6)
                .filter(|q| {
                    q[0].layer == 0.0
                        && q[0].uv == [WHITE_UV, WHITE_UV]
                        && (q[5].pos[1] - q[0].pos[1]).round() as i32 == th
                })
                .count()
        };
        let plain = count_rows(&mut r, "\u{645}\u{631}\u{62d}\u{628}\u{627}".as_bytes());
        let underlined = count_rows(
            &mut r,
            "\x1b[4m\u{645}\u{631}\u{62d}\u{628}\u{627}\x1b[0m".as_bytes(),
        );
        assert!(
            underlined > plain,
            "no underline quads on the Arabic row ({underlined} vs {plain})"
        );
    }

    /// A smooth scroll that has landed on a whole line draws an Arabic and
    /// Hebrew row the same way a `Scroll::Delta` of those lines does. While
    /// the fraction is still on screen the shaped boxes (x, width, RTL) do
    /// not move; only the pixels do.
    #[test]
    fn settled_smooth_scroll_matches_the_whole_line_bidi_frame() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::grid::{Dimensions, Scroll};
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 40, rows: 4 };
        let bytes: String = [
            "latin-aaa\r\n",
            "مرحبا واحد\r\n",
            "latin-bbb\r\n",
            "שלום שתיים\r\n",
            "latin-ccc\r\n",
            "مرحبا ثلاثة\r\n",
            "latin-ddd\r\n",
            "שלום ארבע\r\n",
        ]
        .concat();
        let term = || {
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let mut parser: Processor = Processor::new();
            parser.advance(&mut t, bytes.as_bytes());
            t
        };
        let pane = (0, 0, 800, 200);
        type SpanBox = (i32, i32, bool);
        type RowGeom = ((usize, usize), Vec<SpanBox>);
        let frame = |renderer: &mut Renderer, term: &Term<VoidListener>, scroll_px: i32| {
            let mut out = Vec::new();
            let view = PaneView {
                rect: pane,
                focused: false,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: false,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                scroll_px,
                peek_dir: ParagraphDir::Default,
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            };
            renderer.draw_pane(&mut out, &view, term);
            let mut geom: Vec<RowGeom> = renderer
                .cell_geometry
                .iter()
                .filter(|((_, row, _), _)| *row != crate::scroll::PEEK_ROW)
                .map(|((_, row, col), spans)| ((*row, *col), spans.clone()))
                .collect();
            geom.sort_by_key(|entry| entry.0);
            (out, geom)
        };
        let same_quads = |a: &[crate::gpu::Vertex], b: &[crate::gpu::Vertex]| {
            a.len() == b.len()
                && a.iter().zip(b).all(|(p, q)| {
                    p.pos == q.pos && p.uv == q.uv && p.layer == q.layer && p.color == q.color
                })
        };

        let mut held = term();
        let (whole_now, geom_now) = frame(&mut renderer, &held, 0);
        let shift = crate::scroll::offset_px(0.5, renderer.cell_h);
        assert!(shift > 0, "half a line must be a visible pixel offset");
        let (_shifted, geom_shifted) = frame(&mut renderer, &held, shift);
        assert_eq!(
            geom_shifted, geom_now,
            "a fractional offset moved the Arabic/Hebrew shaping"
        );
        assert!(
            geom_now.iter().any(|(_, spans)| spans.iter().any(|s| s.2)),
            "the row was not shaped as RTL"
        );
        // settling the same half plus another half is one whole line
        let history = held.grid().history_size() as i32;
        assert!(history >= 1);
        let mut smooth = crate::scroll::PaneScroll::default();
        let mut offset = smooth.apply_pixels(0, history, 0.5);
        assert!(smooth.subline > 0.0);
        offset = smooth.apply_pixels(offset, history, 0.5);
        assert_eq!(smooth.subline, 0.0);
        assert_eq!(offset, 1);
        assert_eq!(crate::scroll::offset_px(smooth.subline, renderer.cell_h), 0);
        held.scroll_display(Scroll::Delta(offset));
        let (settled, geom_settled) = frame(&mut renderer, &held, 0);

        let mut jumped = term();
        jumped.scroll_display(Scroll::Delta(1));
        let (whole_line, geom_line) = frame(&mut renderer, &jumped, 0);
        assert!(
            same_quads(&settled, &whole_line),
            "settled smooth scroll diverged from a one-line wheel"
        );
        assert_eq!(geom_settled, geom_line);
        assert!(
            !same_quads(&settled, &whole_now),
            "scrolling one line should reveal a different row"
        );
    }

    /// The history line peeking in keeps its SCP direction, and a search hit
    /// on that line is drawn in the sliver.
    #[test]
    fn the_peek_row_keeps_its_paragraph_direction_and_search_hit() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::index::{Column, Line, Point};
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 40, rows: 4 };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(
            &mut term,
            "aaa\r\nbbb\r\nA\u{645}\u{631}\u{62d}\u{628}\u{627}\r\nccc\r\nddd\r\neee\r\n"
                .as_bytes(),
        );
        let above = &term.grid()[Line(-1)];
        assert_eq!(above[Column(0)].c, 'A', "the peek line is the mixed row");
        let shift = 12;
        let pane = (0, 40, 800, 160);
        let draw = |renderer: &mut Renderer, dir: ParagraphDir, search: bool| {
            let start = Point::new(Line(-1), Column(0));
            let end = Point::new(Line(-1), Column(2));
            let range = start..=end;
            let mut out = Vec::new();
            let view = PaneView {
                rect: pane,
                focused: false,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: false,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                search_match: search.then_some(&range),
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                scroll_px: shift,
                peek_dir: dir,
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            };
            renderer.draw_pane(&mut out, &view, &term);
            let geom: Vec<(i32, i32, bool)> = renderer
                .cell_geometry
                .iter()
                .filter(|((_, row, _), _)| *row == crate::scroll::PEEK_ROW)
                .flat_map(|(_, spans)| spans.iter().copied())
                .collect();
            let top = out
                .chunks(6)
                .filter(|q| q[0].pos[1] < pane.1 as f32 + shift as f32)
                .count();
            (geom, top, out.len())
        };
        let (ltr, _, _) = draw(&mut renderer, ParagraphDir::Default, false);
        let (rtl, _, _) = draw(&mut renderer, ParagraphDir::Rtl, false);
        assert!(!ltr.is_empty(), "the peek row was not shaped");
        assert_ne!(ltr, rtl, "an SCP RTL stamp must move the mixed peek row");
        let (_, plain, _) = draw(&mut renderer, ParagraphDir::Default, false);
        let (_, hit, _) = draw(&mut renderer, ParagraphDir::Default, true);
        assert!(
            hit > plain,
            "the search hit on the peek row added no quads ({hit} vs {plain})"
        );
    }

    /// The history line peeking in keeps its SGR 58 underline colour, as the
    /// same line does once it scrolls fully into the viewport.
    #[test]
    fn the_peek_row_keeps_its_underline_colour() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 30, rows: 3 };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(
            &mut term,
            "\x1b[4;58;2;255;0;0mabcdef\x1b[0m\r\nb\r\nc\r\nd".as_bytes(),
        );
        let shift = renderer.cell_h as i32 - 1;
        let mut out = Vec::new();
        let view = PaneView {
            rect: (0, 0, 600, 90),
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: shift,
            peek_dir: ParagraphDir::Default,
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
        };
        renderer.draw_pane(&mut out, &view, &term);
        let red = [1.0, 0.0, 0.0, 1.0];
        assert!(
            out.chunks(6)
                .any(|q| q[0].uv == [WHITE_UV, WHITE_UV] && q[0].color == red),
            "the peek row drew its underline without the SGR 58 colour"
        );
    }

    /// SGR 4:x draws its own shape and SGR 58 its own colour, on grid rows
    /// and on BiDi rows alike. Strikethrough keeps the text colour.
    #[test]
    fn underline_kinds_and_colour_draw_their_own_shapes() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let size = crate::term::TermSize { cols: 30, rows: 3 };
        // (y, colour) of every solid th-tall quad: underline and strike pieces
        let quads = |r: &mut Renderer, bytes: &str| -> Vec<(i32, [f32; 4])> {
            let mut t = Term::new(Config::default(), &size, VoidListener);
            let mut p: Processor = Processor::new();
            p.advance(&mut t, bytes.as_bytes());
            let mut out = Vec::new();
            let view = PaneView {
                rect: (0, 0, 600, 90),
                focused: false,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: false,
                claude: false,
                claude_from: None,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            let th = (r.cell_h / 14.0).max(1.0) as i32;
            r.draw_pane(&mut out, &view, &t);
            out.chunks(6)
                .filter(|q| {
                    q[0].layer == 0.0
                        && q[0].uv == [WHITE_UV, WHITE_UV]
                        && (q[5].pos[1] - q[0].pos[1]).round() as i32 == th
                })
                .map(|q| (q[0].pos[1].round() as i32, q[0].color))
                .collect()
        };
        let rows = |q: &[(i32, [f32; 4])]| {
            let mut ys: Vec<i32> = q.iter().map(|&(y, _)| y).collect();
            ys.sort_unstable();
            ys.dedup();
            ys.len()
        };
        let text = "abcdefgh\x1b[0m";
        let single = quads(&mut r, &format!("\x1b[4m{text}"));
        assert_eq!((single.len(), rows(&single)), (1, 1), "single: one bar");
        let double = quads(&mut r, &format!("\x1b[4:2m{text}"));
        assert_eq!((double.len(), rows(&double)), (2, 2), "double: two bars");
        let curly = quads(&mut r, &format!("\x1b[4:3m{text}"));
        assert!(rows(&curly) >= 2, "curly: the wave leaves one row");
        let dotted = quads(&mut r, &format!("\x1b[4:4m{text}"));
        let dashed = quads(&mut r, &format!("\x1b[4:5m{text}"));
        assert_eq!((rows(&dotted), rows(&dashed)), (1, 1));
        assert!(
            dotted.len() > dashed.len() && dashed.len() > 1,
            "dots outnumber dashes, both are broken ({} / {})",
            dotted.len(),
            dashed.len()
        );

        let red = [1.0, 0.0, 0.0, 1.0];
        let coloured = quads(&mut r, &format!("\x1b[4;58;2;255;0;0m{text}"));
        assert!(!coloured.is_empty() && coloured.iter().all(|&(_, c)| c == red));
        let struck = quads(&mut r, &format!("\x1b[9;58;2;255;0;0m{text}"));
        assert!(!struck.is_empty() && struck.iter().all(|&(_, c)| c != red));
        let arabic = quads(
            &mut r,
            "\x1b[4:3;58;2;255;0;0m\u{645}\u{631}\u{62d}\u{628}\u{627}\x1b[0m",
        );
        assert!(rows(&arabic) >= 2, "curly on the BiDi path");
        assert!(
            arabic.iter().all(|&(_, c)| c == red),
            "colour on the BiDi path"
        );
    }

    /// The top-right bar draws for any text, and widens for a text longer
    /// than its 34-cell floor instead of letting it run out of the box.
    #[test]
    fn changing_only_arabic_letter_colors_preserves_connected_glyph_forms() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut cells: Vec<_> = "بببب"
            .chars()
            .enumerate()
            .map(|(col, c)| CellInfo {
                col,
                c,
                w: 1,
                zw: None,
                fg: FG,
                bg: BG,
                style: 0,
                ul: FG,
            })
            .collect();
        let shape = |r: &mut Renderer, cells: &[CellInfo]| {
            r.cache_hot.clear();
            r.cache_cold.clear();
            r.draw_line_bidi(
                &mut Vec::new(),
                (0, 0, 1000, 100),
                0,
                0,
                1000,
                cells,
                false,
                None,
                ParagraphDir::Default,
                None,
                true,
            );
            r.cache_hot
                .values()
                .flat_map(|cached| cached.buffer.layout_runs())
                .flat_map(|line| line.glyphs.iter())
                .map(|g| (g.start, g.end, g.font_id, g.glyph_id))
                .collect::<Vec<_>>()
        };
        let mono = shape(&mut r, &cells);
        assert!(
            mono.iter()
                .map(|g| g.3)
                .collect::<std::collections::HashSet<_>>()
                .len()
                >= 3,
            "a connected beh word must use initial/medial/final forms: {mono:?}"
        );
        for cell in &mut cells {
            if cell.col % 2 == 0 {
                cell.fg = (255, 80, 80);
            }
        }
        let colored = shape(&mut r, &cells);
        assert_eq!(
            colored, mono,
            "syntax colors must not disconnect Arabic letters"
        );
    }

    #[test]
    fn arabic_search_bar_keeps_the_count_plus_after_its_digits() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let tail = crate::search_tail(crate::SearchStatus::Counted(crate::SearchCount {
            at: None,
            total: 1000,
            capped: true,
        }));
        let text = tail.clone();
        let corner = Corner::Find {
            query: "HISTORY-OLD-",
            regex: false,
            count: tail,
        };
        r.draw_chrome(&mut Vec::new(), 1600, 600, &[], Some(corner), None);
        let run = r
            .cache_hot
            .iter()
            .find(|(key, _)| key.0.iter().any(|seg| seg.text == text))
            .map(|(_, run)| run)
            .expect("actual chrome run");
        let x = |byte| {
            run.buffer
                .layout_runs()
                .flat_map(|line| line.glyphs.iter())
                .find(|g| g.start <= byte && byte < g.end)
                .unwrap()
                .x
        };
        assert!(x(text.find("1000").unwrap()) < x(text.rfind('+').unwrap()));
    }

    #[test]
    fn the_search_has_the_right_corner_and_buttons_that_take_clicks() {
        for lang in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
            crate::lang::set(lang);
            for (dpi, width) in [(1.0, 360), (1.0, 1200), (1.5, 700), (2.0, 2400)] {
                let r = Renderer::new(dpi, &crate::config::UserConfig::default(), 0.0);
                let lay = r.find_layout(width);
                let (x, y, w, h) = lay.card;
                assert!(x >= 0 && x + w <= width as i32);
                assert!(x + w / 2 > width as i32 / 2 || w * 2 > width as i32);
                let mut all = vec![lay.field];
                all.extend(lay.buttons.iter().copied().filter(|b| b.2 > 0));
                assert!(lay.buttons[3].2 > 0, "it can always be closed");
                for (i, a) in all.iter().enumerate() {
                    assert!(a.0 >= x && a.0 + a.2 <= x + w && a.1 >= y && a.1 + a.3 <= y + h);
                    for b in &all[..i] {
                        assert!(a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0, "{a:?} on {b:?}");
                    }
                }
                for (i, b) in lay.buttons.iter().enumerate().filter(|(_, b)| b.2 > 0) {
                    let at = ((b.0 + b.2 / 2) as f64, (b.1 + b.3 / 2) as f64);
                    assert_eq!(lay.hit(at.0, at.1), Some(Some(i)));
                }
                assert_eq!(lay.hit((x - 5) as f64, (y + 5) as f64), None);
                let mid = (lay.field.0 + lay.field.2 / 2) as f64;
                assert_eq!(lay.hit(mid, (y + h / 2) as f64), Some(None));
            }
            // the panel is painted over the card and hit before it
            for (width, side_w) in [(1100, 260), (1100, 495), (500, 260)] {
                let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
                r.side_w = side_w;
                let (panel, ..) = r
                    .side_geo(side_w, (width, 700), crate::side::Section::Tabs, false)
                    .panel;
                let (x, _, w, _) = r.find_layout(width as usize).card;
                assert!(x + w <= panel || x >= panel + side_w, "{width} {side_w}");
                assert!(x >= 0 && x + w <= width);
            }
        }
        crate::lang::set(crate::lang::Lang::Ar);
    }

    #[test]
    fn every_hit_in_view_is_found_by_place() {
        use alacritty_terminal::index::{Column, Line, Point};
        let at = |l, c| Point::new(Line(l), Column(c));
        let all = [
            at(0, 2)..=at(0, 4),
            at(1, 8)..=at(2, 1),
            at(4, 0)..=at(4, 0),
        ];
        for (point, inside) in [
            (at(0, 1), false),
            (at(0, 2), true),
            (at(0, 4), true),
            (at(0, 5), false),
            (at(1, 9), true),
            (at(2, 1), true),
            (at(2, 2), false),
            (at(4, 0), true),
            (at(5, 0), false),
        ] {
            assert_eq!(in_a_match(&all, point), inside, "{point:?}");
        }
        assert!(!in_a_match(&[], at(0, 0)));
    }

    /// A tab with OSC 9;4 progress draws its bar (track + fill) and the
    /// fill follows the percent; an error is red, indeterminate is full width.
    #[test]
    fn tab_bar_draws_agent_progress() {
        use crate::term::{Progress, ProgressState};
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let tab = |p: Option<Progress>| TabInfo {
            title: "claude".into(),
            color: None,
            busy: false,
            attention: false,
            active: true,
            progress: p,
            icon: crate::icons::TERMINAL,
        };
        // the bar's quads: 2px tall, on the tab's bottom edge (track, then fill)
        let (_, y, _, h) = r.tab_face(0, 0);
        let bar_y = (y + h - 2) as f32;
        let skin = r.skin;
        let quads = |r: &mut Renderer, p: Option<Progress>| -> Vec<(f32, [f32; 4])> {
            let mut out = Vec::new();
            r.draw_chrome(&mut out, 800, 400, &[tab(p)], None, None);
            out.chunks(6)
                .filter(|q| q[0].pos[1] == bar_y && q[5].pos[1] - q[0].pos[1] == 2.0)
                .map(|q| (q[1].pos[0] - q[0].pos[0], q[0].color))
                .collect()
        };
        assert!(quads(&mut r, None).is_empty(), "no bar without progress");
        let half = quads(
            &mut r,
            Some(Progress {
                state: ProgressState::Normal,
                percent: 50,
            }),
        );
        let full = quads(
            &mut r,
            Some(Progress {
                state: ProgressState::Normal,
                percent: 100,
            }),
        );
        assert_eq!(half.len(), 2, "track + fill");
        let (w50, _) = half[1];
        let (w100, c100) = full[1];
        assert!((w100 - 2.0 * w50).abs() <= 2.0, "50%={w50} 100%={w100}");
        assert_eq!(w100, full[0].0, "100% fills the track");
        assert_eq!(c100, c4(skin.accent, 255), "working = the accent");
        let err = quads(
            &mut r,
            Some(Progress {
                state: ProgressState::Error,
                percent: 30,
            }),
        );
        assert_eq!(err[1].1, c4(skin.danger, 255), "error = red");
        let ind = quads(
            &mut r,
            Some(Progress {
                state: ProgressState::Indeterminate,
                percent: 0,
            }),
        );
        assert_eq!(ind[1].0, ind[0].0, "indeterminate spans the track");
        assert_eq!(
            progress_label(Progress {
                state: ProgressState::Paused,
                percent: 5
            }),
            "⏸ 5%"
        );
    }

    /// Phase C2: an engaged tab drag draws a 2px insertion caret at
    /// `drag_tab_x`; clearing the field on release removes it.
    #[test]
    fn tab_bar_draws_the_drag_insertion_caret() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let (_, top, _, h) = r.tab_face(0, 0);
        let (top, h) = (top as f32, h as f32);
        let carets = |r: &mut Renderer| -> Vec<f32> {
            let tab = TabInfo {
                title: "بيان".into(),
                color: None,
                busy: false,
                attention: false,
                active: true,
                progress: None,
                icon: crate::icons::TERMINAL,
            };
            let mut out = Vec::new();
            r.draw_chrome(&mut out, 800, 400, &[tab], None, None);
            out.chunks(6)
                .filter(|q| {
                    q[0].pos[1] == top
                        && q[1].pos[0] - q[0].pos[0] == 2.0
                        && q[5].pos[1] - q[0].pos[1] == h
                })
                .map(|q| q[0].pos[0])
                .collect()
        };
        assert!(carets(&mut r).is_empty(), "no caret without a drag");
        r.drag_tab_x = Some(120);
        assert_eq!(
            carets(&mut r),
            vec![119.0],
            "caret at the slot's leading edge"
        );
        r.drag_tab_x = None;
        assert!(carets(&mut r).is_empty(), "caret cleared on release");
    }

    /// The mark of an administrator window is a warning, so it is in the bar
    /// with one tab and with more than fit, whichever way the bar runs.
    #[test]
    fn the_administrator_mark_has_its_place_in_both_directions() {
        use crate::lang::Lang;
        for lang in [Lang::Ar, Lang::En] {
            crate::lang::set(lang);
            let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
            for (count, width) in [(1, 620), (4, 620), (12, 620), (12, 1280)] {
                let tabs: Vec<_> = (0..count)
                    .map(|i| TabInfo {
                        title: "project folder".into(),
                        color: None,
                        busy: false,
                        attention: false,
                        active: i == 0,
                        progress: None,
                        icon: crate::icons::TERMINAL,
                    })
                    .collect();
                let warn = c4(r.skin.warn, 255);
                let mut out = Vec::new();
                let label = crate::elevate::title_badge(true);
                r.draw_chrome(&mut out, width, 400, &tabs, None, label);
                let mark: Vec<_> = (out.iter().filter(|v| v.color == warn))
                    .map(|v| v.pos[0])
                    .collect();
                assert!(!mark.is_empty(), "{lang:?}: {count} tabs in {width}");
                let search = r.tabs_button_rect(width);
                for b in (r.tab_controls(width).into_iter().chain([search])).filter(|b| b.2 > 0) {
                    let (from, to) = (b.0 as f32, (b.0 + b.2) as f32);
                    assert!(mark.iter().all(|x| *x <= from || *x >= to), "{lang:?}");
                }
            }
        }
        crate::lang::set(Lang::Ar);
    }

    /// In a search field the caret is where the next letter goes: at the end
    /// of what is typed, on the side that text runs to, and a long text shows
    /// its last letter.
    #[test]
    fn the_search_caret_follows_the_text_that_is_typed() {
        use crate::lang::Lang;
        let rect = (0, 0, 400, 36);
        for lang in [Lang::Ar, Lang::En] {
            crate::lang::set(lang);
            let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
            let accent = c4(r.skin.accent, 255);
            for (query, end_is_right) in [("cargo run", true), ("تبويب جديد", false)] {
                for times in [1, 12] {
                    let query = vec![query; times].join(" ");
                    let mut out = Vec::new();
                    r.search_field(&mut out, rect, &query, "", true);
                    let ink = c4(r.skin.text, 255);
                    let xs = |c: [f32; 4]| -> Vec<f32> {
                        (out.iter().filter(|v| v.color == c))
                            .map(|v| v.pos[0])
                            .collect()
                    };
                    let (caret, text) = (xs(accent)[0], xs(ink));
                    let left = text.iter().copied().fold(f32::MAX, f32::min);
                    let right = text.iter().copied().fold(f32::MIN, f32::max);
                    let (near, far) = if end_is_right {
                        (right, left)
                    } else {
                        (left, right)
                    };
                    assert!(
                        (caret - near).abs() < 6.0 && (caret - far).abs() > 20.0,
                        "{lang:?} {query}: caret {caret}, text {left} to {right}"
                    );
                }
            }
        }
        crate::lang::set(Lang::Ar);
    }

    /// Phase C3a: a pane swap drag outlines the target pane with a 2px
    /// border; clearing the field removes it.
    #[test]
    fn chrome_outlines_the_pane_swap_target() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let strips = |r: &mut Renderer| -> Vec<(f32, f32, f32, f32)> {
            let tab = TabInfo {
                title: "x".into(),
                color: None,
                busy: false,
                attention: false,
                active: true,
                progress: None,
                icon: crate::icons::TERMINAL,
            };
            let mut out = Vec::new();
            r.draw_chrome(&mut out, 800, 400, &[tab], None, None);
            out.chunks(6)
                .map(|q| {
                    (
                        q[0].pos[0],
                        q[0].pos[1],
                        q[1].pos[0] - q[0].pos[0],
                        q[5].pos[1] - q[0].pos[1],
                    )
                })
                .filter(|&t| {
                    t == (10.0, 40.0, 200.0, 2.0)
                        || t == (10.0, 138.0, 200.0, 2.0)
                        || t == (10.0, 40.0, 2.0, 100.0)
                        || t == (208.0, 40.0, 2.0, 100.0)
                })
                .collect()
        };
        assert!(strips(&mut r).is_empty(), "no outline without a drag");
        r.pane_swap_rect = Some((10, 40, 200, 100));
        assert_eq!(strips(&mut r).len(), 4, "four border strips");
        r.pane_swap_rect = None;
        assert!(strips(&mut r).is_empty(), "outline cleared on release");
    }

    /// The quick actions share the menu's first line, a rule is thin, and
    /// the first quick action is where reading starts.
    #[test]
    fn quick_actions_share_one_line_and_a_rule_is_thin() {
        use crate::menu::Shape::{Quick, Row, Rule};
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for lang in [crate::lang::Lang::Ar, crate::lang::Lang::En] {
            crate::lang::set(lang);
            let shapes = [Quick, Quick, Quick, Rule, Row, Row];
            let lay = r.menu_layout(1400, 900, &shapes, 0, (700.0, 200.0), 288);
            let at: Vec<Rect> = lay.rows.iter().map(|r| r.1).collect();
            assert!(at[..3].iter().all(|q| q.1 == at[0].1 && q.3 == at[0].3));
            assert_eq!(at[0].0 < at[1].0, !crate::lang::rtl());
            assert_eq!(at[3].1, at[0].1 + at[0].3);
            assert!(at[3].3 * 2 < at[4].3);
            assert_eq!(at[5].1, at[4].1 + at[4].3);
            let (_, y, _, h) = lay.card;
            assert!(at[5].1 + at[5].3 < y + h);
        }
        crate::lang::set(crate::lang::Lang::Ar);
    }

    /// A menu is as wide as its words are in this language: Russian and German
    /// used to be cut by a width that fitted Arabic and English.
    #[test]
    fn no_menu_label_is_cut_in_any_language() {
        use crate::lang::{set, Lang};
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let keymap = crate::keybinds::effective_map(&crate::config::UserConfig::default());
        for lang in Lang::ALL {
            set(lang);
            r.language_changed();
            let menu = crate::context_menu_rows(true, 2, false, false, true);
            let history = crate::menu::HISTORY.iter();
            let history = history.map(|&a| (crate::PaletteRow::Builtin(a), a.label().to_string()));
            for (listed, quick) in [(menu, true), (history.collect::<Vec<_>>(), false)] {
                let shapes = crate::menu::shapes(&listed, quick);
                let hints: Vec<_> = (listed.iter())
                    .map(|(row, _)| crate::row_shortcut(&keymap, row))
                    .collect();
                let end = |row: &crate::PaletteRow| match row {
                    crate::PaletteRow::Sub(_) => MenuEnd::Arrow,
                    _ => MenuEnd::Nothing,
                };
                let needs: Vec<_> = (listed.iter().zip(&hints).zip(shapes))
                    .map(|(((row, label), hint), shape)| MenuNeed {
                        label,
                        hint,
                        end: end(row),
                        quick: shape == crate::menu::Shape::Quick,
                    })
                    .collect();
                let width = r.menu_width(&needs);
                r.use_ui_metrics(true);
                let quicks = needs.iter().filter(|n| n.quick).count().max(1) as i32;
                let inner = width - r.px(pt::MENU_PAD) * 2;
                for need in &needs {
                    let tail = match need.end {
                        MenuEnd::Arrow => r.px(pt::ICON) + (r.cell_h * 0.5).round() as i32,
                        _ => r.hint_width(need.hint),
                    };
                    let room = inner - r.px(20.0) - tail - r.em(pt::ICON) - r.px(11.0);
                    // a quick action's name may be narrowed by a fifth
                    let (room, size) = match need.quick {
                        true => ((inner / quicks - r.px(4.0)) * 5 / 4, QUICK_TEXT),
                        false => (room, 1.0),
                    };
                    let saved = r.apply_panel_fit(size);
                    let seg = [Seg::plain(need.label, r.fg)];
                    let wide = r.measure(&seg, true).ceil() as i32;
                    r.restore_panel(saved);
                    assert!(wide <= room, "{lang:?}: {} {wide} in {room}", need.label);
                }
                r.use_ui_metrics(false);
            }
        }
        set(Lang::Ar);
    }

    /// Tamil in Windows' font is wider than any script in the fonts here.
    #[test]
    fn long_first_actions_widen_a_menu_past_its_limit() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let label = "Select everything there is in here";
        let need = || MenuNeed {
            label,
            hint: "",
            end: MenuEnd::Nothing,
            quick: true,
        };
        let width = r.menu_width(&[need(), need(), need(), need()]);
        let cell = (width - r.px(pt::MENU_PAD) * 2) / 4 - r.px(4.0);
        let wide = r.ui_width(&[Seg::plain(label, (0, 0, 0))]) as f32 * QUICK_TEXT;
        assert!(width > r.em(520.0), "{width}");
        assert!(wide <= cell as f32 * 1.25, "{wide} in {cell}");
    }

    /// M44: a hint chip draws at its column on a grid row, and clearing the
    /// chips removes it — the overlay costs nothing on a still frame.
    #[test]
    fn hint_chips_draw_at_their_cell_and_clear() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let verts = |r: &mut Renderer| -> usize {
            let tab = TabInfo {
                title: "x".into(),
                color: None,
                busy: false,
                attention: false,
                active: true,
                progress: None,
                icon: crate::icons::TERMINAL,
            };
            let mut out = Vec::new();
            r.draw_chrome(&mut out, 800, 400, &[tab], None, None);
            out.len()
        };
        let base = verts(&mut r);
        r.hint_chips = vec![((10, 40, 200, 100), 0, 2, "a".into(), true)];
        assert!(verts(&mut r) > base, "chip drawn while armed");
        r.hint_chips = Vec::new();
        assert_eq!(verts(&mut r), base, "chip cleared with the hints");
    }

    /// The chrome's cell is smaller than the terminal's at most font sizes.
    /// Chips measured with it drifted from their words, right and down.
    #[test]
    fn hint_chips_lie_on_the_terminals_grid() {
        let config = crate::config::UserConfig {
            font_size: Some(24.0),
            ..Default::default()
        };
        let mut r = Renderer::new(1.5, &config, 0.0);
        let (cell_w, cell_h) = (r.cell_w, r.cell_h);
        assert!((r.ui_cell_w() - cell_w).abs() > 1.0, "the cells differ");
        r.hint_chips = vec![((0, 0, 1900, 900), 10, 50, "a".into(), true)];
        r.use_ui_metrics(true);
        let mut out = Vec::new();
        r.draw_hint_chips(&mut out, (0, 0, 1920, 1080));
        let at = out[0].pos;
        assert_eq!(at[0], (50.0 * cell_w).round());
        assert_eq!(at[1], (10.0 * cell_h).round());
        assert_eq!(out[4].pos[1] - at[1], cell_h.ceil());
        assert_ne!(r.cell_w, cell_w, "the chrome goes on in its own metrics");
    }

    /// Lines that went by are let go; what is on screen is not shaped again.
    #[test]
    fn shaped_lines_that_went_by_are_dropped() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let on_screen = [Seg::plain("always here", FG)];
        for i in 0..200 {
            r.begin_frame();
            let key: RunKey = (
                on_screen.to_vec(),
                false,
                false,
                r.metrics.font_size.to_bits(),
                false,
            );
            let held = r.cache_hot.contains_key(&key) || r.cache_cold.contains_key(&key);
            assert!(held || i == 0, "shaped again at {i}");
            r.ensure_shaped(&on_screen, false);
            for row in 0..5 {
                let text = format!("{i}-{row} {}", "text ".repeat(40));
                r.ensure_shaped(&[Seg::plain(text, FG)], false);
            }
        }
        let held: usize = r
            .cache_hot
            .keys()
            .chain(r.cache_cold.keys())
            .map(run_chars)
            .sum();
        assert!(held < 3 * CACHE_CHARS, "{held} characters held");
        assert_eq!(
            r.hot_chars,
            r.cache_hot.keys().map(run_chars).sum::<usize>()
        );
    }

    /// A command's light stays off the first letter wherever there is padding.
    #[test]
    fn a_commands_light_is_beside_the_text() {
        let pane = (14, 40, 300, 200);
        assert_eq!(light_rect(pane, 14), (9, 40, 3, 200));
        assert_eq!(light_rect(pane, 4), (10, 40, 3, 200));
        assert_eq!(light_rect(pane, 0), (14, 40, 3, 200));
        assert_eq!(light_rect(pane, -2).0, 14);
    }

    /// The kept command covers one row and never leaves its pane.
    #[test]
    fn a_kept_command_stays_on_the_panes_first_row() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut sticky = crate::term::Sticky {
            abs: 0,
            cmd: "cargo test ملف ".repeat(40).into(),
            exit: Some(1),
        };
        let pane = (50, 40, 300, 200);
        let band = sticky_rect(pane, r.cell_h);
        assert_eq!(band.3, r.cell_h.round() as i32 + 1);
        let mut out = Vec::new();
        r.draw_sticky(&mut out, pane, &sticky);
        let texts = out.len();
        assert!(texts > 6 * 6, "text is drawn, not only the band");
        let (left, right) = (band.0 as f32, (band.0 + band.2) as f32);
        let (top, bottom) = (band.1 as f32, (band.1 + band.3) as f32);
        for v in &out {
            assert!(v.pos[0] >= left && v.pos[0] <= right, "{:?}", v.pos);
            assert!(v.pos[1] >= top && v.pos[1] <= bottom, "{:?}", v.pos);
        }
        // a pane too narrow for any text still draws, and does not panic
        sticky.cmd = "ls".into();
        r.draw_sticky(&mut out, (0, 0, 10, 4), &sticky);
    }

    /// Solid rects always reference page 0 (the white texel lives there).
    #[test]
    fn solid_rects_target_page_zero() {
        let mut out = Vec::new();
        push_rect(
            &mut out,
            (0, 0, 100, 100),
            10,
            10,
            20,
            20,
            [1.0, 0.0, 0.0, 1.0],
        );
        assert!(out.iter().all(|v| v.layer == 0.0));
    }

    fn highlight_spans_whole(
        glyphs: &[crate::mouse::GlyphSpan],
        text: &str,
        b0: usize,
        b1: usize,
    ) -> Vec<(f32, f32)> {
        let mut out: Vec<(f32, f32)> = Vec::new();
        let mut open: Option<(f32, f32)> = None;
        let mut parts: Vec<(f32, f32, bool)> = Vec::new();
        for glyph in glyphs {
            let cluster = &text[glyph.start..glyph.end];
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
                } else if let Some((lo, hi)) = open.take() {
                    if hi > lo {
                        out.push((lo, hi - lo));
                    }
                }
            }
        }
        if let Some((lo, hi)) = open {
            if hi > lo {
                out.push((lo, hi - lo));
            }
        }
        out
    }

    /// Passing over the glyphs of other cells must not change a box.
    #[test]
    fn a_cells_boxes_do_not_depend_on_the_glyphs_passed_over() {
        let pieces = [
            "ل",
            "ا",
            "لا",
            "لَا",
            "مَّ",
            "ab",
            " ",
            "١٢",
            "é",
            "e\u{301}",
            "👩\u{200d}💻",
            "-",
            "שלום",
        ];
        let mut seed = 7u32;
        let mut next = |n: usize| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 16) as usize % n
        };
        for _ in 0..3000 {
            let mut text = String::new();
            let mut glyphs = Vec::new();
            for _ in 0..next(14) {
                let start = text.len();
                text.push_str(pieces[next(pieces.len())]);
                glyphs.push(crate::mouse::GlyphSpan {
                    x: next(40) as f32 * 2.5,
                    w: next(4) as f32 * 5.0,
                    start: if next(12) == 0 { text.len() } else { start },
                    end: text.len(),
                    rtl: next(2) == 0,
                });
            }
            let mut cuts: Vec<usize> = text.char_indices().map(|c| c.0).collect();
            cuts.push(text.len());
            let (a, b) = (cuts[next(cuts.len())], cuts[next(cuts.len())]);
            let (b0, b1) = (a.min(b), a.max(b));
            assert_eq!(
                highlight_spans(&glyphs, &text, b0, b1),
                highlight_spans_whole(&glyphs, &text, b0, b1),
                "{text:?} {b0}..{b1}"
            );
        }
    }

    #[test]
    #[ignore = "measurement"]
    fn measure_frame_building() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        let word = [
            "fn main",
            "let x = 42;",
            "return Ok(())",
            "// note",
            "self.grid",
        ];
        let ar = ["مرحبا", "هذا نص", "عربي طويل", "للقياس", "السطر"];
        for kind in ["plain", "colour", "arabic"] {
            for (cols, rows) in [(120usize, 40usize), (200, 50)] {
                let mut r = test_renderer();
                let size = crate::term::TermSize { cols, rows };
                let mut t = Term::new(Config::default(), &size, VoidListener);
                let mut p: Processor = Processor::new();
                let mut s = String::from("\x1b[H");
                for y in 0..rows {
                    let (mut x, mut n) = (0, y);
                    loop {
                        let w = if kind == "arabic" {
                            ar[n % 5]
                        } else {
                            word[n % 5]
                        };
                        let l = w.chars().count() + 1;
                        if x + l >= cols {
                            break;
                        }
                        if kind == "colour" {
                            s += &format!("\x1b[{}m", 31 + n % 6);
                        }
                        s += w;
                        s.push(' ');
                        x += l;
                        n += 1;
                    }
                    if y + 1 < rows {
                        s += "\r\n";
                    }
                }
                p.advance(&mut t, s.as_bytes());
                let view = PaneView {
                    rect: (
                        0,
                        0,
                        (cols as f32 * r.cell_w) as i32,
                        (rows as f32 * r.cell_h) as i32,
                    ),
                    focused: true,
                    cursor: crate::config::CursorStyle::Block,
                    cursor_on: true,
                    bordered: false,
                    claude: false,
                    claude_from: None,
                    reorder: true,
                    line_dir: &[],
                    bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                    search_match: None,
                    search_all: &[],
                    marks: &[],
                    link_hover: None,
                    link_tip: None,
                    scroll_px: 0,
                    peek_dir: ParagraphDir::Default,
                };
                let mut frame = crate::pane_frame::PaneFrame::new();
                let mut out = Vec::new();
                let (mut copy, mut build) = (Vec::new(), Vec::new());
                for i in 0..150u32 {
                    // one letter changes in one row, as when typing
                    p.advance(
                        &mut t,
                        format!("\x1b[5;5H{}", (b'a' + (i % 26) as u8) as char).as_bytes(),
                    );
                    let a = Instant::now();
                    frame.capture_grid(&t);
                    let b = Instant::now();
                    r.begin_frame();
                    out.clear();
                    r.draw_pane_with_selection(&mut out, &view, &frame, None);
                    if i >= 50 {
                        copy.push(b - a);
                        build.push(b.elapsed());
                    }
                }
                copy.sort();
                build.sort();
                println!("FRAME {kind} {cols}x{rows} copy p50={:.0?} build p50={:.0?} p95={:.0?} quads={} bytes={}",
                    copy[50], build[50], build[95], out.len() / 6, std::mem::size_of_val(out.as_slice()));
            }
        }
    }

    /// Pictures for a person to look at: Arabic beside Latin in each bundled
    /// font, or in `BAYAN_PICTURE=family:size:scale,...`, as PNG files in the
    /// folder `BAYAN_PICTURE_DIR`, the temp folder without one.
    #[test]
    #[ignore = "writes pictures, checks nothing"]
    fn picture_of_terminal_fonts() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        const TEXT: &str = "\x1b[32mjagy@pc\x1b[0m \x1b[34m~/bayan\x1b[0m $ cargo test --release\r\n\
            fn main() { let x = a[0] != b && c >= 10; } // 0O 1lI\r\n\
            \x1b[1mbold text\x1b[0m  \x1b[3mitalic text\x1b[0m  \x1b[33mwarning:\x1b[0m unused -> value\r\n\
            مرحبًا بك في بيان، هذه جملة عربية طويلة للقراءة\r\n\
            \x1b[1mخط عريض\x1b[0m  مُحَمَّد يكتب cargo build ثم يقرأ النتيجة 175\r\n\
            ┌──────────┬───────┐  Привет  Ελληνικά\r\n\
            │ total    │  1024 │  $ git commit -m \"نص\"";
        let dir = std::env::var_os("BAYAN_PICTURE_DIR")
            .map_or_else(std::env::temp_dir, std::path::PathBuf::from);
        let wanted = std::env::var("BAYAN_PICTURE").unwrap_or_else(|_| {
            let all = crate::bundled_fonts::FAMILIES.iter();
            all.map(|f| format!("{}:16:1.5", f.name))
                .collect::<Vec<_>>()
                .join(",")
        });
        for one in wanted.split(',') {
            let mut parts = one.split(':');
            let family = parts.next().unwrap();
            let size: f32 = parts.next().unwrap().parse().unwrap();
            let scale: f32 = parts.next().unwrap().parse().unwrap();
            let cfg = crate::config::UserConfig {
                font_family: Some(family.into()),
                font_size: Some(size),
                ..Default::default()
            };
            let mut r = Renderer::new(scale, &cfg, 0.0);
            let (cols, rows) = (58, 7);
            let size_in_cells = crate::term::TermSize { cols, rows };
            let mut term = Term::new(Config::default(), &size_in_cells, VoidListener);
            Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
                .advance(&mut term, TEXT.as_bytes());
            let (w, h) = (
                (cols as f32 * r.cell_w).ceil() as u32 + 8,
                (rows as f32 * r.cell_h) as u32 + 8,
            );
            let view = PaneView {
                rect: (0, 0, w as i32, h as i32),
                focused: true,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: false,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            let mut frame = crate::pane_frame::PaneFrame::new();
            frame.capture_grid(&term);
            r.begin_frame();
            let mut out = Vec::new();
            r.draw_pane_with_selection(&mut out, &view, &frame, None);
            let bg = [r.bg.0, r.bg.1, r.bg.2].map(|c| f32::from(c) / 255.0);
            let mut canvas = crate::paint::Canvas::new(w, h, false);
            canvas.draw((0, h), |strip| {
                strip.clear([bg[0], bg[1], bg[2], 1.0]);
                strip.paint(&out, |layer| {
                    Some(crate::paint::Texels {
                        width: ATLAS_SIZE,
                        height: ATLAS_SIZE,
                        rgba: r.atlas.pages.get(layer as usize)?,
                    })
                });
            });
            let file = dir.join(format!("{family}-{size}-{scale}.png"));
            let pixels = canvas.rows(0, h);
            image::save_buffer(&file, pixels, w, h, image::ExtendedColorType::Rgba8).unwrap();
            println!("{} cell {}x{}", file.display(), r.cell_w, r.cell_h);
        }
    }

    /// Not a strict assert (CI timing is flaky) — prints the win.
    #[test]
    fn measure_cache_speedup_probe() {
        let mut r = test_renderer();
        let rows: Vec<[Seg; 1]> = (0..40)
            .map(|i| {
                [Seg::plain(
                    format!("line {i} of some shell output مع عربية"),
                    FG,
                )]
            })
            .collect();
        let t0 = Instant::now();
        for row in &rows {
            r.measure(row, false);
        }
        let cold = t0.elapsed();
        let t1 = Instant::now();
        for _frame in 0..100 {
            for row in &rows {
                r.measure(row, false);
            }
        }
        let warm_100 = t1.elapsed();
        eprintln!("PROBE shape 40 rows cold  = {cold:?}");
        eprintln!(
            "PROBE 100 cached frames   = {warm_100:?} (per frame: {:?})",
            warm_100 / 100
        );
    }
}

#[cfg(test)]
mod paragraph_align {
    use super::*;

    fn row_cells(text: &str, start: usize) -> Vec<CellInfo> {
        text.chars()
            .enumerate()
            .map(|(i, c)| CellInfo {
                col: start + i,
                w: 1,
                c,
                zw: None,
                fg: FG,
                bg: BG,
                style: 0,
                ul: FG,
            })
            .collect()
    }

    /// A word in two fonts or weights is shaped in pieces, and the pieces have
    /// to follow the word's direction: a menu read `PowerShell מהיר)(`.
    #[test]
    fn a_right_to_left_word_in_two_styles_stays_in_order() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let seg = |text: &str, style| Seg {
            text: text.into(),
            fg: FG,
            style,
        };
        // Bold needs a weight of its own whatever fonts are installed.
        for segs in [
            [seg("(", 0), seg("מהיר)", ST_BOLD)],
            [seg("ملاحظة", ST_BOLD), seg(":", 0)],
            [seg("חשוב", ST_BOLD), seg("!", 0)],
        ] {
            for before in ["", "שלום ", "שלום PowerShell "] {
                let line = [&[seg(before, 0)], &segs[..]].concat();
                let key = r.ensure_shaped(&line, true);
                let run = &r.cache_hot[&key];
                let split = before.len() + segs[0].text.len();
                let of = |second: bool| {
                    run.buffer
                        .layout_runs()
                        .flat_map(|l| l.glyphs.iter())
                        .filter(|g| g.start >= before.len() && (g.start >= split) == second)
                        .map(|g| g.x)
                        .collect::<Vec<_>>()
                };
                let first = of(false).into_iter().fold(f32::MAX, f32::min);
                let second = of(true).into_iter().fold(f32::MIN, f32::max);
                let text: String = line.iter().map(|s| s.text.as_str()).collect();
                assert!(second < first, "{text}: {second} is not left of {first}");
            }
        }
    }

    /// A line is as wide as its letters. A number before the first
    /// right-to-left word was not counted, so the line was drawn that much
    /// too far left, over the icon before it.
    #[test]
    fn a_number_before_a_right_to_left_word_has_its_width() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for text in [
            "#2 · عملي · cmd.exe",
            "50% مكتمل",
            "12 שלום",
            "عملي 12",
            "٣ ملفات",
        ] {
            for ltr in [false, true] {
                let key = r.ensure_shaped_dir(&[Seg::plain(text, FG)], true, ltr);
                let run = &r.cache_hot[&key];
                let glyphs = || run.buffer.layout_runs().flat_map(|l| l.glyphs.iter());
                let sum: f32 = glyphs().map(|g| g.w).sum();
                let first = glyphs().map(|g| g.x).fold(f32::MAX, f32::min);
                assert!((run.natw - sum).abs() < 0.5, "{text}: {} {sum}", run.natw);
                assert!(first > -0.5, "{text} starts at {first}");
            }
        }
    }

    /// A row of the tab search keeps its order whatever a tab is called: the
    /// number first, the folder last, from the side the interface reads from.
    #[test]
    fn a_tab_search_row_keeps_its_order_beside_an_arabic_name() {
        use crate::lang::Lang;
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for lang in [Lang::Ar, Lang::En] {
            crate::lang::set(lang);
            for name in ["عملي", "work"] {
                let text = crate::quick_open_label("#2", name, "cmd.exe", "", r"C:\عمل\work");
                let key = r.ensure_shaped(&[Seg::plain(text.clone(), FG)], true);
                let run = &r.cache_hot[&key];
                let x = |part: &str| {
                    let at = text.find(part).unwrap();
                    (run.buffer.layout_runs())
                        .flat_map(|l| l.glyphs.iter())
                        .find(|g| g.start == at)
                        .map(|g| g.x)
                        .unwrap()
                };
                let order = [x("#2"), x(name), x("cmd.exe"), x(r"C:\")];
                let forward = order.windows(2).all(|p| p[0] < p[1]);
                let back = order.windows(2).all(|p| p[0] > p[1]);
                let right = if lang == Lang::Ar { back } else { forward };
                assert!(right, "{lang:?} {name}: {order:?}");
            }
        }
        crate::lang::set(Lang::Ar);
    }

    /// An RTL paragraph's glyphs end on the pane's right edge. An LTR
    /// paragraph, including Arabic inside an LTR line, stays on the left.
    /// SCP 2 forces the right edge even for Latin; SCP 1 forces the left
    /// edge even for Arabic.
    #[test]
    fn rtl_paragraph_glyphs_flush_right_and_ltr_stays_left() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane_w = 600;
        let pane = (0, 0, pane_w, 80);
        let extents = |r: &mut Renderer, text: &str, dir: ParagraphDir| -> (i32, i32) {
            let cells = row_cells(text, 0);
            r.begin_frame();
            r.mapping_context = Some((pane, 0));
            r.draw_line_bidi(
                &mut Vec::new(),
                pane,
                0,
                0,
                pane_w,
                &cells,
                false,
                None,
                dir,
                None,
                true,
            );
            let boxes: Vec<_> = cells
                .iter()
                .filter(|c| c.c != ' ')
                .map(|c| r.cell_geometry[&(pane, 0, c.col)][0])
                .collect();
            let left = boxes.iter().map(|b| b.0).min().unwrap();
            let right = boxes.iter().map(|b| b.0 + b.1).max().unwrap();
            (left, right)
        };
        let (left, right) = extents(&mut r, "سلام", ParagraphDir::Default);
        assert!(
            (right - pane_w).abs() <= 2,
            "auto RTL (first strong is Arabic) must end at {pane_w}, got {right}"
        );
        assert!(
            left > pane_w / 4,
            "auto RTL must leave the left edge, left={left}"
        );
        let (left, right) = extents(&mut r, "hello", ParagraphDir::Rtl);
        assert!(
            (right - pane_w).abs() <= 2,
            "SCP 2 must flush right, got {right}"
        );
        assert!(left > pane_w / 4, "SCP 2 left the left edge, left={left}");
        let (left, right) = extents(&mut r, "سلام", ParagraphDir::Ltr);
        assert!(left <= 2, "SCP 1 stays on the left, left={left}");
        assert!(
            right < pane_w - 40,
            "SCP 1 is not flush right, right={right}"
        );
        let (left, right) = extents(&mut r, "C:\\>مرحبا", ParagraphDir::Default);
        assert!(left <= 2, "an LTR prompt stays on the left, left={left}");
        assert!(
            right < pane_w / 2,
            "an LTR prompt is not flush right, right={right}"
        );
    }

    /// English then Arabic is an LTR paragraph and stays left. Arabic then
    /// English is an RTL paragraph: the Arabic starts at the right edge and
    /// the English sits to its left.
    #[test]
    fn mixed_arabic_and_english_follow_the_paragraph_direction() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane_w = 600;
        let pane = (0, 0, pane_w, 80);
        let place = |r: &mut Renderer, text: &str| {
            let cells = row_cells(text, 0);
            r.begin_frame();
            r.mapping_context = Some((pane, 0));
            r.draw_line_bidi(
                &mut Vec::new(),
                pane,
                0,
                0,
                pane_w,
                &cells,
                false,
                None,
                ParagraphDir::Default,
                None,
                true,
            );
            cells
                .iter()
                .map(|c| {
                    let (x, w, _) = r.cell_geometry[&(pane, 0, c.col)][0];
                    (c.c, x, w)
                })
                .collect::<Vec<_>>()
        };
        let ltr = place(&mut r, "hello سلام");
        let h = ltr.iter().find(|c| c.0 == 'h').unwrap();
        let meem = ltr.iter().find(|c| c.0 == 'م').unwrap();
        assert!(h.1 <= 2, "English-first stays on the left, h at {}", h.1);
        assert!(
            meem.1 > h.1,
            "the Arabic follows hello, م at {} h at {}",
            meem.1,
            h.1
        );
        let line_right = ltr.iter().map(|c| c.1 + c.2).max().unwrap();
        assert!(
            line_right < pane_w / 2,
            "an LTR mixed line is not flush right, right={line_right}"
        );

        let rtl = place(&mut r, "سلام hello");
        let seen = rtl.iter().find(|c| c.0 == 'س').unwrap();
        let h = rtl.iter().find(|c| c.0 == 'h').unwrap();
        let line_right = rtl.iter().map(|c| c.1 + c.2).max().unwrap();
        assert!(
            (line_right - pane_w).abs() <= 2,
            "Arabic-first must end at {pane_w}, got {line_right}"
        );
        assert!(
            seen.1 + seen.2 >= h.1 + h.2,
            "س must be right of hello (س {}, h {})",
            seen.1,
            h.1
        );
    }

    /// The cursor, a click, and a copy all use the logical column. On a
    /// right-aligned `سلام` the first letter is the rightmost glyph.
    #[test]
    fn right_aligned_cursor_hit_test_and_copy_use_logical_columns() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::index::{Column, Line, Point, Side};
        use alacritty_terminal::selection::{Selection, SelectionType};
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane_w = 600;
        let pane = (0, 0, pane_w, 80);
        let text = "سلام";
        let cells = row_cells(text, 0);
        let end = cells.len();
        r.mapping_context = Some((pane, 0));
        let cursor = r
            .draw_line_bidi(
                &mut Vec::new(),
                pane,
                0,
                0,
                pane_w,
                &cells,
                false,
                Some(end),
                ParagraphDir::Default,
                None,
                true,
            )
            .expect("end cursor maps");
        r.finish_pane_layout(pane);
        let box_of = |col: usize| r.cell_geometry[&(pane, 0, col)][0];
        let right = (0..end).map(|c| box_of(c).0 + box_of(c).1).max().unwrap();
        let left = (0..end).map(|c| box_of(c).0).min().unwrap();
        assert!((right - pane_w).abs() <= 2, "flush right, got {right}");
        assert!(
            cursor.0 + cursor.1 <= left + 1,
            "cursor {cursor:?} must sit left of the word (x={left})"
        );
        assert!(cursor.0 >= pane.0, "cursor left the pane at {}", cursor.0);
        // س is column 0 and the rightmost glyph; م is the leftmost.
        assert!(box_of(0).0 > box_of(end - 1).0);
        let hit = |col: usize| {
            let (x, w, _) = box_of(col);
            r.hit_cell(pane, 0, x as f64 + w as f64 / 2.0).map(|h| h.0)
        };
        assert_eq!(hit(0), Some(0), "a click on the rightmost glyph is س");
        assert_eq!(
            hit(end - 1),
            Some(end - 1),
            "a click on the leftmost glyph is م"
        );

        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 40, rows: 3 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, text.as_bytes());
        let snaps = snapshot_row(&term, 0);
        let (x, w, _) = box_of(0);
        assert_eq!(
            r.logical_column_for(
                &snaps,
                x as f32 + w as f32 / 2.0,
                pane_w,
                false,
                ParagraphDir::Default,
                40,
                true,
            ),
            Some(0)
        );
        let mut sel = Selection::new(
            SelectionType::Simple,
            Point::new(Line(0), Column(0)),
            Side::Left,
        );
        sel.update(Point::new(Line(0), Column(end - 1)), Side::Right);
        term.selection = Some(sel);
        let copied = term.selection_to_string().unwrap_or_default();
        assert_eq!(
            copied.trim(),
            text,
            "copying the hit columns returns logical order, got {copied:?}"
        );
    }

    /// Right alignment is a shift of the same shaped boxes. Lam stays right
    /// of alef, and a fatha on the first letter is still part of that cell.
    #[test]
    fn right_align_keeps_lam_alef_and_tashkeel() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut cells = row_cells("إصلاح", 0);
        cells[0].zw = Some(vec!['\u{064e}']);
        let pane_w = 600;
        let pane = (0, 0, pane_w, 80);
        let boxes = |r: &mut Renderer, align: bool| {
            r.begin_frame();
            r.mapping_context = Some((pane, 0));
            r.draw_line_bidi(
                &mut Vec::new(),
                pane,
                0,
                0,
                pane_w,
                &cells,
                false,
                None,
                ParagraphDir::Default,
                None,
                align,
            );
            cells
                .iter()
                .map(|c| {
                    let spans = r
                        .cell_geometry
                        .get(&(pane, 0, c.col))
                        .unwrap_or_else(|| panic!("col {} ({}) has no box", c.col, c.c));
                    let (x, w, _) = spans[0];
                    (x, w)
                })
                .collect::<Vec<_>>()
        };
        let left_aligned = boxes(&mut r, false);
        let right_aligned = boxes(&mut r, true);
        let shift = right_aligned[0].0 - left_aligned[0].0;
        assert!(shift > 100, "the line did not move right, shift={shift}");
        for (a, b) in left_aligned.iter().zip(&right_aligned) {
            assert_eq!(a.1, b.1, "a cell changed width");
            assert!(
                (b.0 - a.0 - shift).abs() <= 1,
                "alignment reshaped the line ({a:?} -> {b:?}, shift {shift})"
            );
        }
        let lam = cells.iter().position(|c| c.c == 'ل').unwrap();
        assert_eq!(cells[lam + 1].c, 'ا');
        assert!(left_aligned[lam].0 > left_aligned[lam + 1].0);
        assert!(right_aligned[lam].0 > right_aligned[lam + 1].0);
        let edge = right_aligned.iter().map(|(x, w)| x + w).max().unwrap();
        assert!((edge - pane_w).abs() <= 2, "flush right, got {edge}");
    }

    /// `bidi.mode = off` draws stored order. A line an external tool already
    /// ordered (`ابحرم`, the visual of مرحبا) stays left to right instead of
    /// being reversed again and pushed to the right edge.
    #[test]
    fn bidi_off_keeps_logical_order() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 40, rows: 3 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, "ابحرم".as_bytes());
        let pane = (0, 0, 600, 80);
        let view = |reorder: bool, mode: crate::bidi_ctl::BidiReorder| PaneView {
            rect: pane,
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder,
            bidi_mode: mode,
            line_dir: &[],
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        };
        let glyph_xs = |out: &[Vertex]| -> Vec<f32> {
            out.iter()
                .filter(|v| v.uv != [WHITE_UV, WHITE_UV])
                .map(|v| v.pos[0])
                .collect()
        };
        let mut off_out = Vec::new();
        r.begin_frame();
        // `reorder: false` is what `off` selects. The mode stays `full` here
        // so the corner chip does not add glyphs on the right.
        r.draw_pane(
            &mut off_out,
            &view(false, crate::bidi_ctl::BidiReorder::Full),
            &term,
        );
        assert!(
            r.cell_geometry.is_empty(),
            "off takes the grid path and does not shape the row"
        );
        let off = glyph_xs(&off_out);
        let off_min = off.iter().copied().fold(f32::MAX, f32::min);
        let off_max = off.iter().copied().fold(0.0_f32, f32::max);
        assert!(
            off_min < r.cell_w,
            "the first stored cell stays on the left, x={off_min}"
        );
        assert!(
            off_max < 8.0 * r.cell_w && off_max > 3.0 * r.cell_w,
            "later cells follow it in storage order, max={off_max}"
        );

        let mut full_out = Vec::new();
        r.begin_frame();
        r.draw_pane(
            &mut full_out,
            &view(true, crate::bidi_ctl::BidiReorder::Full),
            &term,
        );
        let full = glyph_xs(&full_out);
        let full_max = full.iter().copied().fold(0.0_f32, f32::max);
        assert!(
            full_max > pane.2 as f32 - 2.0 * r.cell_w,
            "full reorders and flush-right is a different picture, max={full_max}"
        );
    }

    /// The corner chip is the per-pane indicator. The default mode draws none.
    #[test]
    fn bidi_badge_is_drawn_only_when_the_mode_is_not_full() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 20, rows: 2 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, b"ok");
        let pane = (0, 0, 400, 80);
        let quads = |r: &mut Renderer, mode: crate::bidi_ctl::BidiReorder| {
            let view = PaneView {
                rect: pane,
                focused: true,
                cursor: crate::config::CursorStyle::Block,
                cursor_on: false,
                bordered: false,
                claude: false,
                claude_from: None,
                reorder: true,
                bidi_mode: mode,
                line_dir: &[],
                search_match: None,
                search_all: &[],
                marks: &[],
                link_hover: None,
                link_tip: None,
                scroll_px: 0,
                peek_dir: ParagraphDir::Default,
            };
            let mut out = Vec::new();
            r.begin_frame();
            r.draw_pane(&mut out, &view, &term);
            out.len()
        };
        let full = quads(&mut r, crate::bidi_ctl::BidiReorder::Full);
        let off = quads(&mut r, crate::bidi_ctl::BidiReorder::Off);
        let alt = quads(&mut r, crate::bidi_ctl::BidiReorder::AltOff);
        assert!(off > full, "off must draw the BiDi 0 chip");
        assert!(alt > full, "alt_off must draw the BiDi 1 chip");
        assert_eq!(crate::bidi_ctl::BidiReorder::Off.badge(), Some("BiDi 0"));
        assert_eq!(crate::bidi_ctl::BidiReorder::AltOff.badge(), Some("BiDi 1"));
        assert_eq!(crate::bidi_ctl::BidiReorder::Full.badge(), None);
    }

    fn pane_view(rect: Rect, reorder: bool) -> PaneView<'static> {
        PaneView {
            rect,
            focused: false,
            cursor: crate::config::CursorStyle::Block,
            cursor_on: false,
            bordered: false,
            claude: false,
            claude_from: None,
            reorder,
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            line_dir: &[],
            search_match: None,
            search_all: &[],
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
        }
    }

    /// What a pane of 24 columns draws after `text`, minus the cursor.
    fn drawn_after(r: &mut Renderer, text: &str, view: &PaneView) -> Vec<Vertex> {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        let size = crate::term::TermSize { cols: 24, rows: 6 };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, text.as_bytes());
        let mut out = Vec::new();
        r.begin_frame();
        r.draw_pane(&mut out, view, &term);
        out
    }

    fn places(out: &[Vertex]) -> Vec<[f32; 2]> {
        out.iter().map(|v| v.pos).collect()
    }

    #[test]
    fn a_direction_mark_in_a_row_without_arabic_hides_nothing() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let view = pane_view((0, 0, 600, 160), true);
        let plain = drawn_after(&mut r, "30/12/2026", &view);
        for mark in ['\u{200f}', '\u{61c}', '\u{200e}'] {
            let text = format!("30{mark}/12{mark}/2026");
            assert_eq!(places(&drawn_after(&mut r, &text, &view)), places(&plain));
        }
    }

    #[test]
    fn digits_are_drawn_in_the_shape_the_setting_names() {
        let draw = |mode: Option<&str>, text: &str| {
            let cfg = crate::config::UserConfig {
                digit_shaping: mode.map(str::to_string),
                ..Default::default()
            };
            let mut r = Renderer::new(1.0, &cfg, 0.0);
            let out = drawn_after(&mut r, text, &pane_view((0, 0, 600, 160), true));
            places(&out)
        };
        let (row, arabic_row) = ("n 175", "عدد 175");
        // no Arabic letter: the row stays on the grid, digits and all
        let shaped = draw(Some("arabic"), row);
        assert_ne!(shaped, draw(None, row));
        assert_eq!(shaped.len(), draw(None, "n ١٧٥").len());
        assert_eq!(draw(Some("context"), row), draw(None, row));
        for mode in ["arabic", "context"] {
            assert_eq!(draw(Some(mode), arabic_row), draw(None, "عدد ١٧٥"));
        }
        assert_ne!(draw(None, arabic_row), draw(None, "عدد ١٧٥"));
    }

    #[test]
    fn command_lights_stay_off_a_full_screen_program() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let marks = [(0, Some(0)), (1, Some(1))];
        let mut view = pane_view((0, 0, 600, 160), true);
        view.marks = &marks;
        let light = c4(exit_light(Some(0)), 255);
        let lit = |out: Vec<Vertex>| out.iter().any(|v| v.color == light);
        assert!(lit(drawn_after(&mut r, "a", &view)));
        assert!(!lit(drawn_after(&mut r, "a\u{1b}[?1049hb", &view)));
    }

    #[test]
    fn a_composition_at_the_edge_shows_its_end() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let pane = (0, 0, (r.cell_w * 24.0) as i32, 160);
        let mut view = pane_view(pane, true);
        view.focused = true;
        let bare = drawn_after(&mut r, &"x".repeat(22), &view).len();
        r.preedit = Some("日本語入力".into());
        let out = drawn_after(&mut r, &"x".repeat(22), &view);
        // the composition's own quads are the last ones
        let left = out[bare.min(out.len() - 1)..]
            .iter()
            .map(|v| v.pos[0])
            .fold(f32::MAX, f32::min);
        let text = [Seg::plain("日本語入力".to_string(), r.fg)];
        let w = r.measure(&text, true).ceil();
        assert!(w > 2.0 * r.cell_w, "wider than the room at the cursor");
        assert_eq!(left, pane.2 as f32 - w);
    }

    #[test]
    fn a_wrapped_paragraph_keeps_its_direction_when_its_start_is_off_screen() {
        use ParagraphDir::{Default as Unset, Ltr, Rtl};
        let mut walk = ParagraphWalk::default();
        // the rows on screen all continue the one above
        assert_eq!(walk.row(Unset, true, Unset).0, Unset);
        assert_eq!(walk.row(Unset, true, Rtl), (Rtl, true));
        assert_eq!(walk.row(Unset, true, Ltr), (Rtl, true));
        assert_eq!(walk.row(Unset, false, Ltr), (Ltr, false));
    }

    #[test]
    fn a_link_is_underlined_only_in_the_piece_of_the_row_that_holds_it() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let cell = |col: usize, c: char, r: &Renderer| CellInfo {
            col,
            w: 1,
            c,
            zw: None,
            fg: r.fg,
            bg: r.bg,
            style: 0,
            ul: r.fg,
        };
        let line = c4(link_underline(r.bg), 255);
        let clip = (0, 0, 600, 160);
        for (col, drawn) in [(0, false), (5, true)] {
            let mut out = Vec::new();
            let cells = [cell(col, '│', &r)];
            r.draw_line_grid(&mut out, clip, 0, 0, &cells, Some((4, 9)));
            let xs: Vec<f32> = out
                .iter()
                .filter(|v| v.color == line)
                .map(|v| v.pos[0])
                .collect();
            assert_eq!(!xs.is_empty(), drawn);
            assert!(xs.iter().all(|x| *x <= (col + 1) as f32 * r.cell_w + 1.0));
        }
    }

    #[test]
    fn copy_cursor_follows_visual_neighbors_on_wrapped_mixed_text() {
        use crate::copymode::Cmd;
        use alacritty_terminal::{
            event::VoidListener,
            index::{Column, Line, Point},
            selection::SelectionType,
            term::Config,
            vi_mode::ViMotion,
            vte::ansi::Processor,
        };

        let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 18, rows: 8 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(
            &mut term,
            "هذه تجربة الإنجليزية مع العربية report-12.txt ثم نعيد الاختبار 123 ready".as_bytes(),
        );
        let pane = (0, 0, 500, 300);
        renderer.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
        assert!(line_wrapped_into(&term, 1, 0));
        term.toggle_vi_mode();

        let mut crosses_direction = false;
        let mut crosses_grid_wrap = false;
        for row in 0..term.screen_lines() {
            let Some(spans) = renderer.row_hits.get(&(pane, row)) else {
                continue;
            };
            let cols = renderer.flow_rows.get(&(pane, row)).copied();
            let point = |col| match cols {
                Some(cols) => Point::new(Line((col / cols) as i32), Column(col % cols)),
                None => Point::new(Line(row as i32), Column(col)),
            };
            for pair in spans.windows(2) {
                let [(left_x, _, left_col, left_rtl), (right_x, _, right_col, right_rtl)] =
                    [pair[0], pair[1]];
                if left_x == right_x || left_col == right_col {
                    continue;
                }
                let (left, right) = (point(left_col), point(right_col));
                crosses_direction |= left_rtl != right_rtl;
                crosses_grid_wrap |= left.line != right.line;
                term.selection = None;
                term.vi_goto_point(left);
                crate::copymode::apply(&mut term, Cmd::Select(SelectionType::Simple));
                crate::copymode::move_horizontal(
                    &mut term,
                    Some((&renderer, pane)),
                    ViMotion::Right,
                );
                assert_eq!(
                    term.vi_mode_cursor.point, right,
                    "right on painted row {row}"
                );
                let selection = term.selection.as_ref().unwrap().to_range(&term).unwrap();
                assert!(selection.contains(left) && selection.contains(right));
                crate::copymode::move_horizontal(
                    &mut term,
                    Some((&renderer, pane)),
                    ViMotion::Left,
                );
                assert_eq!(term.vi_mode_cursor.point, left, "left on painted row {row}");
            }
        }
        assert!(crosses_direction, "fixture must cross LTR/RTL");
        assert!(crosses_grid_wrap, "fixture must cross a reflowed grid wrap");

        // The first paragraph is RTL: left off row 0 enters row 1 at
        // its right edge, and right retraces the same soft break.
        let (_, _, first_col, _) = renderer.row_hits[&(pane, 0)][0];
        let &(_, _, second_col, _) = renderer.row_hits[&(pane, 1)].last().unwrap();
        let point = |packed| Point::new(Line((packed / 18) as i32), Column(packed % 18));
        let (first, second) = (point(first_col), point(second_col));
        term.selection = None;
        term.vi_goto_point(first);
        crate::copymode::move_horizontal(&mut term, Some((&renderer, pane)), ViMotion::Left);
        assert_eq!(term.vi_mode_cursor.point, second);
        crate::copymode::move_horizontal(&mut term, Some((&renderer, pane)), ViMotion::Right);
        assert_eq!(term.vi_mode_cursor.point, first);
    }

    #[test]
    fn copy_cursor_retraces_a_wrap_between_shaped_and_grid_rows() {
        use alacritty_terminal::{
            event::VoidListener,
            index::{Column, Line, Point},
            term::Config,
            vi_mode::ViMotion,
            vte::ansi::Processor,
        };
        let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 9, rows: 3 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, "ABC سلام report".as_bytes());
        let pane = (0, 0, 500, 300);
        renderer.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
        assert!(line_wrapped_into(&term, 1, 0));
        assert!(!renderer.row_hits.contains_key(&(pane, 1)));

        let &(_, _, col, _) = renderer.row_hits[&(pane, 0)].last().unwrap();
        let shaped_edge = Point::new(Line(0), Column(col));
        term.toggle_vi_mode();
        term.vi_goto_point(shaped_edge);
        crate::copymode::move_horizontal(&mut term, Some((&renderer, pane)), ViMotion::Right);
        assert_eq!(term.vi_mode_cursor.point, Point::new(Line(1), Column(0)));
        crate::copymode::move_horizontal(&mut term, Some((&renderer, pane)), ViMotion::Left);
        assert_eq!(term.vi_mode_cursor.point, shaped_edge);
    }

    #[test]
    fn mouse_drag_copies_the_painted_mixed_wrap_in_both_directions() {
        use alacritty_terminal::{
            event::VoidListener,
            index::{Column, Line, Point},
            term::Config,
            vte::ansi::Processor,
        };

        let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 9, rows: 3 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, "ABC سلام report".as_bytes());
        let pane = (0, 0, 500, 300);
        let view = pane_view(pane, true);
        let mut plain = Vec::new();
        renderer.draw_pane(&mut plain, &view, &term);
        assert!(line_wrapped_into(&term, 1, 0));

        // The last two on-screen letters of سلام are its first two in
        // storage. Drag from their left edge through "rep" on the next row.
        let point = |row, col| Point::new(Line(row), Column(col));
        let (x, width, _) = renderer.cell_geometry[&(pane, 0, 5)][0];
        let (col, side) = renderer
            .hit_cell(pane, 0, x as f64 + width as f64 * 0.25)
            .unwrap();
        assert_eq!(col, 5);
        let start = (point(0, col), side);
        let end = (point(1, 2), alacritty_terminal::index::Side::Right);
        let forward = renderer.mouse_drag_cells(pane, &term, start, end).unwrap();
        let backward = renderer.mouse_drag_cells(pane, &term, end, start).unwrap();
        assert_eq!(forward, backward);
        assert_eq!(
            forward.points,
            [
                point(0, 4),
                point(0, 5),
                point(0, 8),
                point(1, 0),
                point(1, 1),
                point(1, 2)
            ]
            .into()
        );
        assert_eq!(
            crate::copyclean::visual_selection_text(&term, &forward, false),
            "سل rep"
        );

        let mut shaded = Vec::new();
        let mut frame = crate::pane_frame::PaneFrame::new();
        frame.capture_grid(&term);
        renderer.draw_pane_with_selection(&mut shaded, &view, &frame, Some(&forward));
        let color = c4(SELECTION_RGBA.0, SELECTION_RGBA.1 as u8);
        assert_eq!(shaded.iter().filter(|v| v.color == color).count(), 6 * 6);
    }

    #[test]
    fn unfocused_bordered_pane_gets_a_dim_overlay() {
        use alacritty_terminal::{event::VoidListener, term::Config, vte::ansi::Processor};

        let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 20, rows: 4 },
            VoidListener,
        );
        let mut p: Processor = Processor::new();
        p.advance(&mut term, b"hello");
        let mut frame = crate::pane_frame::PaneFrame::new();
        frame.capture_grid(&term);
        let pane = (10, 20, 200, 80);
        let draw = |renderer: &mut Renderer, focused: bool| {
            let mut out = Vec::new();
            let line_dir = [ParagraphDir::Ltr; 4];
            renderer.draw_pane_with_selection(
                &mut out,
                &PaneView {
                    rect: pane,
                    focused,
                    cursor: crate::config::CursorStyle::Block,
                    cursor_on: false,
                    bordered: true,
                    claude: false,
                    claude_from: None,
                    reorder: true,
                    bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                    line_dir: &line_dir,
                    search_match: None,
                    search_all: &[],
                    marks: &[],
                    link_hover: None,
                    link_tip: None,
                    scroll_px: 0,
                    peek_dir: ParagraphDir::Ltr,
                },
                &frame,
                None,
            );
            out
        };
        let focused = draw(&mut renderer, true);
        let unfocused = draw(&mut renderer, false);
        let overlay = c4(renderer.bg, 64);
        assert!(
            !focused.iter().any(|v| v.color == overlay),
            "focused pane should not be dimmed"
        );
        assert!(
            unfocused.iter().any(|v| v.color == overlay),
            "unfocused pane should be dimmed"
        );
    }

    #[test]
    fn mouse_drag_round_trips_a_reflowed_rtl_paragraph() {
        use alacritty_terminal::{
            event::VoidListener,
            index::{Column, Line, Point, Side},
            term::Config,
            vte::ansi::Processor,
        };

        let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 18, rows: 8 },
            VoidListener,
        );
        let text = "هذه تجربة الإنجليزية مع العربية report-12.txt ثم نعيد الاختبار 123 ready";
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, text.as_bytes());
        let pane = (0, 0, 500, 300);
        renderer.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);

        let cols = term.columns();
        let last_row = renderer
            .flow_rows
            .keys()
            .map(|&(_, row)| row)
            .max()
            .unwrap();
        let hit = |row, right_edge| {
            let spans = &renderer.row_hits[&(pane, row)];
            let &(_, _, col, rtl) = if right_edge {
                spans.last()
            } else {
                spans.first()
            }
            .unwrap();
            let side = if right_edge ^ rtl {
                Side::Right
            } else {
                Side::Left
            };
            (
                Point::new(Line((col / cols) as i32), Column(col % cols)),
                side,
            )
        };
        let start = hit(0, true);
        let end = hit(last_row, false);
        let forward = renderer.mouse_drag_cells(pane, &term, start, end).unwrap();
        let backward = renderer.mouse_drag_cells(pane, &term, end, start).unwrap();
        assert_eq!(forward, backward);
        assert_eq!(
            crate::copyclean::visual_selection_text(&term, &forward, false),
            text
        );
    }

    #[test]
    fn mouse_drag_uses_the_full_claude_row_to_order_a_partial_copy() {
        use alacritty_terminal::{
            event::VoidListener,
            index::{Column, Line, Point, Side},
            term::Config,
            vte::ansi::Processor,
        };

        let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 14, rows: 3 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, "ABC مالس done report".as_bytes());
        let pane = (0, 0, 500, 300);
        let view = PaneView {
            claude: true,
            ..pane_view(pane, true)
        };
        renderer.draw_pane(&mut Vec::new(), &view, &term);
        let start = (Point::new(Line(0), Column(6)), Side::Left);
        let end = (Point::new(Line(1), Column(2)), Side::Right);
        let forward = renderer.mouse_drag_cells(pane, &term, start, end).unwrap();
        let backward = renderer.mouse_drag_cells(pane, &term, end, start).unwrap();
        assert_eq!(forward, backward);
        assert_eq!(
            &forward.logical[..2],
            &[
                Point::new(Line(0), Column(7)),
                Point::new(Line(0), Column(6))
            ]
        );
        assert_eq!(
            crate::copyclean::visual_selection_text(&term, &forward, false),
            "سل done rep"
        );
    }

    #[test]
    fn claude_composer_drag_ignores_padding_at_an_application_wrap() {
        use alacritty_terminal::{
            event::VoidListener,
            index::{Column, Line, Point, Side},
            term::Config,
            vte::ansi::Processor,
        };

        let mut renderer = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 34, rows: 4 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        // Claude preorders Arabic and positions each editor row separately.
        processor.advance(&mut term, "❯\u{a0}xxxxxxxxxxxx ABC مالس\r\n  report-12.txt end\r\n──────────────────────────────────".as_bytes());
        let pane = (0, 0, 500, 300);
        let view = PaneView {
            claude: true,
            ..pane_view(pane, true)
        };
        renderer.draw_pane(&mut Vec::new(), &view, &term);

        let (x, w, _) = renderer.cell_geometry[&(pane, 0, 21)][0];
        let (col, side) = renderer
            .shaped_selection_hit(pane, 0, x as f64 + w as f64 * 0.25)
            .unwrap();
        assert_eq!(col, 21, "the selection starts inside the Arabic glyph");
        let start = (Point::new(Line(0), Column(col)), side);
        let end = (Point::new(Line(1), Column(7)), Side::Right);
        for (start, end) in [(start, end), (end, start)] {
            let drag = renderer.mouse_drag_cells(pane, &term, start, end).unwrap();
            assert_eq!(
                drag.points,
                [
                    Point::new(Line(0), Column(21)),
                    Point::new(Line(0), Column(22)),
                    Point::new(Line(1), Column(2)),
                    Point::new(Line(1), Column(3)),
                    Point::new(Line(1), Column(4)),
                    Point::new(Line(1), Column(5)),
                    Point::new(Line(1), Column(6)),
                    Point::new(Line(1), Column(7)),
                ]
                .into()
            );
            assert_eq!(
                crate::copyclean::visual_selection_text(&term, &drag, true),
                "سل report"
            );
        }
    }

    /// Exercise the production painter rather than a parallel wrapping model.
    #[test]
    fn soft_wrapping_does_not_split_arabic_words_in_the_painted_runs() {
        use alacritty_terminal::{event::VoidListener, term::Config, vte::ansi::Processor};
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 18, rows: 8 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        let text = "هذه تجربة الإنجليزية مع العربية ثم نعيد الاختبار 123 ready";
        processor.advance(&mut term, text.as_bytes());
        let pane = (0, 0, 500, 300);
        r.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
        let painted: Vec<String> = r
            .row_shape
            .values()
            .map(|row| row.key.0.iter().map(|s| s.text.as_str()).collect())
            .collect();
        for word in ["الإنجليزية", "العربية", "نعيد", "الاختبار"] {
            assert!(
                painted.iter().any(|row| row.contains(word)),
                "{word} was split in actual draw_pane: {painted:?}"
            );
        }
        // A letter moved across a display break still resolves to the cell
        // the PTY owns, including the RTL selection side.
        let moved: Vec<_> = r
            .flow_cells
            .iter()
            .filter(|((_, source, _), (paint, _))| source != paint)
            .map(|(&(p, source, col), &(paint, packed))| (p, source, col, paint, packed))
            .collect();
        assert!(!moved.is_empty());
        let mut checked = 0;
        for &(p, source, col, paint, packed) in &moved {
            let Some(spans) = r.cell_geometry.get(&(p, paint, packed)) else {
                continue;
            };
            let (x, width, _) = spans[0];
            if width < 3 {
                continue;
            }
            let hit = r.flow_hit(p, paint, x as f64 + width as f64 / 2.0).unwrap();
            assert_eq!((hit.0, hit.1), (source, col));
            checked += 1;
        }
        assert!(checked > 0);
        // Drawing cannot add newlines, spaces or join controls to the grid.
        let mut stored = String::new();
        for row in 0..term.screen_lines() {
            for col in 0..term.columns() {
                stored.push(
                    term.grid()[alacritty_terminal::index::Line(row as i32)]
                        [alacritty_terminal::index::Column(col)]
                    .c,
                );
            }
        }
        assert_eq!(stored.trim_end(), text);
        // The application moves its native cursor onto a letter that the
        // view put on another row. IME/caret must follow the painted row.
        let &(_, source, col, paint, _) = moved
            .iter()
            .find(|&&(p, _, _, row, packed)| r.cell_geometry.contains_key(&(p, row, packed)))
            .unwrap();
        processor.advance(
            &mut term,
            format!("\x1b[{};{}H", source + 1, col + 1).as_bytes(),
        );
        let mut view = pane_view(pane, true);
        view.focused = true;
        view.cursor_on = true;
        r.begin_frame();
        r.draw_pane(&mut Vec::new(), &view, &term);
        let (_, y, _, _) = r.ime_spot.expect("cursor stays visible after reflow");
        assert_eq!(y, crate::scroll::content_y(0, paint as i32, r.cell_h, 0));
    }

    #[test]
    fn mixed_corpus_keeps_arabic_words_whole_at_multiple_widths() {
        use alacritty_terminal::{event::VoidListener, term::Config, vte::ansi::Processor};
        let corpus = include_str!("../tests/fixtures/mixed-arabic-english.txt");
        assert!(corpus.split_whitespace().count() > 100);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for cols in [32, 70, 100] {
            let mut term = Term::new(
                Config::default(),
                &crate::term::TermSize { cols, rows: 100 },
                VoidListener,
            );
            let mut processor: Processor = Processor::new();
            processor.advance(
                &mut term,
                corpus
                    .replace("\r\n", "\n")
                    .replace('\n', "\r\n")
                    .as_bytes(),
            );
            r.begin_frame();
            r.draw_pane(
                &mut Vec::new(),
                &pane_view((0, 0, cols as i32 * 15, 4000), true),
                &term,
            );
            let painted: Vec<String> = r
                .row_shape
                .values()
                .map(|row| row.key.0.iter().map(|s| s.text.as_str()).collect())
                .collect();
            for word in corpus.split_whitespace().filter(|word| {
                word.chars().any(is_arabic)
                    && word
                        .chars()
                        .all(|c| is_arabic(c) || c.is_ascii_punctuation())
            }) {
                assert!(
                    painted.iter().any(|line| line.contains(word)),
                    "word {word:?} split at {cols} columns: {painted:?}"
                );
            }
        }
    }

    #[test]
    fn scrolling_inside_a_paragraph_keeps_visible_words_whole() {
        use alacritty_terminal::{
            event::VoidListener, grid::Scroll, term::Config, vte::ansi::Processor,
        };
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 30, rows: 4 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        let corpus =
            include_str!("../tests/fixtures/mixed-arabic-english.txt").replace("\r\n", "\n");
        let text = corpus.split("\n\n").nth(1).unwrap();
        processor.advance(&mut term, text.as_bytes());
        term.scroll_display(Scroll::Delta(3));
        let off = term.grid().display_offset() as i32;
        assert!(off > 0);
        assert!(line_wrapped_into(&term, 0, off));
        assert!(line_wrapped_into(&term, 4, off));
        let mut visible = String::new();
        for row in 0..4 {
            for cell in r.cells_of_line(&term, alacritty_terminal::index::Line(row - off)) {
                cell.push_text(&mut visible);
            }
        }
        let pane = (0, 0, 600, 160);
        r.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
        assert!(
            !r.flow_rows.is_empty(),
            "viewport edges must not disable prose reflow"
        );
        let painted: Vec<String> = r
            .row_shape
            .values()
            .map(|row| row.key.0.iter().map(|s| s.text.as_str()).collect())
            .collect();
        let words: Vec<_> = visible.split_whitespace().collect();
        let mut checked = 0;
        // The first/last token can be clipped by the viewport, not a break
        // introduced inside it. Every complete Arabic word stays whole.
        for word in &words[1..words.len() - 1] {
            if word
                .chars()
                .all(|c| is_arabic(c) || c.is_ascii_punctuation())
            {
                assert!(
                    painted.iter().any(|row| row.contains(word)),
                    "split visible {word}: {painted:?}"
                );
                checked += 1;
            }
        }
        assert!(checked > 0);
    }

    #[test]
    #[ignore = "real Windows ConPTY and Python; run explicitly with BAYAN_TEST_PYTHON"]
    fn native_conpty_mixed_corpus_word_wrapping() {
        use alacritty_terminal::{event::VoidListener, term::Config, vte::ansi::Processor};
        use portable_pty::{native_pty_system, CommandBuilder, PtySize};
        use std::io::{Read, Write};
        const COLS: u16 = 102;
        let mut command = CommandBuilder::new(
            std::env::var_os("BAYAN_TEST_PYTHON").expect("Python fixture interpreter"),
        );
        command.arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/native_corpus_console.py"),
        );
        command.arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/mixed-arabic-english.txt"),
        );
        let pty = native_pty_system()
            .openpty(PtySize {
                rows: 60,
                cols: COLS,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut child = pty.slave.spawn_command(command).unwrap();
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().unwrap();
        let mut writer = pty.master.take_writer().unwrap();
        let (send, recv) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut all = Vec::new();
            let mut bytes = [0; 4096];
            let mut answered = false;
            while let Ok(n) = reader.read(&mut bytes) {
                if n == 0 {
                    break;
                }
                all.extend_from_slice(&bytes[..n]);
                if !answered && all.windows(4).any(|w| w == b"\x1b[6n") {
                    let _ = writer.write_all(b"\x1b[1;1R");
                    let _ = writer.flush();
                    answered = true;
                }
                if all.windows(17).any(|w| w == b"BAYAN-CORPUS-DONE") || all.len() > 65536 {
                    break;
                }
            }
            let _ = send.send(all);
        });
        let received = recv.recv_timeout(std::time::Duration::from_secs(15));
        let _ = child.kill();
        let _ = child.wait();
        let bytes = received.expect("native corpus output deadline");
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize {
                cols: COLS as usize,
                rows: 60,
            },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, &bytes);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        r.draw_pane(&mut Vec::new(), &pane_view((0, 0, 1100, 1800), true), &term);
        let painted: Vec<String> = r
            .row_shape
            .values()
            .map(|row| row.key.0.iter().map(|s| s.text.as_str()).collect())
            .collect();
        eprintln!(
            "native mixed corpus: {} PTY bytes, {COLS} columns",
            bytes.len()
        );
        for word in ["تقريبًا", "الإنجليزية", "نعيد", "كتابته."] {
            assert!(
                painted.iter().any(|row| row.contains(word)),
                "native word split {word}: {painted:?}"
            );
        }
    }

    /// A soft-wrapped RTL paragraph keeps one direction. The tail is flush
    /// right too, not re-detected as its own paragraph.

    #[test]
    fn wrapped_rtl_line_keeps_paragraph_alignment() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 8, rows: 4 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        // 5 Arabic + space + hello = 11 columns. At width 8 the tail is
        // the Latin `llo`, which would re-detect as LTR if the wrap were
        // a new paragraph.
        processor.advance(&mut term, "مرحبا hello".as_bytes());
        let pane = (0, 0, 600, 160);
        r.begin_frame();
        r.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
        for row in 0..2 {
            let boxes: Vec<_> = (0..8)
                .filter_map(|col| r.cell_geometry.get(&(pane, row, col)).map(|s| s[0]))
                .collect();
            assert!(
                !boxes.is_empty(),
                "row {row} left the bidi path (a wrap must keep the paragraph)"
            );
            let left = boxes.iter().map(|b| b.0).min().unwrap();
            let right = boxes.iter().map(|b| b.0 + b.1).max().unwrap();
            assert!(
                (right - pane.2).abs() <= 2,
                "row {row} must stay flush right, right={right}"
            );
            assert!(left > 40, "row {row} left the left edge, left={left}");
        }
        let arabic_first = r.cell_geometry[&(pane, 0, 0)][0].0;
        let arabic_later = (1..5)
            .filter_map(|col| r.cell_geometry.get(&(pane, 0, col)).map(|s| s[0].0))
            .min()
            .unwrap();
        assert!(
            arabic_first > arabic_later,
            "the Arabic head lost RTL order"
        );
        let latin = (0..3)
            .map(|col| r.cell_geometry[&(pane, 1, col)][0].0)
            .collect::<Vec<_>>();
        assert!(
            latin.windows(2).all(|w| w[0] < w[1]),
            "the Latin tail was reversed: {latin:?}"
        );
    }

    /// A click on the Latin tail of a wrapped RTL paragraph, resolved by the
    /// shaping fallback (no recorded box), lands on the glyph drawn there:
    /// the hit-test takes the row's direction and path from the same walk
    /// `draw_pane` used, not from the SCP stamp alone.
    #[test]
    fn a_click_on_a_wrapped_rtl_tail_maps_through_the_drawn_layout() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 8, rows: 4 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, "مرحبا hello".as_bytes());
        let pane = (0, 0, 600, 160);
        r.begin_frame();
        r.draw_pane(&mut Vec::new(), &pane_view(pane, true), &term);
        let no_stamp = |_| ParagraphDir::Default;
        assert_eq!(
            viewport_row_layout(&term, 1, no_stamp),
            (ParagraphDir::Rtl, true),
            "the Latin tail is drawn as an RTL bidi row"
        );
        assert_eq!(
            viewport_row_layout(&term, 2, no_stamp),
            (ParagraphDir::Default, false)
        );
        let (dir, _) = viewport_row_layout(&term, 1, no_stamp);
        let snaps = snapshot_row(&term, 1);
        for col in 0..3 {
            let (x, w, _) = r.cell_geometry[&(pane, 1, col)][0];
            let click = x as f32 + w as f32 / 2.0;
            assert_eq!(
                r.logical_column_for(&snaps, click, pane.2, false, dir, 8, true),
                Some(col),
                "a click on the drawn glyph of column {col} at x={click}"
            );
        }
    }

    /// ZWJ and ZWNJ travel with the Arabic. `full` still orders the word
    /// right to left. `off` draws storage order from the left.
    #[test]
    fn zwj_and_zwnj_keep_order_in_full_and_storage_order_when_off() {
        for joiner in ['\u{200D}', '\u{200C}'] {
            let text = format!("مر{joiner}حبا");
            let (full_first, full_last, full_right) = edge_of(&text, true);
            assert!(
                full_first > full_last,
                "{joiner:?}: full mode lost RTL order ({full_first} vs {full_last})"
            );
            assert!(
                (full_right - 600).abs() <= 2,
                "{joiner:?}: full mode not flush right ({full_right})"
            );
            let (off_first, off_last, off_right) = edge_of(&text, false);
            assert!(
                off_first < off_last,
                "{joiner:?}: off mode reordered storage ({off_first} vs {off_last})"
            );
            assert!(
                off_right < 300,
                "{joiner:?}: off mode was pushed right ({off_right})"
            );
        }
    }

    /// European digits inside Arabic stay in numeric order under `full`
    /// (an LTR run) and in storage order under `off`.
    #[test]
    fn digits_inside_arabic_keep_order_in_full_and_storage_order_when_off() {
        let text = "عام 2026";
        let full = digit_xs(text, true);
        assert!(
            full.windows(2).all(|w| w[0] < w[1]),
            "full mode reversed 2026: {full:?}"
        );
        let off = digit_xs(text, false);
        assert!(
            off.windows(2).all(|w| w[0] < w[1]),
            "off mode did not keep storage order of 2026: {off:?}"
        );
        assert!(
            off[0] < 8.0 * 20.0,
            "off mode did not start at the left, x={}",
            off[0]
        );
    }

    /// x of the first logical glyph, the last logical glyph, and the row's
    /// right edge. `reorder` selects full vs off.
    fn edge_of(text: &str, reorder: bool) -> (i32, i32, i32) {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 40, rows: 2 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, text.as_bytes());
        let pane = (0, 0, 600, 80);
        r.begin_frame();
        r.draw_pane(&mut Vec::new(), &pane_view(pane, reorder), &term);
        let mut xs = Vec::new();
        for col in 0..20 {
            if let Some(spans) = r.cell_geometry.get(&(pane, 0, col)) {
                xs.push(spans[0].0);
            }
        }
        if reorder {
            assert!(!xs.is_empty(), "full mode drew no Arabic boxes");
            let right = (0..20)
                .filter_map(|col| r.cell_geometry.get(&(pane, 0, col)))
                .map(|s| s[0].0 + s[0].1)
                .max()
                .unwrap();
            (*xs.first().unwrap(), *xs.last().unwrap(), right)
        } else {
            let mut out = Vec::new();
            r.begin_frame();
            r.draw_pane(&mut out, &pane_view(pane, false), &term);
            let at = |col: usize| ink_in_column(&out, r.cell_w, col);
            let first = at(0).expect("off mode drew nothing in column 0");
            let last_col = (1..20).rev().find(|col| at(*col).is_some()).unwrap();
            let last = at(last_col).unwrap();
            (first as i32, last as i32, last as i32)
        }
    }

    fn ink_in_column(out: &[Vertex], cell_w: f32, col: usize) -> Option<f32> {
        let x0 = col as f32 * cell_w;
        let x1 = x0 + cell_w;
        out.iter()
            .filter(|v| v.uv != [WHITE_UV, WHITE_UV] && v.pos[0] >= x0 - 1.0 && v.pos[0] < x1)
            .map(|v| v.pos[0])
            .reduce(f32::min)
    }

    fn digit_xs(text: &str, reorder: bool) -> Vec<f32> {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::index::Column;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 40, rows: 2 },
            VoidListener,
        );
        let mut processor: Processor = Processor::new();
        processor.advance(&mut term, text.as_bytes());
        let pane = (0, 0, 600, 80);
        let mut out = Vec::new();
        r.begin_frame();
        r.draw_pane(&mut out, &pane_view(pane, reorder), &term);
        let row = &term.grid()[alacritty_terminal::index::Line(0)];
        let mut cols = Vec::new();
        for col in 0..20 {
            if row[Column(col)].c.is_ascii_digit() {
                cols.push(col);
            }
        }
        assert_eq!(cols.len(), 4, "expected the four digits of 2026");
        if reorder {
            cols.iter()
                .map(|col| r.cell_geometry[&(pane, 0, *col)][0].0 as f32)
                .collect()
        } else {
            cols.iter()
                .map(|col| ink_in_column(&out, r.cell_w, *col).unwrap_or(f32::MAX))
                .collect()
        }
    }
}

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
