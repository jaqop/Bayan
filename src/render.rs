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

/// Theme tiles side by side in the settings panel.
const TILES_PER_ROW: i32 = 8;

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
        bg: rgb(0x0d1117),
        fg: rgb(0xe6edf3),
        palette: [
            rgb(0x0d1117),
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

/// Keep a control inside the window after the ledger is scaled down.
fn clamp_rect_bottom(r: Rect, limit: i32) -> Rect {
    if r.1 + r.3 > limit {
        (r.0, r.1, r.2, (limit - r.1).max(1))
    } else {
        r
    }
}

/// A preferred width between `min_w` and `max_w`. `i32::clamp` panics when
/// the floor is above the ceiling, which a 150% text size does to a 700px
/// window (`430 * 1.5` against `fw - 60`). The ceiling wins.
fn span_in(preferred: i32, min_w: i32, max_w: i32) -> i32 {
    let max_w = max_w.max(0);
    preferred.max(min_w).min(max_w)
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

/// Bar colour for a progress state. On a light tab bar the paused amber
/// `#f2cc60` is 1.11:1, so that state takes [`crate::theme::bar_accent`].
fn progress_color(p: crate::term::Progress, on_light_bar: bool) -> (u8, u8, u8) {
    use crate::term::ProgressState::*;
    match p.state {
        Normal | Indeterminate if on_light_bar => {
            crate::theme::bar_accent(crate::theme::BarAccent::Green, false)
        }
        Normal | Indeterminate => (0x2e, 0xa0, 0x43),
        Error => (0xcf, 0x22, 0x2e),
        Paused => crate::theme::bar_accent(crate::theme::BarAccent::Amber, !on_light_bar),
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

/// Fixed tab width in cells — the app's click hit-test relies on this.
pub const TAB_CELLS: f32 = 24.0;
/// A tab never shrinks below this: "sh" must still be a clickable target.
pub const TAB_MIN_CELLS: f32 = 9.0;
/// Gap between tab cards, and the insets the title is fitted inside.
const TAB_GAP: i32 = 10;
const TAB_TOP: i32 = 7;
const TITLE_LEFT: i32 = 12;
const TITLE_RIGHT: i32 = 4;
/// Room kept for the attention/busy dot, and the plain right inset when
/// there is no dot.
const DOT_ROOM: i32 = 14;
const EDGE_ROOM: i32 = 4;

/// Pixels the title may occupy inside a tab card of width `tabw`.
/// `has_close` reserves the ×; `has_dot` reserves the status dot. The draw
/// loop and the tab-title test both go through here, so the numbers cannot
/// drift apart.
pub(crate) fn title_avail(tabw: i32, close_w: i32, has_close: bool, has_dot: bool) -> i32 {
    let right = if has_close {
        close_w + TITLE_RIGHT
    } else {
        TITLE_RIGHT
    };
    let dot = if has_dot { DOT_ROOM } else { EDGE_ROOM };
    (tabw - right - dot - TITLE_LEFT).max(0)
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

/// The proportional font window chrome uses for Arabic. Inbox on every
/// Windows since Vista; where it is missing, cosmic-text falls back to a
/// font that has the glyphs (the bundled Amiri).
const UI_ARABIC_FAMILY: &str = "Segoe UI";

/// The inbox Windows font for chrome text in a script the terminal font does
/// not draw well or at all. `None` keeps the terminal font: Latin, Greek and
/// Cyrillic. Han characters are shared by four languages that write some of
/// them differently, so their font follows the interface language.
fn ui_family(c: char) -> Option<&'static str> {
    if is_arabic(c) {
        return Some(UI_ARABIC_FAMILY);
    }
    match c as u32 {
        // Armenian, Hebrew, Georgian
        0x0530..=0x05ff | 0x10a0..=0x10ff => Some("Segoe UI"),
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
    /// full-width hit strip per action row
    pub rows: Vec<Rect>,
    /// 1 when the card fits. Below 1 every row was scaled into the window.
    pub fit: f32,
}

impl ShortcutsLayout {
    fn fit_into(&mut self, top: i32, frame_h: i32) {
        let (_, y, _, h) = self.card;
        let span = y.saturating_sub(top) + h;
        let room = frame_h.saturating_sub(top).saturating_sub(8);
        if room <= 0 || span <= room {
            self.fit = 1.0;
            return;
        }
        let fit = room as f32 / span as f32;
        self.fit = fit;
        let sy = |v: i32| top + ((v - top) as f32 * fit).round() as i32;
        let sh = |v: i32| ((v as f32) * fit).round().max(1.0) as i32;
        let (x, _, w, _) = self.card;
        let ny = sy(y);
        let nh = sh(h).min((frame_h - 8 - ny).max(1));
        self.card = (x, ny, w, nh);
        self.rowh = sh(self.rowh);
        let limit = frame_h - 8;
        self.rows = self
            .rows
            .iter()
            .copied()
            .map(|r| {
                let y = sy(r.1);
                // edge to edge: a height rounded on its own can reach the next row
                let mut h = (sy(r.1 + r.3) - y).max(1);
                if y + h > limit {
                    h = (limit - y).max(1);
                }
                (r.0, y, r.2, h)
            })
            .collect();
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

/// Every clickable region of the settings panel (draw + hit-test agree).
pub struct SettingsLayout {
    pub card: Rect,
    pub head_h: i32,
    pub rowh: i32,
    /// UI/UX 3i: the search field at the top of the panel
    pub search: Rect,
    /// UI/UX 3b: (row top, heading) for each visible group, empty while a
    /// search query is active
    pub headings: Vec<(i32, &'static str)>,
    /// header button that opens the shortcuts editor
    pub shortcuts_btn: Rect,
    /// the interface-language switch, beside the shortcuts button; it
    /// names the OTHER language in that language
    pub lang_btn: Rect,
    /// footer button: the short list of settings, or all of them
    pub more_btn: Rect,
    pub theme_tiles: Vec<Rect>,
    pub font_label_y: i32,
    pub font_prev: Rect,
    pub font_next: Rect,
    pub size_label_y: i32,
    pub size_minus: Rect,
    pub size_plus: Rect,
    pub arabic_label_y: i32,
    pub arabic_prev: Rect,
    pub arabic_next: Rect,
    pub cursor_label_y: i32,
    pub cursor_btns: [Rect; 3],
    pub blink_label_y: i32,
    pub blink_toggle: Rect,
    /// cursor trail toggle (Appearance)
    pub trail_label_y: i32,
    pub trail_toggle: Rect,
    pub scroll_label_y: i32,
    pub scroll_minus: Rect,
    pub scroll_plus: Rect,
    pub copy_label_y: i32,
    pub copy_toggle: Rect,
    pub liga_label_y: i32,
    pub liga_toggle: Rect,
    pub bell_label_y: i32,
    /// segmented control, left→right: [صامت, صوت, تنبيه] (RTL: تنبيه first)
    pub bell_btns: [Rect; 3],
    pub notif_label_y: i32,
    pub notif_toggle: Rect,
    pub pad_label_y: i32,
    pub pad_minus: Rect,
    pub pad_plus: Rect,
    pub opacity_label_y: i32,
    pub opacity_minus: Rect,
    pub opacity_plus: Rect,
    pub shell_label_y: i32,
    pub shell_prev: Rect,
    pub shell_next: Rect,
    pub bar_label_y: i32,
    pub bar_toggle: Rect,
    pub close_label_y: i32,
    pub close_toggle: Rect,
    /// closing with programs running, left→right: [ask, keep, stop] (Behavior)
    pub on_close_label_y: i32,
    pub on_close_btns: [Rect; 3],
    pub appearance_label_y: i32,
    /// segmented control, left→right: النظام، داكن، فاتح
    pub appearance_btns: [Rect; 3],
    /// wheel speed stepper (Behavior)
    pub wheel_speed_label_y: i32,
    pub wheel_speed_minus: Rect,
    pub wheel_speed_plus: Rect,
    /// trim trailing whitespace on copy (Behavior)
    pub trim_label_y: i32,
    pub trim_toggle: Rect,
    /// large-paste warn limit stepper (Behavior)
    pub paste_label_y: i32,
    pub paste_minus: Rect,
    pub paste_plus: Rect,
    /// new-tab position, left→right: [end, after current] (Behavior)
    pub newtab_label_y: i32,
    pub newtab_btns: [Rect; 2],
    /// startup mode, left→right: [normal, maximized, fullscreen] (System)
    pub startup_label_y: i32,
    pub startup_btns: [Rect; 3],
    /// always on top (System)
    pub topmost_label_y: i32,
    pub topmost_toggle: Rect,
    /// inactive-pane dim stepper (Appearance)
    pub dim_label_y: i32,
    pub dim_minus: Rect,
    pub dim_plus: Rect,
    /// cursor thickness stepper (Appearance)
    pub thick_label_y: i32,
    pub thick_minus: Rect,
    pub thick_plus: Rect,
    /// cursor colour dropdown (Appearance)
    pub cursor_color_label_y: i32,
    pub cursor_color_btn: Rect,
    /// unfocused cursor, left→right: [none, hollow] (Appearance)
    pub unfocused_label_y: i32,
    pub unfocused_btns: [Rect; 2],
    /// pane border thickness stepper (Appearance)
    pub border_label_y: i32,
    pub border_minus: Rect,
    pub border_plus: Rect,
    /// startup directory dropdown (System)
    pub startup_dir_label_y: i32,
    pub startup_dir_btn: Rect,
    /// middle-click paste toggle (Behavior)
    pub mid_paste_label_y: i32,
    pub mid_paste_toggle: Rect,
    /// hide mouse while typing toggle (Behavior)
    pub hide_mouse_label_y: i32,
    pub hide_mouse_toggle: Rect,
    pub fast_label_y: i32,
    pub fast_toggle: Rect,
    /// bold-as-bright toggle (Appearance)
    pub bold_bright_label_y: i32,
    pub bold_bright_toggle: Rect,
    /// minimum contrast stepper (Appearance)
    pub contrast_label_y: i32,
    pub contrast_minus: Rect,
    pub contrast_plus: Rect,
    /// alt-screen scroll toggle (Behavior)
    pub alt_scroll_label_y: i32,
    pub alt_scroll_toggle: Rect,
    /// focus follows mouse toggle (Behavior)
    pub focus_mouse_label_y: i32,
    pub focus_mouse_toggle: Rect,
    /// startup columns stepper (System)
    pub startup_cols_label_y: i32,
    pub startup_cols_minus: Rect,
    pub startup_cols_plus: Rect,
    /// startup rows stepper (System)
    pub startup_rows_label_y: i32,
    pub startup_rows_minus: Rect,
    pub startup_rows_plus: Rect,
    /// tab title mode, left→right: [dir, command, shell] (Behavior)
    pub title_mode_label_y: i32,
    pub title_mode_btns: [Rect; 3],
    /// line height stepper (Appearance)
    pub line_height_label_y: i32,
    pub line_height_minus: Rect,
    pub line_height_plus: Rect,
    /// bold weight stepper (Appearance)
    pub bold_weight_label_y: i32,
    pub bold_weight_minus: Rect,
    pub bold_weight_plus: Rect,
    /// digit shaping, left→right: [none, arabic, context] (Appearance)
    pub digit_shaping_label_y: i32,
    pub digit_shaping_btns: [Rect; 3],
    /// 1 when the card fits. Below 1 the whole ledger was scaled so the
    /// last row stays inside the window. Drawing uses the same factor.
    pub fit: f32,
}

/// UI/UX 3b: the four group headings, in display order.
pub(crate) fn settings_group_label(g: usize) -> &'static str {
    match g {
        0 => crate::lang::tr("المظهر", "Appearance"),
        1 => crate::lang::tr("السلوك", "Behavior"),
        2 => crate::lang::tr("الإشعارات", "Notifications"),
        _ => crate::lang::tr("النظام", "System"),
    }
}

/// The rows most people come for: how it looks, which shell, copying, and what
/// happens at start and at close. Everything else is one button or one search
/// away. -1 is the theme tile row.
const BASIC_SETTINGS: [i32; 14] = [-1, 0, 1, 2, 3, 7, 8, 14, 42, 11, 12, 15, 20, 27];

fn settings_more_label(all: bool) -> &'static str {
    if all {
        crate::lang::tr("إعدادات أقل", "Fewer settings")
    } else {
        crate::lang::tr("إعدادات أكثر", "More settings")
    }
}

/// UI/UX 3i: one label per settings row — the single source the search
/// filter, the drawn label and the focus order all read. -1 is the theme row.
#[cfg(test)]
fn settings_row_label(row: i32) -> &'static str {
    settings_row_label_in(row, crate::lang::get())
}

fn settings_hint() -> &'static str {
    crate::lang::tr("انقر للتغيير · Esc للإغلاق", "Click to change · Esc closes")
}

/// Bell segments, in `BELL_SEGMENTS` order.
fn bell_labels() -> [&'static str; 3] {
    [
        crate::lang::tr("صامت", "Silent"),
        crate::lang::tr("صوت", "Sound"),
        crate::lang::tr("تنبيه", "Alert"),
    ]
}

/// New-tab position segments.
fn newtab_labels() -> [&'static str; 2] {
    [
        crate::lang::tr("النهاية", "End"),
        crate::lang::tr("بعد الحالي", "After current"),
    ]
}

/// Startup-mode segments.
fn startup_labels() -> [&'static str; 3] {
    [
        crate::lang::tr("عادي", "Normal"),
        crate::lang::tr("مكبّر", "Maximized"),
        crate::lang::tr("ملء الشاشة", "Fullscreen"),
    ]
}

/// Segments for closing with programs running, in `OnClose::ALL` order.
fn on_close_labels() -> [&'static str; 3] {
    [
        crate::lang::tr("اسألني", "Ask"),
        crate::lang::tr("إبقاؤها تعمل", "Keep running"),
        crate::lang::tr("إيقافها", "Stop"),
    ]
}

/// Unfocused-cursor segments.
fn unfocused_labels() -> [&'static str; 2] {
    [
        crate::lang::tr("بلا", "None"),
        crate::lang::tr("مفرّغ", "Hollow"),
    ]
}

/// Tab-title segments.
fn title_mode_labels() -> [&'static str; 3] {
    [
        crate::lang::tr("مجلد", "Folder"),
        crate::lang::tr("أمر", "Command"),
        crate::lang::tr("صدفة", "Shell"),
    ]
}

/// Digit-shaping segments.
fn digit_shaping_labels() -> [&'static str; 3] {
    [
        crate::lang::tr("بلا", "None"),
        crate::lang::tr("عربي", "Arabic"),
        crate::lang::tr("سياق", "Context"),
    ]
}

/// Windows light/dark segments, in `APPEARANCE_SEGMENTS` order.
fn appearance_labels() -> [&'static str; 3] {
    crate::theme::APPEARANCE_SEGMENTS.map(|mode| mode.label())
}

/// The settings header's button to the shortcuts editor.
fn shortcuts_label() -> String {
    crate::lang::chevron_label(crate::lang::tr("الاختصارات", "Shortcuts"))
}

/// The settings header's language button: the current language in its own
/// words, opening the list.
fn language_label() -> String {
    crate::lang::chevron_label(crate::lang::get().native_name())
}

fn settings_row_label_in(row: i32, lang: crate::lang::Lang) -> &'static str {
    use crate::lang::pick;
    match row {
        -1 => pick(lang, "المظهر", "Theme"),
        0 => pick(lang, "الخطّ", "Font"),
        1 => pick(lang, "حجم الخطّ", "Font size"),
        2 => pick(lang, "خط العربية", "Arabic font"),
        3 => pick(lang, "المؤشّر", "Cursor"),
        4 => pick(lang, "وميض المؤشّر", "Cursor blink"),
        5 => pick(
            lang,
            "سجلّ التمرير (التبويبات الجديدة)",
            "Scrollback (new tabs)",
        ),
        6 => pick(lang, "الحواشي", "Padding"),
        7 => pick(lang, "شفافية النافذة", "Window opacity"),
        8 => pick(lang, "النسخ عند التحديد", "Copy on select"),
        9 => pick(lang, "الأربطة", "Ligatures"),
        10 => pick(lang, "الجرس", "Bell"),
        11 => pick(
            lang,
            "إشعار عند اكتمال الأوامر",
            "Notify when commands finish",
        ),
        12 => pick(lang, "الصدفة (التبويبات الجديدة)", "Shell (new tabs)"),
        13 => pick(
            lang,
            "إخفاء الشريط مع تبويب واحد",
            "Hide the bar with one tab",
        ),
        14 => pick(
            lang,
            "تأكيد الإغلاق أثناء أمر جارٍ",
            "Confirm close while a command runs",
        ),
        16 => pick(lang, "سرعة التمرير", "Scroll speed"),
        17 => pick(
            lang,
            "تشذيب المسافات عند النسخ",
            "Trim trailing space on copy",
        ),
        18 => pick(lang, "حدّ تحذير اللصق الكبير", "Large-paste warn limit"),
        19 => pick(lang, "موضع التبويب الجديد", "New tab position"),
        20 => pick(lang, "وضع بدء التشغيل", "Startup mode"),
        21 => pick(lang, "دائمًا في المقدّمة", "Always on top"),
        22 => pick(lang, "تعتيم اللوحات غير النشطة", "Dim inactive panes"),
        23 => pick(lang, "سماكة المؤشّر", "Cursor thickness"),
        24 => pick(lang, "لون المؤشّر", "Cursor color"),
        25 => pick(lang, "مؤشّر اللوحة غير النشطة", "Unfocused cursor"),
        26 => pick(lang, "سماكة حدود اللوحات", "Pane border thickness"),
        27 => pick(lang, "دليل بدء التشغيل", "Startup directory"),
        28 => pick(lang, "لصق بالزر الأوسط", "Middle-click paste"),
        29 => pick(
            lang,
            "إخفاء المؤشر أثناء الكتابة",
            "Hide mouse while typing",
        ),
        30 => pick(lang, "العريض بألوان ساطعة", "Bold as bright"),
        31 => pick(lang, "حدّ التباين الأدنى", "Minimum contrast"),
        32 => pick(lang, "تمرير الشاشة البديلة", "Alt-screen scroll"),
        33 => pick(lang, "التركيز يتبع الفأرة", "Focus follows mouse"),
        34 => pick(lang, "أعمدة بدء التشغيل", "Startup columns"),
        35 => pick(lang, "صفوف بدء التشغيل", "Startup rows"),
        36 => pick(lang, "عنوان التبويب", "Tab title"),
        37 => pick(lang, "ارتفاع السطر", "Line height"),
        38 => pick(lang, "وزن الخط العريض", "Bold weight"),
        39 => pick(lang, "تشكيل الأرقام", "Digit shaping"),
        40 => pick(lang, "كتابة أسرع، ذاكرة أكثر", "Faster typing, more memory"),
        41 => pick(lang, "أثر المؤشّر", "Cursor trail"),
        42 => pick(lang, "عند إغلاق النافذة", "When the window closes"),
        _ => pick(lang, "سمة النظام", "System theme"),
    }
}

impl SettingsLayout {
    /// The row that shows the selected theme's name: the heading right above
    /// the tiles. `None` when either is scrolled out or a search is on.
    fn theme_name_y(&self) -> Option<i32> {
        let tiles = self.theme_tiles.first()?.1;
        self.headings
            .iter()
            .map(|h| h.0)
            .find(|&y| y < tiles && tiles - y < self.rowh * 2)
    }

    /// Shrink the ledger from `top` when it would run past `frame_h`.
    /// A card that already fits is left byte-for-byte alone.
    fn fit_into(&mut self, top: i32, frame_h: i32) {
        let (_, y, _, h) = self.card;
        let span = y.saturating_sub(top) + h;
        let room = frame_h.saturating_sub(top).saturating_sub(8);
        if room <= 0 || span <= room {
            self.fit = 1.0;
            return;
        }
        let fit = room as f32 / span as f32;
        self.fit = fit;
        // hidden rows keep their -1 sentinel; zero rects stay zero
        let sy = |v: i32| {
            if v < 0 {
                v
            } else {
                top + ((v - top) as f32 * fit).round() as i32
            }
        };
        let sh = |v: i32| ((v as f32) * fit).round().max(1.0) as i32;
        let sr = |r: Rect| {
            if r.2 == 0 || r.3 == 0 {
                r
            } else {
                (r.0, sy(r.1), r.2, sh(r.3))
            }
        };
        self.card = sr(self.card);
        self.head_h = sh(self.head_h);
        self.rowh = sh(self.rowh);
        self.search = sr(self.search);
        self.headings = self.headings.iter().map(|&(y, t)| (sy(y), t)).collect();
        self.shortcuts_btn = sr(self.shortcuts_btn);
        self.lang_btn = sr(self.lang_btn);
        self.more_btn = sr(self.more_btn);
        self.theme_tiles = self.theme_tiles.iter().copied().map(sr).collect();
        self.font_label_y = sy(self.font_label_y);
        self.font_prev = sr(self.font_prev);
        self.font_next = sr(self.font_next);
        self.size_label_y = sy(self.size_label_y);
        self.size_minus = sr(self.size_minus);
        self.size_plus = sr(self.size_plus);
        self.arabic_label_y = sy(self.arabic_label_y);
        self.arabic_prev = sr(self.arabic_prev);
        self.arabic_next = sr(self.arabic_next);
        self.cursor_label_y = sy(self.cursor_label_y);
        self.cursor_btns = self.cursor_btns.map(sr);
        self.blink_label_y = sy(self.blink_label_y);
        self.blink_toggle = sr(self.blink_toggle);
        self.trail_label_y = sy(self.trail_label_y);
        self.trail_toggle = sr(self.trail_toggle);
        self.scroll_label_y = sy(self.scroll_label_y);
        self.scroll_minus = sr(self.scroll_minus);
        self.scroll_plus = sr(self.scroll_plus);
        self.copy_label_y = sy(self.copy_label_y);
        self.copy_toggle = sr(self.copy_toggle);
        self.liga_label_y = sy(self.liga_label_y);
        self.liga_toggle = sr(self.liga_toggle);
        self.bell_label_y = sy(self.bell_label_y);
        self.bell_btns = self.bell_btns.map(sr);
        self.notif_label_y = sy(self.notif_label_y);
        self.notif_toggle = sr(self.notif_toggle);
        self.pad_label_y = sy(self.pad_label_y);
        self.pad_minus = sr(self.pad_minus);
        self.pad_plus = sr(self.pad_plus);
        self.opacity_label_y = sy(self.opacity_label_y);
        self.opacity_minus = sr(self.opacity_minus);
        self.opacity_plus = sr(self.opacity_plus);
        self.shell_label_y = sy(self.shell_label_y);
        self.shell_prev = sr(self.shell_prev);
        self.shell_next = sr(self.shell_next);
        self.bar_label_y = sy(self.bar_label_y);
        self.bar_toggle = sr(self.bar_toggle);
        self.close_label_y = sy(self.close_label_y);
        self.close_toggle = sr(self.close_toggle);
        self.on_close_label_y = sy(self.on_close_label_y);
        self.on_close_btns = self.on_close_btns.map(sr);
        self.appearance_label_y = sy(self.appearance_label_y);
        self.appearance_btns = self.appearance_btns.map(sr);
        self.wheel_speed_label_y = sy(self.wheel_speed_label_y);
        self.wheel_speed_minus = sr(self.wheel_speed_minus);
        self.wheel_speed_plus = sr(self.wheel_speed_plus);
        self.trim_label_y = sy(self.trim_label_y);
        self.trim_toggle = sr(self.trim_toggle);
        self.paste_label_y = sy(self.paste_label_y);
        self.paste_minus = sr(self.paste_minus);
        self.paste_plus = sr(self.paste_plus);
        self.newtab_label_y = sy(self.newtab_label_y);
        self.newtab_btns = self.newtab_btns.map(sr);
        self.startup_label_y = sy(self.startup_label_y);
        self.startup_btns = self.startup_btns.map(sr);
        self.topmost_label_y = sy(self.topmost_label_y);
        self.topmost_toggle = sr(self.topmost_toggle);
        self.dim_label_y = sy(self.dim_label_y);
        self.dim_minus = sr(self.dim_minus);
        self.dim_plus = sr(self.dim_plus);
        self.thick_label_y = sy(self.thick_label_y);
        self.thick_minus = sr(self.thick_minus);
        self.thick_plus = sr(self.thick_plus);
        self.cursor_color_label_y = sy(self.cursor_color_label_y);
        self.cursor_color_btn = sr(self.cursor_color_btn);
        self.unfocused_label_y = sy(self.unfocused_label_y);
        self.unfocused_btns = self.unfocused_btns.map(sr);
        self.border_label_y = sy(self.border_label_y);
        self.border_minus = sr(self.border_minus);
        self.border_plus = sr(self.border_plus);
        self.startup_dir_label_y = sy(self.startup_dir_label_y);
        self.startup_dir_btn = sr(self.startup_dir_btn);
        self.mid_paste_label_y = sy(self.mid_paste_label_y);
        self.mid_paste_toggle = sr(self.mid_paste_toggle);
        self.hide_mouse_label_y = sy(self.hide_mouse_label_y);
        self.hide_mouse_toggle = sr(self.hide_mouse_toggle);
        self.fast_label_y = sy(self.fast_label_y);
        self.fast_toggle = sr(self.fast_toggle);
        self.bold_bright_label_y = sy(self.bold_bright_label_y);
        self.bold_bright_toggle = sr(self.bold_bright_toggle);
        self.contrast_label_y = sy(self.contrast_label_y);
        self.contrast_minus = sr(self.contrast_minus);
        self.contrast_plus = sr(self.contrast_plus);
        self.alt_scroll_label_y = sy(self.alt_scroll_label_y);
        self.alt_scroll_toggle = sr(self.alt_scroll_toggle);
        self.focus_mouse_label_y = sy(self.focus_mouse_label_y);
        self.focus_mouse_toggle = sr(self.focus_mouse_toggle);
        self.startup_cols_label_y = sy(self.startup_cols_label_y);
        self.startup_cols_minus = sr(self.startup_cols_minus);
        self.startup_cols_plus = sr(self.startup_cols_plus);
        self.startup_rows_label_y = sy(self.startup_rows_label_y);
        self.startup_rows_minus = sr(self.startup_rows_minus);
        self.startup_rows_plus = sr(self.startup_rows_plus);
        self.title_mode_label_y = sy(self.title_mode_label_y);
        self.title_mode_btns = self.title_mode_btns.map(sr);
        self.line_height_label_y = sy(self.line_height_label_y);
        self.line_height_minus = sr(self.line_height_minus);
        self.line_height_plus = sr(self.line_height_plus);
        self.bold_weight_label_y = sy(self.bold_weight_label_y);
        self.bold_weight_minus = sr(self.bold_weight_minus);
        self.bold_weight_plus = sr(self.bold_weight_plus);
        self.digit_shaping_label_y = sy(self.digit_shaping_label_y);
        self.digit_shaping_btns = self.digit_shaping_btns.map(sr);
        let limit = frame_h - 8;
        if self.card.1 + self.card.3 > limit {
            self.card.3 = (limit - self.card.1).max(1);
        }
        self.close_toggle = clamp_rect_bottom(self.close_toggle, limit);
        self.on_close_btns = self.on_close_btns.map(|r| clamp_rect_bottom(r, limit));
        self.appearance_btns = self.appearance_btns.map(|r| clamp_rect_bottom(r, limit));
        self.startup_btns = self.startup_btns.map(|r| clamp_rect_bottom(r, limit));
        self.newtab_btns = self.newtab_btns.map(|r| clamp_rect_bottom(r, limit));
        self.topmost_toggle = clamp_rect_bottom(self.topmost_toggle, limit);
        self.thick_plus = clamp_rect_bottom(self.thick_plus, limit);
        self.thick_minus = clamp_rect_bottom(self.thick_minus, limit);
        self.border_plus = clamp_rect_bottom(self.border_plus, limit);
        self.border_minus = clamp_rect_bottom(self.border_minus, limit);
        self.unfocused_btns = self.unfocused_btns.map(|r| clamp_rect_bottom(r, limit));
        self.cursor_color_btn = clamp_rect_bottom(self.cursor_color_btn, limit);
        self.startup_dir_btn = clamp_rect_bottom(self.startup_dir_btn, limit);
        self.mid_paste_toggle = clamp_rect_bottom(self.mid_paste_toggle, limit);
        self.hide_mouse_toggle = clamp_rect_bottom(self.hide_mouse_toggle, limit);
        self.fast_toggle = clamp_rect_bottom(self.fast_toggle, limit);
        self.bold_bright_toggle = clamp_rect_bottom(self.bold_bright_toggle, limit);
        self.contrast_plus = clamp_rect_bottom(self.contrast_plus, limit);
        self.contrast_minus = clamp_rect_bottom(self.contrast_minus, limit);
        self.alt_scroll_toggle = clamp_rect_bottom(self.alt_scroll_toggle, limit);
        self.focus_mouse_toggle = clamp_rect_bottom(self.focus_mouse_toggle, limit);
        self.trail_toggle = clamp_rect_bottom(self.trail_toggle, limit);
        self.startup_cols_plus = clamp_rect_bottom(self.startup_cols_plus, limit);
        self.startup_cols_minus = clamp_rect_bottom(self.startup_cols_minus, limit);
        self.startup_rows_plus = clamp_rect_bottom(self.startup_rows_plus, limit);
        self.startup_rows_minus = clamp_rect_bottom(self.startup_rows_minus, limit);
        self.title_mode_btns = self.title_mode_btns.map(|r| clamp_rect_bottom(r, limit));
        self.line_height_plus = clamp_rect_bottom(self.line_height_plus, limit);
        self.line_height_minus = clamp_rect_bottom(self.line_height_minus, limit);
        self.bold_weight_plus = clamp_rect_bottom(self.bold_weight_plus, limit);
        self.bold_weight_minus = clamp_rect_bottom(self.bold_weight_minus, limit);
        self.digit_shaping_btns = self.digit_shaping_btns.map(|r| clamp_rect_bottom(r, limit));
    }
}

/// The bell segments' modes in bell_btns order (left→right on screen, so
/// the RTL-first default تنبيه sits rightmost, beside the label).
pub const BELL_SEGMENTS: [crate::config::BellMode; 3] = [
    crate::config::BellMode::Silent,
    crate::config::BellMode::Sound,
    crate::config::BellMode::Attention,
];

/// Everything the settings panel displays (current values of each control).
pub struct SettingsView<'a> {
    /// Gallery tile to ring, when a named scheme is selected.
    pub theme: Option<usize>,
    /// النظام / داكن / فاتح, when no named scheme is selected.
    pub appearance: Option<crate::theme::ThemeChoice>,
    pub font_family: &'a str,
    pub font_size: i32,
    /// the Arabic font's name, or the "Auto" label
    pub arabic_font: &'a str,
    pub cursor: crate::config::CursorStyle,
    pub cursor_blink: bool,
    pub cursor_trail: bool,
    pub scrollback: usize,
    pub copy_on_select: bool,
    pub ligatures: bool,
    pub bell: crate::config::BellMode,
    pub notifications: bool,
    pub padding: i32,
    pub opacity_pct: i32,
    pub shell: &'a str,
    pub hide_single_tab: bool,
    pub confirm_close: bool,
    pub on_close: crate::keep::OnClose,
    /// wheel speed, percent (100 = three lines a notch)
    pub wheel_speed_pct: i32,
    pub copy_trim_trailing: bool,
    pub paste_warn_chars: usize,
    pub new_tab_after_current: bool,
    pub startup_mode: crate::config::StartupMode,
    pub always_on_top: bool,
    pub inactive_dim: u32,
    pub cursor_thickness_pct: u32,
    /// localized name of the current cursor colour preset
    pub cursor_color_name: String,
    pub unfocused_hollow: bool,
    pub pane_border: u32,
    /// display name of the current startup directory (Default / Home / path)
    pub startup_dir_name: String,
    pub middle_click_paste: bool,
    pub hide_mouse_on_typing: bool,
    pub fast_screen: bool,
    pub bold_as_bright: bool,
    pub min_contrast: f32,
    pub alt_screen_scroll: bool,
    pub focus_follows_mouse: bool,
    pub startup_cols: u16,
    pub startup_rows: u16,
    /// tab title mode segment index: 0 dir, 1 command, 2 shell
    pub title_mode: usize,
    /// line height as percent (100 = historical)
    pub line_height_pct: u32,
    /// CSS-style bold weight (700 = historical)
    pub bold_weight: u16,
    /// digit shaping segment index: 0 none, 1 arabic, 2 context
    pub digit_shaping: usize,
    /// UI/UX 3i: the live search query filtering the rows
    pub query: &'a str,
    /// UI/UX 3j: index into `settings_focusables`, when keyboard-focused
    pub focus: Option<usize>,
    /// UI/UX 3c/3d: an open choice dropdown (font / Arabic font / shell)
    pub menu: Option<SettingsMenuView<'a>>,
}

/// UI/UX 3c/3d: the open dropdown's filtered items and cursor. `kind` is
/// 0 = terminal font, 1 = Arabic font, 2 = shell profile.
pub struct SettingsMenuView<'a> {
    pub kind: u8,
    pub query: &'a str,
    pub sel: usize,
    pub scroll: usize,
    pub items: &'a [String],
}

/// Geometry of the choice dropdown, shared by draw and hit-test.
pub struct SettingsMenuLayout {
    pub card: Rect,
    pub search: Rect,
    pub rows: Vec<Rect>,
    pub up: Rect,
    pub down: Rect,
    /// index of `rows[0]` within the filtered items
    pub first: usize,
}

/// Most dropdown rows on screen at once; the rest scroll.
pub const MENU_ROWS: usize = 8;

/// Is (px, py) inside a rect?
pub fn rect_hit((rx, ry, rw, rh): Rect, px: f64, py: f64) -> bool {
    px >= rx as f64 && px < (rx + rw) as f64 && py >= ry as f64 && py < (ry + rh) as f64
}

/// One row of the agent cockpit (Ctrl+Shift+D): a tab at a glance.
pub struct CockpitEntry {
    pub title: String,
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
    /// how far outside the grid that border stands (0: on its edge cells);
    /// without one, the padding to the grid's left
    pub frame_room: i32,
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

/// The tab bar is the page at 80%. Caption glyphs and accents are measured
/// against this, not against the page itself.
fn chrome_bar_bg(bg: (u8, u8, u8)) -> (u8, u8, u8) {
    (
        (bg.0 as f32 * 0.80) as u8,
        (bg.1 as f32 * 0.80) as u8,
        (bg.2 as f32 * 0.80) as u8,
    )
}

/// Caption buttons and the gear. The same ink as ‹ › +, except the close
/// button under the pointer, which is white on the red hover.
fn caption_glyph(fg: (u8, u8, u8), close_hovered: bool) -> (u8, u8, u8) {
    if close_hovered {
        (0xff, 0xff, 0xff)
    } else {
        fg
    }
}

/// Hover fill. Close stays red. The others are the dark slate on a dark
/// bar. On a light bar the hover is a darker step of the bar itself:
/// subtracting from the page (`bg − 0x20`) lands lighter than the bar
/// and the chip disappears.
fn caption_hover(bg: (u8, u8, u8), close: bool) -> (u8, u8, u8) {
    if close {
        (0xc4, 0x2b, 0x1c)
    } else if crate::theme::title_bar_dark_for(bg) {
        (0x33, 0x3c, 0x48)
    } else {
        let bar = chrome_bar_bg(bg);
        (
            bar.0.saturating_sub(0x18),
            bar.1.saturating_sub(0x18),
            bar.2.saturating_sub(0x18),
        )
    }
}

/// Ink for a dark card when the page is light. Dark pages keep their own
/// foreground, which is already light.
fn theme_card_ink(bg: (u8, u8, u8), fg: (u8, u8, u8)) -> (u8, u8, u8) {
    if crate::theme::title_bar_dark_for(bg) {
        fg
    } else {
        crate::theme::DARK.fg
    }
}

/// The search bar's underline. The dark page keeps the Blow amber; the
/// light page uses the bar's amber accent, which clears 3:1 on the paper.
fn search_line(page: (u8, u8, u8)) -> (u8, u8, u8) {
    if crate::theme::title_bar_dark_for(page) {
        PALETTE[11]
    } else {
        crate::theme::bar_accent(crate::theme::BarAccent::Amber, false)
    }
}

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
        if !continued || explicit != ParagraphDir::Default {
            self.open = if explicit != ParagraphDir::Default {
                explicit
            } else {
                auto
            };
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
    use alacritty_terminal::index::{Column, Line};
    let prev = Line(viewport_row as i32 - display_offset - 1);
    if prev < term.grid().topmost_line() {
        return false;
    }
    let col = Column(term.columns().saturating_sub(1));
    term.grid()[prev][col].flags.contains(Flags::WRAPLINE)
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
        let w = if cell.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        };
        cells.push(SnapCell {
            col: cell.point.column.0,
            w,
            c: if cell.flags.intersects(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            },
            zw: cell.zerowidth().map(|z| z.to_vec()).unwrap_or_default(),
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags,
        });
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
        let w = if cell.flags.contains(Flags::WIDE_CHAR) {
            2
        } else {
            1
        };
        cells.push(SnapCell {
            col,
            w,
            c: if cell.flags.intersects(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            },
            zw: cell.zerowidth().map(|z| z.to_vec()).unwrap_or_default(),
            fg: cell.fg,
            bg: cell.bg,
            flags: cell.flags,
        });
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
    let shape_digits = match digits {
        crate::config::DigitShaping::Arabic => true,
        crate::config::DigitShaping::Context => cells[..end]
            .iter()
            .any(|ci| crate::bidi::is_arabic_letter(ci.c)),
        crate::config::DigitShaping::None => false,
    };

    let mut segs: Vec<Seg> = Vec::new();
    let mut cur_bytes: Option<(usize, usize)> = None;
    let mut nbytes = 0usize;
    let mut char_cols: Vec<usize> = Vec::new();
    let mut full = String::new();
    for ci in &cells[..end] {
        let mut piece = String::new();
        ci.push_text(&mut piece);
        if shape_digits {
            piece = piece
                .chars()
                .map(|c| {
                    if c.is_ascii_digit() {
                        char::from_u32(0x0660 + (c as u32 - '0' as u32)).unwrap_or(c)
                    } else {
                        c
                    }
                })
                .collect();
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

/// The bundled fonts. They stay in the program file: a copy on the heap would
/// be megabytes more in every window.
fn load_bundled(db: &mut cosmic_text::fontdb::Database) {
    for font in [AMIRI, AMIRI_BOLD, KAWKAB_MONO, SYMBOLS, FLAGS] {
        db.load_font_source(cosmic_text::fontdb::Source::Binary(std::sync::Arc::new(
            font,
        )));
    }
}

/// The bundled font for a character no installed font can be trusted with.
fn symbol_family(c: char) -> Option<&'static str> {
    match c {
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
            Some((axis.min_value()..=axis.max_value()).contains(&f32::from(want)))
        });
        if face.weight.0 == want || variable.flatten() == Some(true) {
            return want;
        }
        let closer = |w: u16| face.weight.0.abs_diff(want) < w.abs_diff(want);
        if nearest.is_none_or(closer) {
            nearest = Some(face.weight.0);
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
    /// pointer over the settings gear
    pub hover_gear: bool,
    /// pointer over the session.json quick-access button
    pub hover_tabs_button: bool,
    /// The side panel's button is under the pointer / the panel is open.
    pub hover_side_button: bool,
    pub side_open: bool,
    /// Optional short cursor trail, read from config when this renderer is
    /// built. A trail change rebuilds through the cursor plan.
    pub cursor_trail: bool,
    trail: Option<Trail>,
    /// The cursor as last drawn, and the pane it was in.
    trail_cursor: Option<(Rect, Rect)>,
    /// Inactive-pane overlay alpha (0..=120), read from config at build.
    /// High Contrast scales it to its own stronger dim. A change rebuilds.
    inactive_dim: u32,
    /// Bar/underline cursor thickness percent (100 = historical), read from
    /// config at build. A change rebuilds.
    cursor_thickness: u32,
    /// Cursor colour override, read from config at build. None keeps the
    /// theme-derived colour. A change rebuilds.
    cursor_color_override: Option<(u8, u8, u8)>,
    /// Whether an unfocused pane draws a hollow outline cursor, read from
    /// config at build. A change rebuilds.
    unfocused_cursor_hollow: bool,
    /// Split-pane border thickness in pixels (1 = historical), read from
    /// config at build. A change rebuilds.
    pane_border: u32,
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
    shell_menu_end: i32,
    /// IME composition text, drawn at the focused cursor. winit keeps the
    /// IME's own composition window hidden, so this is the only place
    /// the text being composed shows.
    pub preedit: Option<String>,
    /// The focused cursor's box from the last frame (x, y, w, h): where
    /// the IME candidate window should sit.
    pub ime_spot: Option<(i32, i32, i32, i32)>,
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
    pub tab_count: usize,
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
    /// Every setting, or only [`BASIC_SETTINGS`]. The window starts with the
    /// short list; a bare `Renderer` lays out everything.
    pub settings_all: bool,
    /// The largest valid `settings_scroll` for the last layout (0 when the
    /// whole ledger fits). The wheel and page keys clamp against it.
    pub settings_scroll_max: i32,
    /// Row height and viewport height of the last settings layout, so the
    /// wheel and page keys scroll by whole rows / a page without re-laying out.
    pub settings_rowh: i32,
    pub settings_page: i32,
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
const CARD_BUTTON_PAD: i32 = 12;
const CARD_BUTTON_GAP: i32 = 10;

/// One row of the palette or the right-click menu: what it does, and the
/// shortcut that does the same (empty when there is none).
pub struct MenuRow {
    pub label: String,
    pub hint: String,
    /// Phase 4a: a group divider — a hairline, never selectable.
    pub separator: bool,
    /// Phase 4b: a destructive action (Close pane), in the warning ink.
    pub destructive: bool,
    /// From the bundled symbol font ([`crate::menu::icon`]).
    pub icon: Option<char>,
    /// The row opens a menu of its own.
    pub submenu: bool,
    /// A theme's background and four of its colours.
    pub swatch: Option<[(u8, u8, u8); 5]>,
}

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
            crate::bundled_fonts::load(font_system.db_mut(), f);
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
        let shade = |c: (u8, u8, u8), f: f32| {
            (
                (c.0 as f32 * f) as u8,
                (c.1 as f32 * f) as u8,
                (c.2 as f32 * f) as u8,
            )
        };
        // Theme side of the mapping. High Contrast off returns it unchanged,
        // so the stored chrome matches the colors the drawers fall back to.
        let card_ink = theme_card_ink(bg, fg);
        let theme_chrome = crate::a11y::ChromeColors {
            tab_bar: shade(bg, 0.80),
            title_bar: shade(bg, 0.80),
            title_text: caption_glyph(fg, false),
            palette: (0x16, 0x1b, 0x22),
            palette_text: card_ink,
            palette_sel: (0x21, 0x36, 0x50),
            palette_sel_text: (0xf0, 0xf6, 0xfc),
            card: (0x14, 0x19, 0x20),
            card_text: card_ink,
            scrollbar: fg,
            focus: if crate::theme::title_bar_dark_for(bg) {
                (0x2e, 0xa0, 0x43)
            } else {
                crate::theme::bar_accent(crate::theme::BarAccent::Green, false)
            },
            selection: SELECTION_RGBA.0,
            selection_text: fg,
            cursor: fg,
            muted: (0x9a, 0xa4, 0xb2),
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
        Self {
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
            hover_gear: false,
            hover_tabs_button: false,
            hover_side_button: false,
            side_open: false,
            cursor_trail: cfg.cursor_trail_on(),
            trail: None,
            trail_cursor: None,
            inactive_dim: cfg.inactive_dim_alpha(),
            cursor_thickness: cfg.cursor_thickness_pct(),
            cursor_color_override: cfg.cursor_color_override(),
            unfocused_cursor_hollow: cfg.unfocused_cursor_hollow(),
            pane_border: cfg.pane_border_px(),
            bold_as_bright: cfg.bold_as_bright_on(),
            min_contrast: cfg.min_contrast(),
            bold_weight: cfg.bold_weight(),
            bold_weights: Default::default(),
            digit_shaping: cfg.digit_shaping(),
            shell_menu_end: 0,
            preedit: None,
            ime_spot: None,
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
            tab_count: 0,
            hint_chips: Vec::new(),
            settings_scroll: 0,
            settings_all: true,
            settings_scroll_max: 0,
            settings_rowh: 0,
            settings_page: 0,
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
    fn group_chip_rect(&self) -> Option<Rect> {
        if self.bar_hidden {
            return None;
        }
        let (label, _) = self.group_chip.as_ref()?;
        let oy = self.tab_bar_h().round() as i32;
        // counted, not measured, for the reason `tab_width` gives; +5 is
        // the padding, the step mark and the attention dot
        let cells = (label.chars().count() as f32 + 5.0).clamp(6.0, 22.0);
        let w = (self.ui_cell_w() * cells) as i32;
        Some((self.side_button_end() + 4, 7, w, oy - 7 - 4))
    }

    /// Is (px, py) on the group chip? The whole bar height counts, so the
    /// chip is as easy to hit as a tab.
    pub fn group_chip_hit(&self, px: f64, py: f64) -> bool {
        let oy = self.tab_bar_h() as f64;
        self.group_chip_rect()
            .is_some_and(|(x, _, w, _)| px >= x as f64 && px < (x + w) as f64 && py < oy)
    }

    /// The side panel's button, first in the bar in every language.
    pub fn side_button_rect(&self) -> Rect {
        let (_, y, w, h) = self.settings_button_rect(0);
        (4, y, w, h)
    }

    pub fn side_button_hit(&self, px: f64, py: f64) -> bool {
        !self.bar_hidden && rect_hit(self.side_button_rect(), px, py)
    }

    fn side_button_end(&self) -> i32 {
        let (x, _, w, _) = self.side_button_rect();
        x + w
    }

    /// Where the first tab starts: after the panel's button, the chip and a gap.
    fn tabs_x0(&self) -> i32 {
        self.group_chip_rect()
            .map_or(self.side_button_end() + 2, |(x, _, w, _)| x + w + 6)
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

    fn ui_cell_w(&self) -> f32 {
        self.terminal_cell_w * self.ui_font_px() / self.terminal_metrics.font_size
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

    fn surface(&self, theme: (u8, u8, u8)) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.card
        } else {
            theme
        }
    }

    fn palette_fill(&self, theme: (u8, u8, u8)) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.palette
        } else {
            theme
        }
    }

    fn palette_sel_fill(&self, theme: (u8, u8, u8)) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.palette_sel
        } else {
            theme
        }
    }

    fn palette_sel_text(&self, theme: (u8, u8, u8)) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.palette_sel_text
        } else {
            theme
        }
    }

    fn window_fill(&self, theme: (u8, u8, u8)) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.tab_bar
        } else {
            theme
        }
    }

    fn edge_color(&self, theme: (u8, u8, u8)) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.title_text
        } else {
            theme
        }
    }

    fn focus_color(&self, theme: (u8, u8, u8)) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.focus
        } else {
            theme
        }
    }

    fn accent_color(&self, theme: (u8, u8, u8)) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.accent
        } else {
            theme
        }
    }

    /// A mark on the tab bar. Starts from the theme accent (the system
    /// accent under High Contrast) and moves until it clears `minimum`
    /// against the bar this frame paints. Caption text wants 4.5; a
    /// non-text mark wants 3. The light amber `#9a5f00` is only 3.06:1
    /// on that bar.
    fn ink_on_bar(&self, theme: (u8, u8, u8), minimum: f32) -> (u8, u8, u8) {
        let bar = self.window_fill(chrome_bar_bg(self.bg));
        crate::a11y::ensure_contrast(self.accent_color(theme), bar, minimum)
    }

    fn muted_color(&self, theme: (u8, u8, u8)) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.muted
        } else {
            theme
        }
    }

    /// Phase 5: the menu's shortcut hint, moved only as far as needed to
    /// clear 4.5:1 on the menu surface in every theme.
    fn menu_hint_ink(&self) -> (u8, u8, u8) {
        crate::a11y::ensure_contrast(
            self.muted_color((0x76, 0x82, 0x90)),
            self.palette_fill((0x16, 0x1b, 0x22)),
            4.5,
        )
    }

    /// Phase 5: the OFF toggle track, moved only as far as needed to clear
    /// 3:1 against the settings panel (non-text contrast). The ON track
    /// already clears it; the knob still carries the state.
    fn toggle_off_track(&self) -> (u8, u8, u8) {
        crate::a11y::ensure_contrast(
            self.surface((0x24, 0x2b, 0x34)),
            self.surface((0x14, 0x19, 0x20)),
            3.0,
        )
    }

    fn chrome_fg(&self) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.title_text
        } else {
            self.fg
        }
    }

    /// Ink on a dark card or popup. The cards stay dark in both themes, so a
    /// light page cannot lend them its dark foreground. High Contrast has
    /// already replaced `chrome.card_text` through `map_chrome`.
    fn card_ink(&self) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.card_text
        } else {
            theme_card_ink(self.bg, self.fg)
        }
    }

    fn chrome_fg_or(&self, theme: (u8, u8, u8)) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.title_text
        } else {
            theme
        }
    }

    fn on_control_text(&self) -> (u8, u8, u8) {
        if self.high_contrast {
            self.chrome.selection_text
        } else {
            (0xff, 0xff, 0xff)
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

    /// Shrink the chrome face to `fit` for one card, and hand back the
    /// metrics to restore. `fit` of 1 leaves the current face alone.
    fn apply_panel_fit(&mut self, fit: f32) -> (Metrics, f32, f32) {
        let saved = (self.metrics, self.cell_w, self.cell_h);
        if fit < 0.999 {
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
        let base = Attrs::new().family(Family::Name(self.family.as_str()));
        let ui_text = self.ui_text;
        // terminal rows: Arabic runs in the chosen Arabic font, if any
        let term_arabic = self
            .arabic_family
            .as_deref()
            .or(self.auto_arabic)
            .filter(|_| !ui_text);
        let arabic_upright = self.arabic_upright && !ui_text;
        let bold_w = |family: &str| {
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

    /// Width of the tab holding `title`: the title plus room for the status
    /// dot and the gap, clamped between TAB_MIN_CELLS and TAB_CELLS. Counted
    /// in chars rather than measured, because the tab bar is grid-aligned and
    /// measuring here would cost a shape on every frame.
    pub fn tab_width(&self, title: &str) -> i32 {
        // +7: 12px before the title, the close control and the status dot
        // after it, and the gap between tabs — with room to spare at any
        // DPI, so a title the tab was sized for is never cut
        let cells = (title.chars().count() as f32 + 7.0).clamp(TAB_MIN_CELLS, TAB_CELLS);
        (self.ui_cell_w() * cells) as i32
    }

    /// Height of the tab bar in pixels — pane content starts below it.
    /// Zero while hidden (single tab + the hide_single_tab setting).
    pub fn tab_bar_h(&self) -> f32 {
        if self.bar_hidden {
            0.0
        } else {
            (self.ui_cell_h() + 18.0 * self.dpi_scale).max(42.0 * self.dpi_scale)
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
                            cj.push_text(&mut s.text)
                        }
                        _ => {
                            let mut s = String::new();
                            cj.push_text(&mut s);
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
                if crate::boxdraw::covers(ci.c) && ci.zw.is_none() {
                    // to the same pixels as the cell's background
                    let left = x0 + (ci.col as f32 * self.cell_w).round() as i32;
                    let right = x0 + ((ci.col + ci.w) as f32 * self.cell_w).round() as i32;
                    let (w, h) = ((right - left).max(0) as u32, self.row_px);
                    if let Some(e) = self.atlas.drawn(ci.c, w, h) {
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
                    }
                } else if ci.c != ' ' {
                    let mut s = String::new();
                    ci.push_text(&mut s);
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
                    let roomy = symbol_family(ci.c) == Some(SYMBOLS_FAMILY)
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
        // Grid rows are column-exact, so the hover underline is too.
        if let Some((h0, h1)) = hover {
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

    /// UI/UX 2a: the exact complement of the pane rectangles inside the
    /// window — chrome, margins, divider gaps — as an edge-grid sweep. Pure
    /// so the coverage is unit-tested; a handful of panes means a tiny grid.
    pub fn opaque_complement(w: i32, h: i32, panes: &[Rect]) -> Vec<Rect> {
        let mut xs = vec![0, w];
        let mut ys = vec![0, h];
        for &(x, y, pw, ph) in panes {
            xs.push(x);
            xs.push(x + pw);
            ys.push(y);
            ys.push(y + ph);
        }
        xs.sort_unstable();
        xs.dedup();
        ys.sort_unstable();
        ys.dedup();
        let mut out = Vec::new();
        for j in 0..ys.len() - 1 {
            for i in 0..xs.len() - 1 {
                let (x0, x1, y0, y1) = (xs[i], xs[i + 1], ys[j], ys[j + 1]);
                if x1 <= x0 || y1 <= y0 {
                    continue;
                }
                let (cx, cy) = ((x0 + x1) / 2, (y0 + y1) / 2);
                let covered = panes
                    .iter()
                    .any(|&(px, py, pw, ph)| cx >= px && cx < px + pw && cy >= py && cy < py + ph);
                if !covered {
                    out.push((x0, y0, x1 - x0, y1 - y0));
                }
            }
        }
        out
    }

    /// UI/UX 2a: paint everything that is not terminal content opaque, so
    /// only pane interiors show the opacity setting / DWM backdrop.
    pub fn draw_opaque_backdrop(
        &mut self,
        out: &mut Vec<Vertex>,
        whole: Rect,
        w: i32,
        h: i32,
        panes: &[Rect],
    ) {
        if self.content_alpha == 255 {
            return;
        }
        for r in Self::opaque_complement(w, h, panes) {
            push_rect(out, whole, r.0, r.1, r.2, r.3, c4(self.bg, 255));
        }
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
            let extra = self.cells_of_frame(&frame.peek);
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
        // blue, current search hit amber
        let overlays = [
            (
                sel_cells.as_slice(),
                if self.grid_follows_hc {
                    None
                } else {
                    Some(SELECTION_RGBA)
                },
            ),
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
        // beside the first letter and not over it
        let room = if view.bordered {
            view.frame_room - self.pane_border as i32
        } else {
            view.frame_room
        };
        let light = light_rect((px, py, pw, ph), room);
        for &(abs, exit) in view.marks {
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

        // pane border when split: green marks the focused pane (EasyTer)
        if view.bordered {
            let c = if view.focused {
                c4(self.focus_color((0x2e, 0xa0, 0x43)), 255)
            } else {
                c4(self.edge_color((0x30, 0x36, 0x3d)), 255)
            };
            // `pane_border` is the line thickness (1 = the historical hairline).
            let t = self.pane_border as i32;
            let e = view.frame_room;
            let (fx, fy, fw, fh) = (px - e, py - e, pw + 2 * e, ph + 2 * e);
            let around = (fx, fy, fw, fh);
            push_rect(out, around, fx, fy, fw, t, c);
            push_rect(out, around, fx, fy + fh - t, fw, t, c);
            push_rect(out, around, fx, fy, t, fh, c);
            push_rect(out, around, fx + fw - t, fy, t, fh, c);

            // Dim inactive panes a little so focus is obvious in dense splits.
            // The overlay is subtle and keeps text readable. `inactive_dim`
            // is the normal alpha (default 34); High Contrast keeps its
            // stronger 72 at the default and scales proportionally with it.
            if !view.focused {
                let alpha = if self.high_contrast {
                    (self.inactive_dim * 72 / 34).min(255)
                } else {
                    self.inactive_dim
                } as u8;
                push_rect(out, clip, px, py, pw, ph, c4(self.bg, alpha));
            }
        }

        self.draw_bidi_badge(out, clip, view.bidi_mode);

        if let Some(tip) = view.link_tip {
            self.draw_link_status(out, clip, tip);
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
        let segs = [Seg::plain(label.to_string(), (0xc9, 0xdc, 0xf2))];
        let text_w = self.measure(&segs, true).ceil() as i32;
        let pad = 6;
        let bw = text_w + pad * 2;
        let bh = (self.cell_h.round() as i32).max(1);
        let bx = px + pw - bw - 8;
        let by = py + 4;
        if bx <= px {
            return;
        }
        push_rect(out, rect, bx, by, bw, bh, c4((0x1f, 0x3a, 0x5c), 230));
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
        let band = self.surface(chrome_bar_bg(self.bg));
        push_rect(out, rect, x, y, w, h, c4(band, 255));
        let edge = self.edge_color(self.fg);
        push_rect(out, rect, x, y + h - 1, w, 1, c4(edge, 70));
        push_rect(out, rect, x, y, 3, h, c4(exit_light(sticky.exit), 255));
        let ink = self.card_ink();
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
        push_rect(
            out,
            rect,
            px,
            y,
            pw,
            th,
            c4(self.surface((0x0d, 0x11, 0x14)), 255),
        );
        let link_c = self.accent_color(LINK_UNDER);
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
        let w = ((self.ui_cell_w() * 64.0) as i32).min(fw as i32 - 60);
        let row_h = self.cockpit_row_h();
        let header = row_h + 6;
        let h = header + row_h * n.max(1) as i32 + 14;
        let x = (fw as i32 - w) / 2;
        let y = (self.tab_bar_h() as i32 + (fh as i32 - h) / 4).max(self.tab_bar_h() as i32 + 8);
        (x, y, w, h)
    }

    pub fn cockpit_row_h(&self) -> i32 {
        (self.ui_cell_h() + 12.0) as i32
    }

    /// Which cockpit row a pixel position lands on.
    pub fn cockpit_row_at(
        &self,
        fw: usize,
        fh: usize,
        n: usize,
        px: f64,
        py: f64,
    ) -> Option<usize> {
        let (x, y, w, _h) = self.cockpit_rect(fw, fh, n);
        let row_h = self.cockpit_row_h();
        let rows_top = y + row_h + 6;
        if px < x as f64 || px >= (x + w) as f64 || py < rows_top as f64 {
            return None;
        }
        let row = ((py - rows_top as f64) / row_h as f64) as usize;
        (row < n).then_some(row)
    }

    /// The agent cockpit: every tab's state on one card. Amber = waiting for
    /// you (bell), green = working, dim = idle. Enter/click jumps.
    pub fn draw_cockpit(
        &mut self,
        out: &mut Vec<Vertex>,
        fw: usize,
        fh: usize,
        entries: &[CockpitEntry],
        sel: usize,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let (x, y, w, h) = self.cockpit_rect(fw, fh, entries.len());
        // dim the world behind the card
        push_rect(out, whole, 0, 0, fw as i32, fh as i32, c4((0, 0, 0), 110));
        let (fill, cap) = (
            c4(self.surface((0x1c, 0x21, 0x28)), 255),
            self.focus_color((0x2e, 0xa0, 0x43)),
        );
        self.card(out, whole, (x, y, w, h), fill, Some((2, cap)));
        let row_h = self.cockpit_row_h();
        // header (bold — and a live proof the style pipeline works)
        let head = [Seg {
            text: crate::lang::tr("مقصورة الوكلاء", "Agent cockpit").into(),
            fg: self.card_ink(),
            style: ST_BOLD,
        }];
        self.draw_run(&head, true, out, whole, (x + 14) as f32, y + 8, 1.0);
        let rows_top = y + row_h + 6;
        for (i, e) in entries.iter().enumerate() {
            let ry = rows_top + i as i32 * row_h;
            if i == sel {
                let fill = c4(self.palette_sel_fill((0x24, 0x2b, 0x36)), 255);
                self.rounded(
                    out,
                    whole,
                    (x + 4, ry, w - 8, row_h),
                    self.card_r() / 2,
                    true,
                    fill,
                );
            }
            // state dot: attention (amber) beats busy (green) beats idle (dim)
            let dot = if self.high_contrast {
                if e.attention {
                    self.chrome.accent
                } else if e.busy {
                    self.chrome.focus
                } else {
                    self.chrome.muted
                }
            } else if e.attention {
                (0xf2, 0xcc, 0x60)
            } else if e.busy {
                (0x56, 0xd3, 0x64)
            } else {
                (0x6e, 0x76, 0x81)
            };
            let d = 8;
            push_rect(
                out,
                whole,
                x + 14,
                ry + row_h / 2 - d / 2,
                d,
                d,
                c4(dot, 255),
            );
            let fg = if self.high_contrast {
                if i == sel {
                    self.chrome.palette_sel_text
                } else if e.active {
                    self.chrome.title_text
                } else {
                    self.chrome.muted
                }
            } else if e.active {
                self.card_ink()
            } else {
                (0xb0, 0xb8, 0xc4)
            };
            let mark = if e.active { "● " } else { "" };
            let title: String = e.title.chars().take(22).collect();
            let (pct, pct_fg) = match e.progress {
                Some(p) => (format!("{}  ", progress_label(p)), progress_color(p, false)),
                None => (String::new(), fg),
            };
            let muted = self.muted_color((0x9a, 0xa4, 0xb2));
            let mut segs = vec![
                Seg::plain(format!("{mark}{title}"), fg),
                Seg::plain("   —   ", muted),
                Seg {
                    text: pct,
                    fg: pct_fg,
                    style: ST_BOLD,
                },
            ];
            // A program's own message can be long; it ends inside the card.
            let room = (w - 32 - 14) as f32 - self.measure(&segs, true);
            let status: String = e.status.chars().take(200).collect();
            let status = self.fit_title(&status, muted, room);
            segs.push(Seg::plain(status, muted));
            self.draw_run(&segs, true, out, whole, (x + 32) as f32, ry + 6, 1.0);
        }
    }

    /// The window's scale, 1.0 at 100%.
    pub fn scale(&self) -> f32 {
        self.dpi_scale
    }

    /// The side panel's geometry in a window `w` by `h`, `width` pixels wide.
    pub fn side_geo(
        &self,
        width: i32,
        h: i32,
        section: crate::side::Section,
        elevated: bool,
    ) -> crate::side::Geo {
        let bar = self.tab_bar_h().round() as i32;
        crate::side::Geo::new(
            (bar, width, (h - bar).max(0)),
            self.ui_cell_h().round() as i32,
            section,
            crate::side::Section::all(elevated),
        )
    }

    /// Is a row of the panel's list too long to be read whole? A guess by
    /// columns, good enough to decide whether its path is worth a tooltip.
    pub fn side_row_cut(&self, geo: &crate::side::Geo, row: &crate::side::Row) -> bool {
        let columns = 5 + row.depth.min(12) as usize * 2 + row.name.chars().count();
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
        let ground = self.window_fill(chrome_bar_bg(self.bg));
        let ink = self.chrome_fg();
        let muted = crate::a11y::ensure_contrast(self.muted_color((0x86, 0x90, 0x9c)), ground, 4.5);
        let mix = |a: u8, b: u8, part: u16| {
            ((u16::from(a) * (100 - part) + u16::from(b) * part) / 100) as u8
        };
        let raised = |part: u16| {
            (
                mix(ground.0, ink.0, part),
                mix(ground.1, ink.1, part),
                mix(ground.2, ink.2, part),
            )
        };
        let picked_fill = c4(self.palette_sel_fill(raised(14)), 255);
        let hover_fill = c4(self.palette_sel_fill(raised(7)), 255);
        let on_fill = self.palette_sel_text(ink);
        let line = self.cell_h.ceil() as i32;
        let icon_w = (self.cell_h * 1.2).round() as i32;
        let r = self.card_r() / 2;
        let pad = (10.0 * self.dpi_scale).round() as i32;
        let lead = crate::lang::lead_x;
        let trail = crate::lang::trail_x;

        let (px, py, pw, ph) = geo.panel;
        push_rect(out, geo.panel, px, py, pw, ph, c4(ground, 255));
        let hair_a = if self.high_contrast { 255 } else { 28 };
        push_rect(out, geo.panel, px + pw - 1, py, 1, ph, c4(ink, hair_a));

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
            let seg = [Seg::plain(s.icon().to_string(), fg)];
            let gw = self.measure(&seg, false);
            self.draw_run(
                &seg,
                false,
                out,
                pill,
                x as f32 + (w as f32 - gw) / 2.0,
                pill.1 + (pill.3 - line) / 2,
                1.0,
            );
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
                let line = c4(self.focus_color((0x58, 0xa6, 0xff)), 255);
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
                true => (on_fill, self.palette_sel_text(muted)),
                false => (ink, muted),
            };
            if section == Section::Tabs {
                let tab = &tabs[i];
                let dot = if tab.attention {
                    self.ink_on_bar((0xf2, 0xcc, 0x60), 3.0)
                } else if tab.busy {
                    self.ink_on_bar((0x56, 0xd3, 0x64), 3.0)
                } else {
                    soft
                };
                let d = (7.0 * self.dpi_scale).round() as i32;
                let top = y + (h - line * 2) / 2;
                let spot = (lead(x, w, pad, d), top + (line - d) / 2, d, d);
                self.rounded(out, clip, spot, d / 2, true, c4(dot, 255));
                let inset = pad + d + pad * 4 / 5;
                let end = if hovered { geo.close(i, 0).2 + 6 } else { pad };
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
                        let fill = c4(self.palette_sel_fill(raised(24)), 255);
                        self.rounded(out, clip, (cx, cy, cw, ch), r, true, fill);
                    }
                    let seg = [Seg::plain("✕", fg)];
                    let gw = self.measure(&seg, false);
                    let gx = cx as f32 + (cw as f32 - gw) / 2.0;
                    self.draw_run(&seg, false, out, clip, gx, cy + (ch - line) / 2, 1.0);
                }
                continue;
            }
            let row = &side.rows[i];
            let ty = y + (h - line) / 2;
            let mut inset = pad + row.depth.min(12) * icon_w * 2 / 3;
            let mut end = pad;
            let icon = match row.kind {
                Kind::Folder { open: true } => Some('\u{eaf7}'),
                Kind::Folder { open: false } => Some('\u{ea83}'),
                Kind::File => Some('\u{ea7b}'),
                Kind::Change(_) | Kind::Note => None,
            };
            if let Some(icon) = icon {
                let seg = [Seg::plain(icon.to_string(), soft)];
                let ix = lead(x, w, inset, icon_w * 5 / 6) as f32;
                self.draw_run(&seg, true, out, clip, ix, ty, 1.0);
                inset += icon_w;
            }
            if let Kind::Change(letter) = row.kind {
                let color = match letter {
                    'A' | 'U' => (0x56, 0xd3, 0x64),
                    'D' | '!' => (0xf8, 0x51, 0x49),
                    _ => (0xf2, 0xcc, 0x60),
                };
                let color = if self.high_contrast {
                    fg
                } else {
                    self.ink_on_bar(color, 4.5)
                };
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
                    let color = if row.kind == Kind::Note { muted } else { fg };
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
            self.rounded(out, clip, thumb, bar / 2, true, c4(raised(35), 255));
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

    /// UI/UX 3c/3d: the choice dropdown — a bounded opaque list with its own
    /// search field and scroll arrows that appear only on overflow.
    pub fn settings_menu_layout(
        &self,
        fw: usize,
        fh: usize,
        n_items: usize,
        scroll: usize,
    ) -> SettingsMenuLayout {
        let pad = 10;
        let row_h = (self.ui_cell_h() + 8.0) as i32;
        let search_h = (self.ui_cell_h() + 10.0) as i32;
        let w = span_in(
            (self.ui_cell_w() * 40.0) as i32,
            (360.0 * self.system_text_scale) as i32,
            fw as i32 - 80,
        );
        let first = scroll.min(n_items.saturating_sub(1));
        let visible = (n_items - first).min(MENU_ROWS);
        let h = pad * 2 + search_h + 6 + row_h * visible.max(1) as i32;
        let x = (fw as i32 - w) / 2;
        let y = ((fh as i32 - h) / 2).max(self.tab_bar_h() as i32 + 8);
        let arrow = if n_items > MENU_ROWS {
            (self.ui_cell_h() + 4.0) as i32
        } else {
            0
        };
        let search = (
            x + pad,
            y + pad,
            w - pad * 2 - if arrow > 0 { arrow * 2 + 8 } else { 0 },
            search_h,
        );
        let up = if arrow > 0 {
            (x + w - pad - arrow * 2 - 4, y + pad, arrow, arrow)
        } else {
            (0, 0, 0, 0)
        };
        let down = if arrow > 0 {
            (x + w - pad - arrow, y + pad, arrow, arrow)
        } else {
            (0, 0, 0, 0)
        };
        let rows_top = y + pad + search_h + 6;
        let rows = (0..visible)
            .map(|i| (x + pad, rows_top + row_h * i as i32, w - pad * 2, row_h))
            .collect();
        SettingsMenuLayout {
            card: (x, y, w, h),
            search,
            rows,
            up,
            down,
            first,
        }
    }

    /// Every control group ends at the edge opposite its label, like the theme
    /// tiles above and the footer button below, so the panel reads as two clean
    /// columns whatever the label's length or language. Starting each group at
    /// its label (UI/UX 3a), or at a shared label column, both left a ragged
    /// edge: a long name or a wide group could not fit the column.
    fn settings_group_x(&self, card: (i32, i32, i32), gw: i32) -> i32 {
        let (x, w, pad) = card;
        crate::lang::trail_x(x, w, pad, gw).max(x + pad)
    }

    /// A two-button stepper row: [− value +] beside its label.
    fn settings_pair(
        &mut self,
        ry: i32,
        slot_w: i32,
        card: (i32, i32, i32),
        ctl: i32,
        cy: impl Fn(i32) -> i32,
    ) -> (Rect, Rect) {
        if ry < 0 {
            return ((0, 0, 0, 0), (0, 0, 0, 0));
        }
        let gx = self.settings_group_x(card, ctl * 2 + slot_w);
        (
            (gx, cy(ry), ctl, ctl),
            (gx + ctl + slot_w, cy(ry), ctl, ctl),
        )
    }

    /// A toggle-pill row beside its label.
    fn settings_pill(
        &mut self,
        ry: i32,
        card: (i32, i32, i32),
        pill_w: i32,
        pill_h: i32,
        pcy: impl Fn(i32) -> i32,
    ) -> Rect {
        if ry < 0 {
            return (0, 0, 0, 0);
        }
        let gx = self.settings_group_x(card, pill_w);
        (gx, pcy(ry), pill_w, pill_h)
    }

    /// An N-segment row beside its label (3 for bell/cursor/appearance/
    /// startup, 2 for the new-tab position). Same segment grammar throughout.
    fn settings_segs<const N: usize>(
        &mut self,
        ry: i32,
        sw: i32,
        card: (i32, i32, i32),
        ctl: i32,
        cy: impl Fn(i32) -> i32,
    ) -> [Rect; N] {
        if ry < 0 {
            return [(0, 0, 0, 0); N];
        }
        let gw = sw * N as i32 + 6 * (N as i32 - 1);
        let gx = self.settings_group_x(card, gw);
        std::array::from_fn(|i| (gx + i as i32 * (sw + 6), cy(ry), sw, ctl))
    }

    /// Geometry of every interactive element in the settings panel, computed
    /// once and shared by the renderer (draw) and the app (click hit-test) so
    /// they never disagree.
    ///
    /// The panel opens on [`BASIC_SETTINGS`]; the footer button shows the rest
    /// and a search looks through every row either way.
    pub fn settings_layout(&mut self, fw: usize, fh: usize, query: &str) -> SettingsLayout {
        // UI/UX 3a/3b/3i: one row per setting, its control group placed right
        // beside its label (no dotted leader), rows grouped under headings,
        // and a search query hides every row whose label does not match.
        let pad = 24;
        let search_h = (self.ui_cell_h() + 10.0) as i32;
        let head_h = (self.ui_cell_h() + 18.0 * self.dpi_scale) as i32 + search_h + 6;
        let foot_h = (self.ui_cell_h() + 18.0 * self.dpi_scale) as i32;
        let bar = self.tab_bar_h() as i32;
        let roomy = (self.ui_cell_h() + 12.0 * self.dpi_scale) as i32;
        let tight = (self.ui_cell_h() + 6.0 * self.dpi_scale) as i32;
        let q = query.trim().to_lowercase();
        // in any language: someone who types "font" into an Arabic panel
        // still finds الخطّ
        let matches = |r: i32| {
            if q.is_empty() {
                self.settings_all || BASIC_SETTINGS.contains(&r)
            } else {
                crate::lang::any_contains(|lang| settings_row_label_in(r, lang), &q)
            }
        };
        // display order, grouped (UI/UX 3b). -1 is the theme tile row.
        const ORDER: [i32; 44] = [
            -1, 0, 1, 2, 3, 4, 41, 7, 6, 22, 23, 24, 25, 26, 30, 31, 37, 38, 39, // Appearance
            8, 9, 5, 13, 14, 42, 16, 17, 18, 19, 28, 29, 32, 33, 36, // Behavior
            10, 11, // Notifications
            12, 15, 20, 21, 27, 34, 35, 40, // System
        ];
        // index = row id: 0-7 Appearance (5 = scrollback is Behavior),
        // 8,9,13,14 Behavior, 10,11 Notifications, 12,15 System,
        // 16-19 Behavior, 20,21 System, 22-26 Appearance, 27 System,
        // 28,29 Behavior, 30,31 Appearance, 32,33 Behavior, 34,35 System,
        // 36 Behavior, 37,38,39 Appearance, 40 System,
        // 41 Appearance, 42 Behavior
        const GROUP_OF: [usize; 43] = [
            0, 0, 0, 0, 0, 1, 0, 0, 1, 1, 2, 2, 3, 1, 1, 3, 1, 1, 1, 1, 3, 3, 0, 0, 0, 0, 0, 3, 1,
            1, 0, 0, 1, 1, 3, 3, 1, 0, 0, 0, 3, 0, 1,
        ];
        let visible: Vec<i32> = ORDER.iter().copied().filter(|&r| matches(r)).collect();
        let show_headings = q.is_empty();
        let group_of = |r: i32| if r < 0 { 0 } else { GROUP_OF[r as usize] };
        let n_heads = if show_headings {
            (0..4)
                .filter(|g| visible.iter().any(|&r| group_of(r) == *g))
                .count()
        } else {
            0
        };
        let n_tiles = gallery().len().max(1) as i32;
        let tile_rows = (n_tiles + TILES_PER_ROW - 1) / TILES_PER_ROW;
        let extra_tile_rows = if visible.contains(&-1) {
            tile_rows - 1
        } else {
            0
        };
        let slots = (visible.len() + n_heads).max(1) as i32 + extra_tile_rows;
        let theme_h = (self.ui_cell_h() * 1.3) as i32 + 14;
        let room = fh as i32 - bar - 24 - head_h - 6 - theme_h - foot_h;
        let rowh = (room / slots).clamp(tight, roomy);
        let ctl = rowh - 4;
        // Every segment is as wide as its widest label in this language.
        let bell_w = self.segment_width(&bell_labels());
        let appear_w = self.segment_width(&appearance_labels());
        let newtab_w = self.segment_width(&newtab_labels());
        let startup_w = self.segment_width(&startup_labels());
        let on_close_w = self.segment_width(&on_close_labels());
        let unfocused_w = self.segment_width(&unfocused_labels());
        let title_mode_w = self.segment_width(&title_mode_labels());
        let digit_shaping_w = self.segment_width(&digit_shaping_labels());
        let pill_w = (self.ui_cell_w() * 4.2) as i32;
        let pill_h = ctl - 8;
        let name_w = (self.ui_cell_w() * 17.0) as i32;
        // A stepper's slot holds the widest value its row can show, measured:
        // four cells cut the bold "100%" to "10…" in a wider UI font.
        let size_slot = ((self.ui_cell_w() * 4.0) as i32).max(self.segment_width(&STEPPER_WIDEST));
        let scroll_slot =
            ((self.ui_cell_w() * 5.0) as i32).max(self.segment_width(&[COUNT_WIDEST]));
        let pad_slot = size_slot;
        let op_slot = ((self.ui_cell_w() * 5.0) as i32).max(size_slot);
        let shell_w = (self.ui_cell_w() * 12.0) as i32;
        // The panel widens until the longest label and its control fit on
        // one line: German and Greek need far more than Arabic or English.
        // Every row counts, searched for or not, so typing never resizes it.
        let segs = |sw: i32, n: i32| sw * n + 6 * (n - 1);
        let group_w = |r: i32| match r {
            0 | 2 | 24 | 27 => name_w + ctl * 2,
            1 | 16 | 22 | 23 | 26 | 31 | 34 | 35 | 37 | 38 => size_slot + ctl * 2,
            3 => segs(ctl, 3),
            5 | 18 => scroll_slot + ctl * 2,
            6 => pad_slot + ctl * 2,
            7 => op_slot + ctl * 2,
            10 => segs(bell_w, 3),
            12 => shell_w + ctl * 2,
            15 => segs(appear_w, 3),
            19 => segs(newtab_w, 2),
            20 => segs(startup_w, 3),
            25 => segs(unfocused_w, 2),
            36 => segs(title_mode_w, 3),
            39 => segs(digit_shaping_w, 3),
            42 => segs(on_close_w, 3),
            _ => pill_w,
        };
        let mut need = 0;
        for r in 0..43 {
            let label = self.segment_width(&[settings_row_label_in(r, crate::lang::get())]);
            need = need.max(label + group_w(r));
        }
        let sb_w = self.segment_width(&[&shortcuts_label()]) + 8;
        let lb_w = self.segment_width(&[&language_label()]) + 8;
        let title_w = self.segment_width(&[crate::lang::tr("الإعدادات", "Settings")]);
        let more_w = self.segment_width(&[settings_more_label(true), settings_more_label(false)]);
        let hint_w = self.segment_width(&[settings_hint()]);
        need = need
            .max(title_w + sb_w + 8 + lb_w)
            .max(hint_w + more_w + 24)
            + pad * 2;
        let w = span_in(
            ((self.ui_cell_w() * 52.0) as i32).max(need),
            (430.0 * self.system_text_scale) as i32,
            fw as i32 - 60,
        );
        // the gallery keeps the old far-edge grammar with a FIXED label
        // reserve: its tiles must not resize with the terminal's Arabic face
        let label_reserve = ((self.ui_cell_w() * 6.0) as i32)
            .max(self.segment_width(&[crate::lang::tr("المظهر", "Theme")]));
        let per_row = n_tiles.min(TILES_PER_ROW);
        let tile_w = ((w - pad * 2 - label_reserve - 6 * (per_row - 1)) / per_row).max(30);
        let tile_h = ((self.ui_cell_h() * 1.3) as i32).min(rowh - 4);
        // The ledger scrolls instead of shrinking: the card is capped to the
        // window and the whole row region (theme tile and headings included)
        // moves within a fixed viewport between the search field and the
        // footer. `fit` stays 1, so text is never scaled down.
        let h_full = head_h + 6 + rowh * slots + foot_h;
        let max_h = fh as i32 - bar - 20;
        let overflow = h_full > max_h;
        let h = h_full.min(max_h);
        let x = (fw as i32 - w) / 2;
        let y = if overflow {
            bar + 12
        } else {
            (bar + (fh as i32 - h) / 3)
                .min(fh as i32 - h - 12)
                .max(bar + 12)
        };
        let viewport_top = y + head_h + 6;
        let viewport_bottom = y + h - foot_h;
        let viewport_h = (viewport_bottom - viewport_top).max(0);
        let content_h = rowh * slots;
        let scroll_max = (content_h - viewport_h).max(0);
        self.settings_scroll_max = scroll_max;
        self.settings_scroll = self.settings_scroll.clamp(0, scroll_max);
        self.settings_rowh = rowh;
        self.settings_page = viewport_h;
        let scroll = self.settings_scroll;

        // header: the two buttons at the reading edge, then the search field
        let hb_h = (self.ui_cell_h() + 8.0) as i32;
        // the header buttons sit at the edge OPPOSITE the title, so the two
        // never collide in either direction
        let hx = if crate::lang::rtl() {
            x + pad
        } else {
            x + w - pad - (sb_w + 8 + lb_w)
        };
        let shortcuts_btn = (hx, y + 10, sb_w, hb_h);
        let lang_btn = (hx + sb_w + 8, y + 10, lb_w, hb_h);
        let search = (x + pad, y + head_h - search_h - 4, w - pad * 2, search_h);
        // the "more settings" button: the footer's far edge, gone while a
        // search is already showing every row
        let more_btn = if q.is_empty() {
            let seg = [Seg::plain(
                settings_more_label(self.settings_all),
                (0, 0, 0),
            )];
            let bw = self.ui_width(&seg) + 24;
            let bh = (foot_h - 14).min(hb_h);
            (crate::lang::trail_x(x, w, pad, bw), y + h - bh - 7, bw, bh)
        } else {
            (0, 0, 0, 0)
        };

        let mut headings: Vec<(i32, &'static str)> = Vec::new();
        let mut slot = 0i32;
        let mut last_group = usize::MAX;
        let mut row_y = [-1i32; 43];
        let mut theme_y = -1i32;
        for &r in &visible {
            let g = group_of(r);
            if show_headings && g != last_group {
                let hy = y + head_h + 6 + rowh * slot - scroll;
                // a heading scrolls with its rows and hides once it leaves the
                // viewport, so it never overdraws the search field or footer
                if hy >= viewport_top && hy + rowh <= viewport_bottom {
                    headings.push((hy, settings_group_label(g)));
                }
                slot += 1;
                last_group = g;
            }
            let ry = y + head_h + 6 + rowh * slot - scroll;
            // whole-row visibility: a row outside the viewport keeps the -1
            // sentinel and zero rects, exactly like a search-hidden row
            // (the theme tiles are one row, several rows high)
            let high = if r < 0 { rowh * tile_rows } else { rowh };
            let shown = ry >= viewport_top && ry + high <= viewport_bottom;
            if r < 0 {
                theme_y = if shown { ry + (rowh - tile_h) / 2 } else { -1 };
                slot += tile_rows - 1;
            } else {
                row_y[r as usize] = if shown { ry } else { -1 };
            }
            slot += 1;
        }
        let cy = |ry: i32| ry + (rowh - ctl) / 2;
        let pcy = |ry: i32| ry + (rowh - pill_h) / 2;
        // hidden rows keep zero rects so no hit test can reach them
        let theme_tiles: Vec<Rect> = if theme_y < 0 {
            Vec::new()
        } else {
            let gw = per_row * (tile_w + 6) - 6;
            let gx = if crate::lang::rtl() {
                x + pad
            } else {
                x + w - pad - gw
            };
            (0..n_tiles)
                .map(|i| {
                    let (row, col) = (i / per_row, i % per_row);
                    (
                        gx + col * (tile_w + 6),
                        theme_y + row * rowh,
                        tile_w,
                        tile_h,
                    )
                })
                .collect()
        };
        let card = (x, w, pad);
        // UI/UX 3c: one dropdown button per choice row, not ‹ › cyclers.
        // The dropdown pill is `ctl` tall (not the shorter toggle `pill_h`),
        // so it centers with `cy`: centering it with `pcy` left it 4px low
        // and closed the gap to the next row, which fit-scaling then rounded
        // into an overlap once the ledger grew to 24 rows.
        let font_prev = self.settings_pill(row_y[0], card, name_w + ctl * 2, ctl, cy);
        let font_next = (0, 0, 0, 0);
        let (size_minus, size_plus) = self.settings_pair(row_y[1], size_slot, card, ctl, cy);
        let arabic_prev = self.settings_pill(row_y[2], card, name_w + ctl * 2, ctl, cy);
        let arabic_next = (0, 0, 0, 0);
        let cursor_btns = self.settings_segs(row_y[3], ctl, card, ctl, cy);
        let blink_toggle = self.settings_pill(row_y[4], card, pill_w, pill_h, pcy);
        let trail_toggle = self.settings_pill(row_y[41], card, pill_w, pill_h, pcy);
        let (scroll_minus, scroll_plus) = self.settings_pair(row_y[5], scroll_slot, card, ctl, cy);
        let (pad_minus, pad_plus) = self.settings_pair(row_y[6], pad_slot, card, ctl, cy);
        let (opacity_minus, opacity_plus) = self.settings_pair(row_y[7], op_slot, card, ctl, cy);
        let copy_toggle = self.settings_pill(row_y[8], card, pill_w, pill_h, pcy);
        let liga_toggle = self.settings_pill(row_y[9], card, pill_w, pill_h, pcy);
        let bell_btns = self.settings_segs(row_y[10], bell_w, card, ctl, cy);
        let notif_toggle = self.settings_pill(row_y[11], card, pill_w, pill_h, pcy);
        let shell_prev = self.settings_pill(row_y[12], card, shell_w + ctl * 2, ctl, cy);
        let shell_next = (0, 0, 0, 0);
        let bar_toggle = self.settings_pill(row_y[13], card, pill_w, pill_h, pcy);
        let close_toggle = self.settings_pill(row_y[14], card, pill_w, pill_h, pcy);
        let on_close_btns = self.settings_segs(row_y[42], on_close_w, card, ctl, cy);
        let appearance_btns = self.settings_segs(row_y[15], appear_w, card, ctl, cy);
        // Tier-1 rows: steppers reuse the size/scroll slots, the new-tab and
        // startup rows reuse the segment grammar (2 and 3 wide).
        let (wheel_speed_minus, wheel_speed_plus) =
            self.settings_pair(row_y[16], size_slot, card, ctl, cy);
        let trim_toggle = self.settings_pill(row_y[17], card, pill_w, pill_h, pcy);
        let (paste_minus, paste_plus) = self.settings_pair(row_y[18], scroll_slot, card, ctl, cy);
        let newtab_btns = self.settings_segs(row_y[19], newtab_w, card, ctl, cy);
        let startup_btns = self.settings_segs(row_y[20], startup_w, card, ctl, cy);
        let topmost_toggle = self.settings_pill(row_y[21], card, pill_w, pill_h, pcy);
        let (dim_minus, dim_plus) = self.settings_pair(row_y[22], size_slot, card, ctl, cy);
        let (thick_minus, thick_plus) = self.settings_pair(row_y[23], size_slot, card, ctl, cy);
        // Batch-3 rows: the colour and startup-directory rows reuse the
        // dropdown pill grammar (font/shell); the unfocused-cursor row is a
        // two-segment choice; the border row is a stepper.
        let cursor_color_btn = self.settings_pill(row_y[24], card, name_w + ctl * 2, ctl, cy);
        let unfocused_btns = self.settings_segs(row_y[25], unfocused_w, card, ctl, cy);
        let (border_minus, border_plus) = self.settings_pair(row_y[26], size_slot, card, ctl, cy);
        let startup_dir_btn = self.settings_pill(row_y[27], card, name_w + ctl * 2, ctl, cy);
        let mid_paste_toggle = self.settings_pill(row_y[28], card, pill_w, pill_h, pcy);
        let hide_mouse_toggle = self.settings_pill(row_y[29], card, pill_w, pill_h, pcy);
        let fast_toggle = self.settings_pill(row_y[40], card, pill_w, pill_h, pcy);
        let bold_bright_toggle = self.settings_pill(row_y[30], card, pill_w, pill_h, pcy);
        let (contrast_minus, contrast_plus) =
            self.settings_pair(row_y[31], size_slot, card, ctl, cy);
        let alt_scroll_toggle = self.settings_pill(row_y[32], card, pill_w, pill_h, pcy);
        let focus_mouse_toggle = self.settings_pill(row_y[33], card, pill_w, pill_h, pcy);
        let (startup_cols_minus, startup_cols_plus) =
            self.settings_pair(row_y[34], size_slot, card, ctl, cy);
        let (startup_rows_minus, startup_rows_plus) =
            self.settings_pair(row_y[35], size_slot, card, ctl, cy);
        let title_mode_btns = self.settings_segs(row_y[36], title_mode_w, card, ctl, cy);
        let (line_height_minus, line_height_plus) =
            self.settings_pair(row_y[37], size_slot, card, ctl, cy);
        let (bold_weight_minus, bold_weight_plus) =
            self.settings_pair(row_y[38], size_slot, card, ctl, cy);
        let digit_shaping_btns = self.settings_segs(row_y[39], digit_shaping_w, card, ctl, cy);

        let mut lay = SettingsLayout {
            card: (x, y, w, h),
            head_h,
            rowh,
            search,
            headings,
            shortcuts_btn,
            lang_btn,
            more_btn,
            theme_tiles,
            font_label_y: row_y[0],
            font_prev,
            font_next,
            size_label_y: row_y[1],
            size_minus,
            size_plus,
            arabic_label_y: row_y[2],
            arabic_prev,
            arabic_next,
            cursor_label_y: row_y[3],
            cursor_btns,
            blink_label_y: row_y[4],
            blink_toggle,
            trail_label_y: row_y[41],
            trail_toggle,
            scroll_label_y: row_y[5],
            scroll_minus,
            scroll_plus,
            copy_label_y: row_y[8],
            copy_toggle,
            liga_label_y: row_y[9],
            liga_toggle,
            bell_label_y: row_y[10],
            bell_btns,
            notif_label_y: row_y[11],
            notif_toggle,
            pad_label_y: row_y[6],
            pad_minus,
            pad_plus,
            opacity_label_y: row_y[7],
            opacity_minus,
            opacity_plus,
            shell_label_y: row_y[12],
            shell_prev,
            shell_next,
            bar_label_y: row_y[13],
            bar_toggle,
            close_label_y: row_y[14],
            close_toggle,
            on_close_label_y: row_y[42],
            on_close_btns,
            appearance_label_y: row_y[15],
            appearance_btns,
            wheel_speed_label_y: row_y[16],
            wheel_speed_minus,
            wheel_speed_plus,
            trim_label_y: row_y[17],
            trim_toggle,
            paste_label_y: row_y[18],
            paste_minus,
            paste_plus,
            newtab_label_y: row_y[19],
            newtab_btns,
            startup_label_y: row_y[20],
            startup_btns,
            topmost_label_y: row_y[21],
            topmost_toggle,
            dim_label_y: row_y[22],
            dim_minus,
            dim_plus,
            thick_label_y: row_y[23],
            thick_minus,
            thick_plus,
            cursor_color_label_y: row_y[24],
            cursor_color_btn,
            unfocused_label_y: row_y[25],
            unfocused_btns,
            border_label_y: row_y[26],
            border_minus,
            border_plus,
            startup_dir_label_y: row_y[27],
            startup_dir_btn,
            mid_paste_label_y: row_y[28],
            mid_paste_toggle,
            hide_mouse_label_y: row_y[29],
            hide_mouse_toggle,
            fast_label_y: row_y[40],
            fast_toggle,
            bold_bright_label_y: row_y[30],
            bold_bright_toggle,
            contrast_label_y: row_y[31],
            contrast_minus,
            contrast_plus,
            alt_scroll_label_y: row_y[32],
            alt_scroll_toggle,
            focus_mouse_label_y: row_y[33],
            focus_mouse_toggle,
            startup_cols_label_y: row_y[34],
            startup_cols_minus,
            startup_cols_plus,
            startup_rows_label_y: row_y[35],
            startup_rows_minus,
            startup_rows_plus,
            title_mode_label_y: row_y[36],
            title_mode_btns,
            line_height_label_y: row_y[37],
            line_height_minus,
            line_height_plus,
            bold_weight_label_y: row_y[38],
            bold_weight_minus,
            bold_weight_plus,
            digit_shaping_label_y: row_y[39],
            digit_shaping_btns,
            fit: 1.0,
        };
        lay.fit_into(bar, fh as i32);
        lay
    }

    /// UI/UX 3j: every focusable control in reading order, for Tab cycling
    /// and the focus ring. Hidden rows contribute nothing.
    pub fn settings_focusables(&mut self, fw: usize, fh: usize, query: &str) -> Vec<Rect> {
        let lay = self.settings_layout(fw, fh, query);
        let mut out = vec![lay.search];
        out.extend(lay.theme_tiles.iter().copied());
        for rects in [
            vec![lay.font_prev, lay.font_next],
            vec![lay.size_minus, lay.size_plus],
            vec![lay.arabic_prev, lay.arabic_next],
            lay.cursor_btns.to_vec(),
            vec![lay.blink_toggle],
            vec![lay.trail_toggle],
            vec![lay.scroll_minus, lay.scroll_plus],
            vec![lay.pad_minus, lay.pad_plus],
            vec![lay.opacity_minus, lay.opacity_plus],
            vec![lay.dim_minus, lay.dim_plus],
            vec![lay.thick_minus, lay.thick_plus],
            vec![lay.cursor_color_btn],
            lay.unfocused_btns.to_vec(),
            vec![lay.border_minus, lay.border_plus],
            vec![lay.bold_bright_toggle],
            vec![lay.contrast_minus, lay.contrast_plus],
            vec![lay.line_height_minus, lay.line_height_plus],
            vec![lay.bold_weight_minus, lay.bold_weight_plus],
            lay.digit_shaping_btns.to_vec(),
            vec![lay.copy_toggle],
            vec![lay.liga_toggle],
            lay.bell_btns.to_vec(),
            vec![lay.notif_toggle],
            vec![lay.shell_prev, lay.shell_next],
            vec![lay.bar_toggle],
            vec![lay.close_toggle],
            lay.on_close_btns.to_vec(),
            vec![lay.wheel_speed_minus, lay.wheel_speed_plus],
            vec![lay.trim_toggle],
            vec![lay.mid_paste_toggle],
            vec![lay.hide_mouse_toggle],
            vec![lay.alt_scroll_toggle],
            vec![lay.focus_mouse_toggle],
            lay.title_mode_btns.to_vec(),
            vec![lay.paste_minus, lay.paste_plus],
            lay.newtab_btns.to_vec(),
            lay.appearance_btns.to_vec(),
            lay.startup_btns.to_vec(),
            vec![lay.topmost_toggle],
            vec![lay.startup_dir_btn],
            vec![lay.startup_cols_minus, lay.startup_cols_plus],
            vec![lay.startup_rows_minus, lay.startup_rows_plus],
            vec![lay.fast_toggle],
            vec![lay.more_btn],
            vec![lay.shortcuts_btn, lay.lang_btn],
        ] {
            out.extend(rects.into_iter().filter(|r| r.2 > 0 && r.3 > 0));
        }
        out
    }

    /// The settings ledger: every row reads [control] ··· [label], leader
    /// dots tying each control to its name the way a book index does. One
    /// control height, one border color, labels vertically centered — the
    /// grid IS the design. Every control is a hit region in SettingsLayout.
    pub fn draw_settings(&mut self, out: &mut Vec<Vertex>, fw: usize, fh: usize, v: &SettingsView) {
        let card_c = self.surface((0x14, 0x19, 0x20));
        let edge_c = self.edge_color((0x2a, 0x31, 0x3a));
        let ctl_c = self.surface((0x24, 0x2b, 0x34));
        let focus_c = self.focus_color((0x2e, 0xa0, 0x43));
        let focus_dim = if self.high_contrast {
            self.chrome.selection
        } else {
            (0x1c, 0x33, 0x24)
        };
        let value_c = self.chrome_fg_or((0x7e, 0xe7, 0x87));
        let muted_c = self.muted_color((0x9a, 0xa4, 0xb2));
        let dot_c = self.muted_color((0x33, 0x3b, 0x45));
        let on_text = self.on_control_text();
        let fg_c = self.card_ink();
        let knob_off = if self.high_contrast {
            self.chrome.muted
        } else {
            (0x8a, 0x94, 0xa3)
        };

        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let lay = self.settings_layout(fw, fh, v.query);
        let saved_panel = self.apply_panel_fit(lay.fit);
        let (x, y, w, h) = lay.card;
        let pad = 24;
        // label baseline offset: text vertically centered in its row
        let tc = (lay.rowh as f32 - self.cell_h) as i32 / 2;

        push_rect(out, whole, 0, 0, fw as i32, fh as i32, c4((0, 0, 0), 140));
        let cap = Some((3, focus_c));
        self.card(out, whole, (x, y, w, h), c4(card_c, 255), cap);

        // title + hairline under it
        let head = [Seg {
            text: crate::lang::tr("الإعدادات", "Settings").into(),
            fg: fg_c,
            style: ST_BOLD,
        }];
        let hw = self.measure(&head, true);
        self.draw_run(
            &head,
            true,
            out,
            whole,
            crate::lang::lead_x(x, w, pad, hw.ceil() as i32) as f32,
            y + 14,
            1.0,
        );
        push_rect(
            out,
            whole,
            x + pad,
            y + lay.head_h,
            w - pad * 2,
            1,
            c4(edge_c, 255),
        );

        let r = self.card_r() / 2;
        let (ring, face, inner) = (self.disc(r + 1), self.disc(r), self.disc(r - 2));

        // the shortcuts-editor and language buttons (header, far edge)
        for (rect, text) in [
            (lay.shortcuts_btn, shortcuts_label()),
            (lay.lang_btn, language_label()),
        ] {
            let (bx, by, bw, bh) = rect;
            // UI/UX 3g: the language button reads as its own control, not a
            // tab: lighter fill and a muted border than the shortcuts button
            let (fill, edge) = if rect == lay.lang_btn {
                (self.surface((0x1c, 0x21, 0x28)), muted_c)
            } else {
                (ctl_c, edge_c)
            };
            ring.fill(
                out,
                whole,
                (bx - 1, by - 1, bw + 2, bh + 2),
                true,
                c4(edge, 255),
            );
            face.fill(out, whole, (bx, by, bw, bh), true, c4(fill, 255));
            let seg = [Seg::plain(text, muted_c)];
            let lw = self.measure(&seg, true);
            self.draw_run(
                &seg,
                true,
                out,
                whole,
                bx as f32 + (bw as f32 - lw) / 2.0,
                by + 3,
                1.0,
            );
        }

        // UI/UX 3i: the search field, live while the panel is open
        {
            let (sx, sy, sw, sh) = lay.search;
            ring.fill(
                out,
                whole,
                (sx - 1, sy - 1, sw + 2, sh + 2),
                true,
                c4(edge_c, 255),
            );
            face.fill(out, whole, (sx, sy, sw, sh), true, c4(ctl_c, 255));
            let text = if v.query.is_empty() {
                crate::lang::tr("بحث في الإعدادات…", "Search settings…").to_string()
            } else {
                format!("{}_", v.query)
            };
            // HC gray-on-dark fails AA; the card ink is the safe fallback
            let soft_c = if self.high_contrast { fg_c } else { muted_c };
            let seg = [Seg::plain(
                text,
                if v.query.is_empty() { soft_c } else { fg_c },
            )];
            let lw = self.measure(&seg, true);
            self.draw_run(
                &seg,
                true,
                out,
                whole,
                crate::lang::lead_x(sx, sw, 8, lw.ceil() as i32) as f32,
                sy + 3,
                1.0,
            );
        }
        // UI/UX 3b: group headings above their first visible row
        for &(hy, title) in &lay.headings {
            let seg = [Seg {
                text: title.into(),
                fg: if self.high_contrast { fg_c } else { value_c },
                style: ST_BOLD,
            }];
            let lw = self.measure(&seg, true);
            self.draw_run(
                &seg,
                true,
                out,
                whole,
                crate::lang::lead_x(x, w, pad, lw.ceil() as i32) as f32,
                hy + 2,
                1.0,
            );
        }
        // UI/UX 3j: a visible focus ring around the keyboard-focused control
        if let Some(f) = v.focus {
            let foc = self.settings_focusables(fw, fh, v.query);
            if let Some(&(fx, fy, fw2, fh2)) = foc.get(f) {
                push_rect(out, whole, fx - 2, fy - 2, fw2 + 4, 2, c4(focus_c, 255));
                push_rect(out, whole, fx - 2, fy + fh2, fw2 + 4, 2, c4(focus_c, 255));
                push_rect(out, whole, fx - 2, fy - 2, 2, fh2 + 4, c4(focus_c, 255));
                push_rect(out, whole, fx + fw2, fy - 2, 2, fh2 + 4, c4(focus_c, 255));
            }
        }

        let controls = self.settings_focusables(fw, fh, v.query);
        let rowh = lay.rowh;
        // row label at the reading edge; returns its INNER edge, where the
        // leader dots must stop (its left in Arabic, its right in English)
        let label = |r: &mut Self, out: &mut Vec<Vertex>, text: &str, row_top: i32| -> i32 {
            if row_top < 0 {
                return -1; // filtered out by the search query
            }
            // The panel is sized so every label fits beside its control. In
            // a window too narrow for that the label is cut, never drawn
            // over the control.
            let group = controls
                .iter()
                .filter(|c| c.1 >= row_top && c.1 < row_top + rowh)
                .fold(None, |span: Option<(i32, i32)>, c| {
                    let (lo, hi) = span.unwrap_or((c.0, c.0 + c.2));
                    Some((lo.min(c.0), hi.max(c.0 + c.2)))
                })
                .map_or(0, |(lo, hi)| hi - lo + 8);
            let text = r.guard_label(text, (w - pad * 2 - group).max(0) as f32);
            let seg = [Seg::plain(text, muted_c)];
            let lw = r.measure(&seg, true).ceil() as i32;
            let lx = crate::lang::lead_x(x, w, pad, lw);
            r.draw_run(&seg, true, out, whole, lx as f32, row_top + tc, 1.0);
            if crate::lang::rtl() {
                lx
            } else {
                lx + lw
            }
        };
        // UI/UX 3a: the dotted leader is gone. Kept as a
        // no-op so the row blocks read unchanged.
        let leader = |out: &mut Vec<Vertex>, group: &[Rect], label_edge: i32, row_top: i32| {
            let _ = (out, group, label_edge, row_top, dot_c);
        };
        let bordered = |out: &mut Vec<Vertex>,
                        (bx, by, bw, bh): Rect,
                        bg: (u8, u8, u8),
                        edge: (u8, u8, u8)| {
            // UI/UX 3i: a filtered-out row has zero rects and draws nothing
            if bw == 0 || bh == 0 {
                return;
            }
            ring.fill(
                out,
                whole,
                (bx - 1, by - 1, bw + 2, bh + 2),
                true,
                c4(edge, 255),
            );
            face.fill(out, whole, (bx, by, bw, bh), true, c4(bg, 255));
        };

        // ---- theme row (same grammar: tiles ··· label) ----
        // A search query can hide the theme row; `.first()` keeps the label
        // skip (row_top < 0) instead of indexing an empty tile list.
        let theme_top = lay.theme_tiles.first().map(|t| t.1).unwrap_or(-1);
        let theme_tile_h = lay.theme_tiles.first().map(|t| t.3).unwrap_or(0);
        let theme_row_top = theme_top - (lay.rowh - theme_tile_h) / 2;
        let tl = label(self, out, crate::lang::tr("المظهر", "Theme"), theme_row_top);
        leader(out, &lay.theme_tiles, tl, theme_row_top);
        let all = gallery();
        for (i, tile) in lay.theme_tiles.iter().enumerate() {
            let (tx, ty, tw2, th) = *tile;
            let Some(t) = all.get(i) else { continue };
            if v.theme == Some(i) {
                // a border three pixels wide, so the active tile reads at a glance
                bordered(out, (tx, ty, tw2, th), focus_c, focus_c);
                inner.fill(
                    out,
                    whole,
                    (tx + 2, ty + 2, tw2 - 4, th - 4),
                    true,
                    c4(t.bg, 255),
                );
            } else {
                bordered(out, (tx, ty, tw2, th), t.bg, edge_c);
            }
            // four palette dots as a mini preview
            let dots = [t.palette[1], t.palette[2], t.palette[4], t.palette[3]];
            let dw = (tw2 - 10) / 4;
            for (k, c) in dots.iter().enumerate() {
                push_rect(
                    out,
                    whole,
                    tx + 5 + k as i32 * dw,
                    ty + th - 9,
                    dw - 2,
                    4,
                    c4(*c, 255),
                );
            }
        }
        // The selected scheme's name, on the heading's line above the tiles.
        // Under the tile (UI/UX 3h) it had no room of its own and was drawn
        // over the Font row.
        if let Some((name_y, t)) = v
            .theme
            .and_then(|i| all.get(i))
            .and_then(|t| Some((lay.theme_name_y()?, t)))
        {
            let seg = [Seg::plain(
                t.label(),
                if self.high_contrast { fg_c } else { muted_c },
            )];
            let lw = self.measure(&seg, true).ceil() as i32;
            let nx = crate::lang::trail_x(x, w, pad, lw);
            self.draw_run(&seg, true, out, whole, nx as f32, name_y + 2, 1.0);
        }

        let draw_btn = |r: &mut Self, out: &mut Vec<Vertex>, rect: Rect, glyph: &str| {
            if rect.2 == 0 || rect.3 == 0 {
                return;
            }
            bordered(out, rect, ctl_c, edge_c);
            let (bx, by, bw, bh) = rect;
            let seg = [Seg {
                text: glyph.into(),
                fg: fg_c,
                style: ST_BOLD,
            }];
            let lw = r.measure(&seg, false);
            let gy = by + ((bh as f32 - r.cell_h) / 2.0) as i32;
            r.draw_run(
                &seg,
                false,
                out,
                whole,
                bx as f32 + (bw as f32 - lw) / 2.0,
                gy,
                1.0,
            );
        };
        let draw_val = |r: &mut Self,
                        out: &mut Vec<Vertex>,
                        text: String,
                        left: Rect,
                        right: Rect,
                        row_top: i32| {
            if left.2 == 0 || row_top < 0 {
                return;
            }
            // Clamp to the gap between the two arrows. Shell detection can hand
            // us "PowerShell (سريع · بلا profile)" or a WSL distro name, and an
            // uncapped centred label overflows in BOTH directions — it collided
            // with the row's own title. Truncating here protects every row,
            // including a long font family, not just the one that broke.
            let gap = (right.0 - (left.0 + left.2) - 8).max(0);
            // Left-aligned shaping: without it, a value whose first strong
            // letter is Arabic («تلقائي») is an RTL paragraph that cosmic-text
            // right-aligns inside the run's 1,000,000 px buffer, so its
            // glyphs land far off-screen while `measure` still reports the
            // right width. A Latin-first value («PowerShell سريع») was fine.
            let mut text = text;
            loop {
                let seg = [Seg {
                    text: text.clone(),
                    fg: value_c,
                    style: ST_BOLD,
                }];
                let vw = r.measure(&seg, true);
                if vw as i32 <= gap || text.chars().count() <= 2 {
                    let mid = (left.0 + left.2 + right.0) / 2;
                    r.draw_run(
                        &seg,
                        true,
                        out,
                        whole,
                        mid as f32 - vw / 2.0,
                        row_top + tc,
                        1.0,
                    );
                    return;
                }
                // drop a char and re-measure: cell width is not a reliable
                // proxy here, because these labels mix Arabic with Latin
                let keep = text.chars().count().saturating_sub(2);
                text = text.chars().take(keep).collect::<String>() + "…";
            }
        };
        // UI/UX 3c/3d: a choice row is one button showing the current value
        // and a forward chevron; clicking it opens the searchable dropdown
        let draw_choice =
            |r: &mut Self, out: &mut Vec<Vertex>, rect: Rect, text: String, row_top: i32| {
                if rect.2 == 0 || row_top < 0 {
                    return;
                }
                bordered(out, rect, ctl_c, edge_c);
                let seg = [Seg::plain(
                    format!("{text} {}", crate::lang::chevron_right()),
                    fg_c,
                )];
                let lw = r.measure(&seg, true).ceil() as i32;
                let tx = (rect.0 + 6).max(rect.0 + rect.2 - 6 - lw);
                r.draw_run(&seg, true, out, whole, tx as f32, rect.1 + 3, 1.0);
            };
        // Phase 5: the OFF track clears 3:1 against the panel in every theme.
        let off_track = self.toggle_off_track();
        let half = (rowh - 12) / 2;
        let (pill, dot) = (self.disc(half), self.disc(half - 4));
        let draw_toggle = |out: &mut Vec<Vertex>, rect: Rect, on: bool| {
            if rect.2 == 0 || rect.3 == 0 {
                return;
            }
            let (gx, gy, gw, gh) = rect;
            let track = if on { focus_c } else { off_track };
            pill.fill(out, whole, rect, true, c4(track, 255));
            let knob = gh - 8;
            let kx = if on { gx + gw - knob - 4 } else { gx + 4 };
            let kc = if on { on_text } else { knob_off };
            dot.fill(out, whole, (kx, gy + 4, knob, knob), true, c4(kc, 255));
        };

        // ---- font family dropdown ----
        let ll = label(self, out, crate::lang::tr("الخطّ", "Font"), lay.font_label_y);
        leader(out, &[lay.font_prev], ll, lay.font_label_y);
        draw_choice(
            self,
            out,
            lay.font_prev,
            v.font_family.to_string(),
            lay.font_label_y,
        );

        // ---- font size stepper ----
        let ll = label(
            self,
            out,
            crate::lang::tr("حجم الخطّ", "Font size"),
            lay.size_label_y,
        );
        leader(out, &[lay.size_minus, lay.size_plus], ll, lay.size_label_y);
        draw_btn(self, out, lay.size_minus, "−");
        draw_btn(self, out, lay.size_plus, "+");
        draw_val(
            self,
            out,
            format!("{}", v.font_size),
            lay.size_minus,
            lay.size_plus,
            lay.size_label_y,
        );

        // ---- Arabic font cycler ----
        let ll = label(
            self,
            out,
            crate::lang::tr("خط العربية", "Arabic font"),
            lay.arabic_label_y,
        );
        leader(out, &[lay.arabic_prev], ll, lay.arabic_label_y);
        draw_choice(
            self,
            out,
            lay.arabic_prev,
            v.arabic_font.to_string(),
            lay.arabic_label_y,
        );

        // ---- cursor shape swatches (block / bar / underline) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("المؤشّر", "Cursor"),
            lay.cursor_label_y,
        );
        leader(out, &lay.cursor_btns, ll, lay.cursor_label_y);
        for (i, &(bx, by, bw, bh)) in lay.cursor_btns.iter().enumerate() {
            if bw == 0 {
                continue; // a row the panel is not showing
            }
            let active = crate::config::CursorStyle::ALL[i] == v.cursor;
            bordered(
                out,
                (bx, by, bw, bh),
                if active { focus_dim } else { ctl_c },
                if active { focus_c } else { edge_c },
            );
            // the shape itself, drawn as rects — no glyphs to go missing
            let c = c4(if active { on_text } else { muted_c }, 255);
            match crate::config::CursorStyle::ALL[i] {
                crate::config::CursorStyle::Block => {
                    push_rect(out, whole, bx + 8, by + 7, bw - 16, bh - 14, c)
                }
                crate::config::CursorStyle::Bar => {
                    push_rect(out, whole, bx + bw / 2 - 1, by + 7, 3, bh - 14, c)
                }
                crate::config::CursorStyle::Underline => {
                    push_rect(out, whole, bx + 8, by + bh - 10, bw - 16, 3, c)
                }
            }
        }

        // ---- cursor blink toggle ----
        let ll = label(
            self,
            out,
            crate::lang::tr("وميض المؤشّر", "Cursor blink"),
            lay.blink_label_y,
        );
        leader(out, &[lay.blink_toggle], ll, lay.blink_label_y);
        draw_toggle(out, lay.blink_toggle, v.cursor_blink);

        // ---- cursor trail toggle ----
        let name = crate::lang::tr("أثر المؤشّر", "Cursor trail");
        label(self, out, name, lay.trail_label_y);
        draw_toggle(out, lay.trail_toggle, v.cursor_trail);

        // ---- scrollback stepper (new tabs only) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("سجلّ التمرير (التبويبات الجديدة)", "Scrollback (new tabs)"),
            lay.scroll_label_y,
        );
        leader(
            out,
            &[lay.scroll_minus, lay.scroll_plus],
            ll,
            lay.scroll_label_y,
        );
        draw_btn(self, out, lay.scroll_minus, "−");
        draw_btn(self, out, lay.scroll_plus, "+");
        let sb = if v.scrollback.is_multiple_of(1000) {
            format!("{}k", v.scrollback / 1000)
        } else {
            format!("{}", v.scrollback)
        };
        draw_val(
            self,
            out,
            sb,
            lay.scroll_minus,
            lay.scroll_plus,
            lay.scroll_label_y,
        );

        // ---- padding / opacity steppers ----
        let ll = label(
            self,
            out,
            crate::lang::tr("الحواشي", "Padding"),
            lay.pad_label_y,
        );
        leader(out, &[lay.pad_minus, lay.pad_plus], ll, lay.pad_label_y);
        draw_btn(self, out, lay.pad_minus, "−");
        draw_btn(self, out, lay.pad_plus, "+");
        draw_val(
            self,
            out,
            format!("{}", v.padding),
            lay.pad_minus,
            lay.pad_plus,
            lay.pad_label_y,
        );
        let ll = label(
            self,
            out,
            crate::lang::tr("شفافية النافذة", "Window opacity"),
            lay.opacity_label_y,
        );
        leader(
            out,
            &[lay.opacity_minus, lay.opacity_plus],
            ll,
            lay.opacity_label_y,
        );
        draw_btn(self, out, lay.opacity_minus, "−");
        draw_btn(self, out, lay.opacity_plus, "+");
        draw_val(
            self,
            out,
            format!("{}%", v.opacity_pct),
            lay.opacity_minus,
            lay.opacity_plus,
            lay.opacity_label_y,
        );

        // ---- copy-on-select / ligatures toggles ----
        let ll = label(
            self,
            out,
            crate::lang::tr("النسخ عند التحديد", "Copy on select"),
            lay.copy_label_y,
        );
        leader(out, &[lay.copy_toggle], ll, lay.copy_label_y);
        draw_toggle(out, lay.copy_toggle, v.copy_on_select);
        let ll = label(
            self,
            out,
            crate::lang::tr("الأربطة", "Ligatures"),
            lay.liga_label_y,
        );
        leader(out, &[lay.liga_toggle], ll, lay.liga_label_y);
        draw_toggle(out, lay.liga_toggle, v.ligatures);

        // ---- bell: segmented, all three options visible ----
        let ll = label(
            self,
            out,
            crate::lang::tr("الجرس", "Bell"),
            lay.bell_label_y,
        );
        leader(out, &lay.bell_btns, ll, lay.bell_label_y);
        let names = bell_labels();
        for (i, &(bx, by, bw, bh)) in lay.bell_btns.iter().enumerate() {
            if bw == 0 {
                continue; // a row the panel is not showing
            }
            let active = BELL_SEGMENTS[i] == v.bell;
            bordered(
                out,
                (bx, by, bw, bh),
                if active { focus_dim } else { ctl_c },
                if active { focus_c } else { edge_c },
            );
            let fg = if active { on_text } else { muted_c };
            let seg = [Seg {
                text: names[i].into(),
                fg,
                style: if active { ST_BOLD } else { 0 },
            }];
            let lw = self.measure(&seg, true);
            let gy = by + ((bh as f32 - self.cell_h) / 2.0) as i32;
            self.draw_run(
                &seg,
                true,
                out,
                whole,
                bx as f32 + (bw as f32 - lw) / 2.0,
                gy,
                1.0,
            );
        }

        // ---- native-toast toggle ----
        let ll = label(
            self,
            out,
            crate::lang::tr("إشعار عند اكتمال الأوامر", "Notify when commands finish"),
            lay.notif_label_y,
        );
        leader(out, &[lay.notif_toggle], ll, lay.notif_label_y);
        draw_toggle(out, lay.notif_toggle, v.notifications);

        // ---- shell cycler (new tabs only) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("الصدفة (التبويبات الجديدة)", "Shell (new tabs)"),
            lay.shell_label_y,
        );
        leader(out, &[lay.shell_prev], ll, lay.shell_label_y);
        draw_choice(
            self,
            out,
            lay.shell_prev,
            v.shell.to_string(),
            lay.shell_label_y,
        );

        // ---- hide-bar / confirm-close toggles ----
        let ll = label(
            self,
            out,
            crate::lang::tr("إخفاء الشريط مع تبويب واحد", "Hide the bar with one tab"),
            lay.bar_label_y,
        );
        leader(out, &[lay.bar_toggle], ll, lay.bar_label_y);
        draw_toggle(out, lay.bar_toggle, v.hide_single_tab);
        let ll = label(
            self,
            out,
            crate::lang::tr(
                "تأكيد الإغلاق أثناء أمر جارٍ",
                "Confirm close while a command runs",
            ),
            lay.close_label_y,
        );
        leader(out, &[lay.close_toggle], ll, lay.close_label_y);
        draw_toggle(out, lay.close_toggle, v.confirm_close);

        // ---- closing with programs running: ask / keep / stop ----
        let ll = label(
            self,
            out,
            settings_row_label_in(42, crate::lang::get()),
            lay.on_close_label_y,
        );
        leader(out, &lay.on_close_btns, ll, lay.on_close_label_y);
        let names = on_close_labels();
        for (i, &(bx, by, bw, bh)) in lay.on_close_btns.iter().enumerate() {
            if bw == 0 {
                continue; // a row the panel is not showing
            }
            let active = crate::keep::OnClose::ALL[i] == v.on_close;
            bordered(
                out,
                (bx, by, bw, bh),
                if active { focus_dim } else { ctl_c },
                if active { focus_c } else { edge_c },
            );
            let seg = [Seg {
                text: names[i].into(),
                fg: if active { on_text } else { muted_c },
                style: if active { ST_BOLD } else { 0 },
            }];
            let lw = self.measure(&seg, true);
            let gy = by + ((bh as f32 - self.cell_h) / 2.0) as i32;
            let gx = bx as f32 + (bw as f32 - lw) / 2.0;
            self.draw_run(&seg, true, out, whole, gx, gy, 1.0);
        }

        // ---- Windows light/dark: النظام / داكن / فاتح ----
        let ll = label(
            self,
            out,
            crate::lang::tr("سمة النظام", "System theme"),
            lay.appearance_label_y,
        );
        leader(out, &lay.appearance_btns, ll, lay.appearance_label_y);
        for (i, &(bx, by, bw, bh)) in lay.appearance_btns.iter().enumerate() {
            if bw == 0 {
                continue; // a row the panel is not showing
            }
            let mode = crate::theme::APPEARANCE_SEGMENTS[i];
            let active = v.appearance == Some(mode);
            bordered(
                out,
                (bx, by, bw, bh),
                if active { focus_dim } else { ctl_c },
                if active { focus_c } else { edge_c },
            );
            let fg = if active { on_text } else { muted_c };
            let seg = [Seg {
                text: mode.label().into(),
                fg,
                style: if active { ST_BOLD } else { 0 },
            }];
            let lw = self.measure(&seg, true);
            let gy = by + ((bh as f32 - self.cell_h) / 2.0) as i32;
            self.draw_run(
                &seg,
                true,
                out,
                whole,
                bx as f32 + (bw as f32 - lw) / 2.0,
                gy,
                1.0,
            );
        }

        // ---- wheel speed stepper (Behavior) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("سرعة التمرير", "Scroll speed"),
            lay.wheel_speed_label_y,
        );
        leader(
            out,
            &[lay.wheel_speed_minus, lay.wheel_speed_plus],
            ll,
            lay.wheel_speed_label_y,
        );
        draw_btn(self, out, lay.wheel_speed_minus, "−");
        draw_btn(self, out, lay.wheel_speed_plus, "+");
        draw_val(
            self,
            out,
            format!("{}%", v.wheel_speed_pct),
            lay.wheel_speed_minus,
            lay.wheel_speed_plus,
            lay.wheel_speed_label_y,
        );

        // ---- trim trailing whitespace on copy (Behavior) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("تشذيب المسافات عند النسخ", "Trim trailing space on copy"),
            lay.trim_label_y,
        );
        leader(out, &[lay.trim_toggle], ll, lay.trim_label_y);
        draw_toggle(out, lay.trim_toggle, v.copy_trim_trailing);

        // ---- large-paste warn limit stepper (Behavior) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("حدّ تحذير اللصق الكبير", "Large-paste warn limit"),
            lay.paste_label_y,
        );
        leader(
            out,
            &[lay.paste_minus, lay.paste_plus],
            ll,
            lay.paste_label_y,
        );
        draw_btn(self, out, lay.paste_minus, "−");
        draw_btn(self, out, lay.paste_plus, "+");
        draw_val(
            self,
            out,
            format!("{}", v.paste_warn_chars),
            lay.paste_minus,
            lay.paste_plus,
            lay.paste_label_y,
        );

        // ---- new-tab position: end / after current (Behavior) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("موضع التبويب الجديد", "New tab position"),
            lay.newtab_label_y,
        );
        leader(out, &lay.newtab_btns, ll, lay.newtab_label_y);
        let newtab_names = newtab_labels();
        let newtab_active = usize::from(v.new_tab_after_current);
        for (i, &(bx, by, bw, bh)) in lay.newtab_btns.iter().enumerate() {
            if bw == 0 {
                continue; // a row the panel is not showing
            }
            let active = i == newtab_active;
            bordered(
                out,
                (bx, by, bw, bh),
                if active { focus_dim } else { ctl_c },
                if active { focus_c } else { edge_c },
            );
            let seg = [Seg {
                text: newtab_names[i].into(),
                fg: if active { on_text } else { muted_c },
                style: if active { ST_BOLD } else { 0 },
            }];
            let lw = self.measure(&seg, true);
            let gy = by + ((bh as f32 - self.cell_h) / 2.0) as i32;
            self.draw_run(
                &seg,
                true,
                out,
                whole,
                bx as f32 + (bw as f32 - lw) / 2.0,
                gy,
                1.0,
            );
        }

        // ---- startup mode: normal / maximized / fullscreen (System) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("وضع بدء التشغيل", "Startup mode"),
            lay.startup_label_y,
        );
        leader(out, &lay.startup_btns, ll, lay.startup_label_y);
        let startup_names = startup_labels();
        for (i, &(bx, by, bw, bh)) in lay.startup_btns.iter().enumerate() {
            if bw == 0 {
                continue; // a row the panel is not showing
            }
            let active = crate::config::StartupMode::ALL[i] == v.startup_mode;
            bordered(
                out,
                (bx, by, bw, bh),
                if active { focus_dim } else { ctl_c },
                if active { focus_c } else { edge_c },
            );
            let seg = [Seg {
                text: startup_names[i].into(),
                fg: if active { on_text } else { muted_c },
                style: if active { ST_BOLD } else { 0 },
            }];
            let lw = self.measure(&seg, true);
            let gy = by + ((bh as f32 - self.cell_h) / 2.0) as i32;
            self.draw_run(
                &seg,
                true,
                out,
                whole,
                bx as f32 + (bw as f32 - lw) / 2.0,
                gy,
                1.0,
            );
        }

        // ---- always on top (System) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("دائمًا في المقدّمة", "Always on top"),
            lay.topmost_label_y,
        );
        leader(out, &[lay.topmost_toggle], ll, lay.topmost_label_y);
        draw_toggle(out, lay.topmost_toggle, v.always_on_top);

        // ---- inactive-pane dim stepper (Appearance) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("تعتيم اللوحات غير النشطة", "Dim inactive panes"),
            lay.dim_label_y,
        );
        leader(out, &[lay.dim_minus, lay.dim_plus], ll, lay.dim_label_y);
        draw_btn(self, out, lay.dim_minus, "−");
        draw_btn(self, out, lay.dim_plus, "+");
        draw_val(
            self,
            out,
            format!("{}", v.inactive_dim),
            lay.dim_minus,
            lay.dim_plus,
            lay.dim_label_y,
        );

        // ---- cursor thickness stepper (Appearance) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("سماكة المؤشّر", "Cursor thickness"),
            lay.thick_label_y,
        );
        leader(
            out,
            &[lay.thick_minus, lay.thick_plus],
            ll,
            lay.thick_label_y,
        );
        draw_btn(self, out, lay.thick_minus, "−");
        draw_btn(self, out, lay.thick_plus, "+");
        draw_val(
            self,
            out,
            format!("{}%", v.cursor_thickness_pct),
            lay.thick_minus,
            lay.thick_plus,
            lay.thick_label_y,
        );

        // ---- cursor colour dropdown (Appearance) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("لون المؤشّر", "Cursor color"),
            lay.cursor_color_label_y,
        );
        leader(out, &[lay.cursor_color_btn], ll, lay.cursor_color_label_y);
        draw_choice(
            self,
            out,
            lay.cursor_color_btn,
            v.cursor_color_name.clone(),
            lay.cursor_color_label_y,
        );

        // ---- unfocused cursor: none / hollow (Appearance) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("مؤشّر اللوحة غير النشطة", "Unfocused cursor"),
            lay.unfocused_label_y,
        );
        leader(out, &lay.unfocused_btns, ll, lay.unfocused_label_y);
        let unfocused_names = unfocused_labels();
        let unfocused_active = usize::from(v.unfocused_hollow);
        for (i, &(bx, by, bw, bh)) in lay.unfocused_btns.iter().enumerate() {
            if bw == 0 {
                continue; // a row the panel is not showing
            }
            let active = i == unfocused_active;
            bordered(
                out,
                (bx, by, bw, bh),
                if active { focus_dim } else { ctl_c },
                if active { focus_c } else { edge_c },
            );
            let seg = [Seg {
                text: unfocused_names[i].into(),
                fg: if active { on_text } else { muted_c },
                style: if active { ST_BOLD } else { 0 },
            }];
            let lw = self.measure(&seg, true);
            let gy = by + ((bh as f32 - self.cell_h) / 2.0) as i32;
            self.draw_run(
                &seg,
                true,
                out,
                whole,
                bx as f32 + (bw as f32 - lw) / 2.0,
                gy,
                1.0,
            );
        }

        // ---- pane border thickness stepper (Appearance) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("سماكة حدود اللوحات", "Pane border thickness"),
            lay.border_label_y,
        );
        leader(
            out,
            &[lay.border_minus, lay.border_plus],
            ll,
            lay.border_label_y,
        );
        draw_btn(self, out, lay.border_minus, "−");
        draw_btn(self, out, lay.border_plus, "+");
        draw_val(
            self,
            out,
            format!("{}", v.pane_border),
            lay.border_minus,
            lay.border_plus,
            lay.border_label_y,
        );

        // ---- startup directory dropdown (System) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("دليل بدء التشغيل", "Startup directory"),
            lay.startup_dir_label_y,
        );
        leader(out, &[lay.startup_dir_btn], ll, lay.startup_dir_label_y);
        draw_choice(
            self,
            out,
            lay.startup_dir_btn,
            v.startup_dir_name.clone(),
            lay.startup_dir_label_y,
        );

        // ---- middle-click paste (Behavior) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("لصق بالزر الأوسط", "Middle-click paste"),
            lay.mid_paste_label_y,
        );
        leader(out, &[lay.mid_paste_toggle], ll, lay.mid_paste_label_y);
        draw_toggle(out, lay.mid_paste_toggle, v.middle_click_paste);

        // ---- hide mouse while typing (Behavior) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("إخفاء المؤشر أثناء الكتابة", "Hide mouse while typing"),
            lay.hide_mouse_label_y,
        );
        leader(out, &[lay.hide_mouse_toggle], ll, lay.hide_mouse_label_y);
        draw_toggle(out, lay.hide_mouse_toggle, v.hide_mouse_on_typing);

        // ---- fast screen (System) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("كتابة أسرع، ذاكرة أكثر", "Faster typing, more memory"),
            lay.fast_label_y,
        );
        leader(out, &[lay.fast_toggle], ll, lay.fast_label_y);
        draw_toggle(out, lay.fast_toggle, v.fast_screen);

        // ---- bold as bright (Appearance) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("العريض بألوان ساطعة", "Bold as bright"),
            lay.bold_bright_label_y,
        );
        leader(out, &[lay.bold_bright_toggle], ll, lay.bold_bright_label_y);
        draw_toggle(out, lay.bold_bright_toggle, v.bold_as_bright);

        // ---- minimum contrast stepper (Appearance) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("حدّ التباين الأدنى", "Minimum contrast"),
            lay.contrast_label_y,
        );
        leader(
            out,
            &[lay.contrast_minus, lay.contrast_plus],
            ll,
            lay.contrast_label_y,
        );
        draw_btn(self, out, lay.contrast_minus, "−");
        draw_btn(self, out, lay.contrast_plus, "+");
        draw_val(
            self,
            out,
            format!("{:.1}:1", v.min_contrast),
            lay.contrast_minus,
            lay.contrast_plus,
            lay.contrast_label_y,
        );

        // ---- alt-screen scroll (Behavior) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("تمرير الشاشة البديلة", "Alt-screen scroll"),
            lay.alt_scroll_label_y,
        );
        leader(out, &[lay.alt_scroll_toggle], ll, lay.alt_scroll_label_y);
        draw_toggle(out, lay.alt_scroll_toggle, v.alt_screen_scroll);

        // ---- focus follows mouse (Behavior) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("التركيز يتبع الفأرة", "Focus follows mouse"),
            lay.focus_mouse_label_y,
        );
        leader(out, &[lay.focus_mouse_toggle], ll, lay.focus_mouse_label_y);
        draw_toggle(out, lay.focus_mouse_toggle, v.focus_follows_mouse);

        // ---- startup columns stepper (System) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("أعمدة بدء التشغيل", "Startup columns"),
            lay.startup_cols_label_y,
        );
        leader(
            out,
            &[lay.startup_cols_minus, lay.startup_cols_plus],
            ll,
            lay.startup_cols_label_y,
        );
        draw_btn(self, out, lay.startup_cols_minus, "−");
        draw_btn(self, out, lay.startup_cols_plus, "+");
        draw_val(
            self,
            out,
            format!("{}", v.startup_cols),
            lay.startup_cols_minus,
            lay.startup_cols_plus,
            lay.startup_cols_label_y,
        );

        // ---- startup rows stepper (System) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("صفوف بدء التشغيل", "Startup rows"),
            lay.startup_rows_label_y,
        );
        leader(
            out,
            &[lay.startup_rows_minus, lay.startup_rows_plus],
            ll,
            lay.startup_rows_label_y,
        );
        draw_btn(self, out, lay.startup_rows_minus, "−");
        draw_btn(self, out, lay.startup_rows_plus, "+");
        draw_val(
            self,
            out,
            format!("{}", v.startup_rows),
            lay.startup_rows_minus,
            lay.startup_rows_plus,
            lay.startup_rows_label_y,
        );

        // ---- tab title mode: folder / command / shell (Behavior) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("عنوان التبويب", "Tab title"),
            lay.title_mode_label_y,
        );
        leader(out, &lay.title_mode_btns, ll, lay.title_mode_label_y);
        let title_mode_names = title_mode_labels();
        for (i, &(bx, by, bw, bh)) in lay.title_mode_btns.iter().enumerate() {
            if bw == 0 {
                continue; // a row the panel is not showing
            }
            let active = i == v.title_mode;
            bordered(
                out,
                (bx, by, bw, bh),
                if active { focus_dim } else { ctl_c },
                if active { focus_c } else { edge_c },
            );
            let seg = [Seg {
                text: title_mode_names[i].into(),
                fg: if active { on_text } else { muted_c },
                style: if active { ST_BOLD } else { 0 },
            }];
            let lw = self.measure(&seg, true);
            let gy = by + ((bh as f32 - self.cell_h) / 2.0) as i32;
            self.draw_run(
                &seg,
                true,
                out,
                whole,
                bx as f32 + (bw as f32 - lw) / 2.0,
                gy,
                1.0,
            );
        }

        // ---- line height stepper (Appearance) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("ارتفاع السطر", "Line height"),
            lay.line_height_label_y,
        );
        leader(
            out,
            &[lay.line_height_minus, lay.line_height_plus],
            ll,
            lay.line_height_label_y,
        );
        draw_btn(self, out, lay.line_height_minus, "−");
        draw_btn(self, out, lay.line_height_plus, "+");
        draw_val(
            self,
            out,
            format!("{}%", v.line_height_pct),
            lay.line_height_minus,
            lay.line_height_plus,
            lay.line_height_label_y,
        );

        // ---- bold weight stepper (Appearance) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("وزن الخط العريض", "Bold weight"),
            lay.bold_weight_label_y,
        );
        leader(
            out,
            &[lay.bold_weight_minus, lay.bold_weight_plus],
            ll,
            lay.bold_weight_label_y,
        );
        draw_btn(self, out, lay.bold_weight_minus, "−");
        draw_btn(self, out, lay.bold_weight_plus, "+");
        draw_val(
            self,
            out,
            format!("{}", v.bold_weight),
            lay.bold_weight_minus,
            lay.bold_weight_plus,
            lay.bold_weight_label_y,
        );

        // ---- digit shaping: none / arabic / context (Appearance) ----
        let ll = label(
            self,
            out,
            crate::lang::tr("تشكيل الأرقام", "Digit shaping"),
            lay.digit_shaping_label_y,
        );
        leader(out, &lay.digit_shaping_btns, ll, lay.digit_shaping_label_y);
        let digit_shaping_names = digit_shaping_labels();
        for (i, &(bx, by, bw, bh)) in lay.digit_shaping_btns.iter().enumerate() {
            if bw == 0 {
                continue; // a row the panel is not showing
            }
            let active = i == v.digit_shaping;
            bordered(
                out,
                (bx, by, bw, bh),
                if active { focus_dim } else { ctl_c },
                if active { focus_c } else { edge_c },
            );
            let seg = [Seg {
                text: digit_shaping_names[i].into(),
                fg: if active { on_text } else { muted_c },
                style: if active { ST_BOLD } else { 0 },
            }];
            let lw = self.measure(&seg, true);
            let gy = by + ((bh as f32 - self.cell_h) / 2.0) as i32;
            self.draw_run(
                &seg,
                true,
                out,
                whole,
                bx as f32 + (bw as f32 - lw) / 2.0,
                gy,
                1.0,
            );
        }

        // footer: hairline + hint
        push_rect(
            out,
            whole,
            x + pad,
            y + h - (self.cell_h as i32 + 18),
            w - pad * 2,
            1,
            c4(edge_c, 255),
        );
        let hint = [Seg::plain(
            settings_hint(),
            self.muted_color((0x9a, 0xa4, 0xb2)),
        )];
        let fw2 = self.measure(&hint, true);
        self.draw_run(
            &hint,
            true,
            out,
            whole,
            crate::lang::lead_x(x, w, pad, fw2.ceil() as i32) as f32,
            y + h - (self.cell_h as i32 + 14),
            1.0,
        );
        if lay.more_btn.2 > 0 {
            let (bx, by, bw, bh) = lay.more_btn;
            push_rect(out, whole, bx - 1, by - 1, bw + 2, bh + 2, c4(edge_c, 255));
            push_rect(out, whole, bx, by, bw, bh, c4(ctl_c, 255));
            let seg = [Seg::plain(settings_more_label(self.settings_all), fg_c)];
            let lw = self.measure(&seg, true);
            self.draw_run(
                &seg,
                true,
                out,
                whole,
                bx as f32 + (bw as f32 - lw) / 2.0,
                by + (bh - self.cell_h as i32) / 2,
                1.0,
            );
        }
        // UI/UX 3c/3d: the open choice dropdown, opaque above the ledger
        if let Some(m) = &v.menu {
            let ml = self.settings_menu_layout(fw, fh, m.items.len(), m.scroll);
            let (mx, my, mw, mh) = ml.card;
            push_rect(out, whole, mx - 1, my - 1, mw + 2, mh + 2, c4(edge_c, 255));
            push_rect(
                out,
                whole,
                mx,
                my,
                mw,
                mh,
                c4(self.surface((0x0d, 0x11, 0x14)), 255),
            );
            let (sx, sy, sw, sh) = ml.search;
            push_rect(out, whole, sx, sy, sw, sh, c4(ctl_c, 255));
            let qtext = if m.query.is_empty() {
                crate::lang::tr("بحث…", "Search…").to_string()
            } else {
                format!("{}_", m.query)
            };
            let qseg = [Seg::plain(
                qtext,
                if m.query.is_empty() {
                    self.muted_color((0x9a, 0xa4, 0xb2))
                } else {
                    fg_c
                },
            )];
            let qw = self.measure(&qseg, true);
            self.draw_run(
                &qseg,
                true,
                out,
                whole,
                crate::lang::lead_x(sx, sw, 6, qw.ceil() as i32) as f32,
                sy + 3,
                1.0,
            );
            if ml.up.2 > 0 {
                draw_btn(self, out, ml.up, "▲");
                draw_btn(self, out, ml.down, "▼");
            }
            for (i, &rect) in ml.rows.iter().enumerate() {
                let idx = ml.first + i;
                let Some(name) = m.items.get(idx) else {
                    continue;
                };
                if idx == m.sel {
                    push_rect(out, whole, rect.0, rect.1, rect.2, rect.3, c4(ctl_c, 255));
                    push_rect(out, whole, rect.0, rect.1, 3, rect.3, c4(focus_c, 255));
                }
                let seg = [Seg::plain(name.clone(), fg_c)];
                let nw = self.measure(&seg, true);
                self.draw_run(
                    &seg,
                    true,
                    out,
                    whole,
                    crate::lang::lead_x(rect.0, rect.2, 6, nw.ceil() as i32) as f32,
                    rect.1 + 3,
                    1.0,
                );
            }
        }
        self.restore_panel(saved_panel);
    }

    /// Geometry of the shortcuts editor: clickable rows in one column, or
    /// two when a wide, short window needs them. Draw and hit-test agree.
    pub fn shortcuts_layout(&self, fw: usize, fh: usize, n: usize) -> ShortcutsLayout {
        let mut w = span_in((self.ui_cell_w() * 44.0) as i32, 380, fw as i32 - 60);
        let head_h = (self.ui_cell_h() + 30.0) as i32;
        let foot_h = (self.ui_cell_h() + 30.0) as i32;
        let bar = self.tab_bar_h() as i32;
        // One column of rows. The registry outgrew a 900px window at the
        // roomy row height (20 actions with tab groups), so rows tighten
        // to fit the window, down to a floor that still holds the keycaps.
        let roomy = (self.ui_cell_h() + 18.0) as i32;
        // Keep 25 actions on a 900px window without shrinking the text.
        // Keycaps use the row's available height below.
        let tight = (self.ui_cell_h() + 4.0) as i32;
        let room = fh as i32 - bar - 24 - head_h - 6 - foot_h;
        let columns = if n as i32 * tight > room && fw >= 1000 {
            2
        } else {
            1
        };
        if columns == 2 {
            w = fw as i32 - 60;
        }
        let per_column = n.div_ceil(columns).max(1) as i32;
        let rowh = (room / per_column).clamp(tight, roomy);
        let h = head_h + 6 + rowh * per_column + foot_h;
        let x = (fw as i32 - w) / 2;
        // a third of the spare height above, but never past the bottom.
        // A registry that fills the window sits against the tab bar instead
        // of running off the bottom edge.
        let y = {
            let placed = (bar + (fh as i32 - h) / 3)
                .min(fh as i32 - h - 12)
                .max(bar + 12);
            if placed + h > fh as i32 {
                bar.max(fh as i32 - h)
            } else {
                placed
            }
        };
        let rows_top = y + head_h + 6;
        let column_w = w / columns as i32;
        let rows = (0..n as i32)
            .map(|i| {
                let column = i / per_column;
                let column = if crate::lang::rtl() {
                    columns as i32 - 1 - column
                } else {
                    column
                };
                (
                    x + column * column_w + 8,
                    rows_top + rowh * (i % per_column),
                    column_w - 16,
                    rowh,
                )
            })
            .collect();
        let mut lay = ShortcutsLayout {
            card: (x, y, w, h),
            rowh,
            rows,
            fit: 1.0,
        };
        lay.fit_into(bar, fh as i32);
        lay
    }

    /// The shortcuts editor: the settings ledger grammar again — keycap
    /// chips left ··· action label right. The selected row highlights; a
    /// capturing row swaps its chips for an amber "press the new chord".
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
        let card_c = self.surface((0x14, 0x19, 0x20));
        let edge_c = self.edge_color((0x2a, 0x31, 0x3a));
        let ctl_c = self.surface((0x24, 0x2b, 0x34));
        let focus_c = self.focus_color((0x2e, 0xa0, 0x43));
        let value_c = self.chrome_fg_or((0x7e, 0xe7, 0x87));
        let muted_c = self.muted_color((0x9a, 0xa4, 0xb2));
        let dot_c = self.muted_color((0x33, 0x3b, 0x45));
        let fg_c = self.card_ink();
        let amber_c = self.accent_color((0xf2, 0xcc, 0x60));

        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let lay = self.shortcuts_layout(fw, fh, rows.len());
        let saved_panel = self.apply_panel_fit(lay.fit);
        let (x, y, w, h) = lay.card;
        let pad = 24;
        let tc = (lay.rowh as f32 - self.cell_h) as i32 / 2;

        push_rect(out, whole, 0, 0, fw as i32, fh as i32, c4((0, 0, 0), 140));
        let cap = Some((3, focus_c));
        self.card(out, whole, (x, y, w, h), c4(card_c, 255), cap);

        let head = [Seg {
            text: crate::lang::tr("الاختصارات", "Shortcuts").into(),
            fg: fg_c,
            style: ST_BOLD,
        }];
        let hw = self.measure(&head, true);
        self.draw_run(
            &head,
            true,
            out,
            whole,
            crate::lang::lead_x(x, w, pad, hw.ceil() as i32) as f32,
            y + 14,
            1.0,
        );
        push_rect(
            out,
            whole,
            x + pad,
            y + (self.cell_h + 30.0) as i32,
            w - pad * 2,
            1,
            c4(edge_c, 255),
        );

        for (i, row) in rows.iter().enumerate() {
            let (rx, ry, rw, rh) = lay.rows[i];
            let (x, w) = (rx - 8, rw + 16);
            let selected = i == sel;
            if selected {
                // the accent bar hugs the reading edge: right in Arabic
                let fill = c4(self.palette_sel_fill((0x1b, 0x21, 0x29)), 255);
                self.rounded(out, whole, (rx, ry, rw, rh), self.card_r() / 2, true, fill);
                let bar_x = if crate::lang::rtl() { rx + rw - 3 } else { rx };
                push_rect(out, whole, bar_x, ry + rh / 4, 3, rh / 2, c4(focus_c, 255));
            }
            // label at the reading edge
            let widths: Vec<i32> = row
                .chord
                .split('+')
                .map(|t| self.measure(&[Seg::plain(t, fg_c)], false) as i32 + 14)
                .collect();
            let chips_width = widths.iter().sum::<i32>() + 6 * (widths.len() as i32 - 1).max(0);
            let label_color = if selected {
                self.palette_sel_text(fg_c)
            } else {
                muted_c
            };
            let label = self.fit_title(
                &row.label,
                label_color,
                (w - pad * 2 - chips_width - 24).max(0) as f32,
            );
            let lseg = [Seg::plain(label, label_color)];
            let lw = self.measure(&lseg, true);
            let label_x = crate::lang::lead_x(x, w, pad, lw.ceil() as i32) as f32;
            self.draw_run(&lseg, true, out, whole, label_x, ry + tc, 1.0);

            // (start, end) of the chips or the capture prompt, at the far edge
            let (chips_start, chips_end) = if selected && capturing {
                // amber capture prompt in place of the chips
                let seg = [Seg {
                    text: crate::lang::tr("اضغط الاختصار الجديد…", "Press the new shortcut…").into(),
                    fg: amber_c,
                    style: ST_BOLD,
                }];
                let cw = self.measure(&seg, true).ceil() as i32;
                let px = crate::lang::trail_x(x, w, pad, cw);
                self.draw_run(&seg, true, out, whole, px as f32, ry + tc, 1.0);
                (px, px + cw)
            } else {
                // keycap chips, one per token: Ctrl / Shift / T. Measured
                // first, so in English the row of chips can end at the
                // right edge.
                let ch = lay.rowh - 4;
                let start = crate::lang::trail_x(x, w, pad, chips_width);
                let mut cx = start;
                let cy = ry + (lay.rowh - ch) / 2;
                for token in row.chord.split('+') {
                    let fg = if row.custom { value_c } else { fg_c };
                    let seg = [Seg {
                        text: token.to_string(),
                        fg,
                        style: 0,
                    }];
                    let tw = self.measure(&seg, false);
                    let cw = tw as i32 + 14;
                    push_rect(out, whole, cx - 1, cy - 1, cw + 2, ch + 2, c4(edge_c, 255));
                    push_rect(out, whole, cx, cy, cw, ch, c4(ctl_c, 255));
                    self.draw_run(
                        &seg,
                        false,
                        out,
                        whole,
                        (cx + 7) as f32,
                        cy + ((ch as f32 - self.cell_h) / 2.0) as i32,
                        1.0,
                    );
                    cx += cw + 6;
                }
                (start, cx - 6)
            };
            // the ledger dots tie chips to label, whichever side each is on
            let dy = ry + lay.rowh / 2 - 1;
            let (from, to) = if crate::lang::rtl() {
                (chips_end, label_x as i32)
            } else {
                (label_x as i32 + lw as i32, chips_start)
            };
            let mut dx = from + 16;
            while dx + 2 <= to - 14 {
                push_rect(out, whole, dx, dy, 2, 2, c4(dot_c, 255));
                dx += 9;
            }
        }

        // footer: hairline + flash (amber, right) or the hint
        push_rect(
            out,
            whole,
            x + pad,
            y + h - (self.cell_h as i32 + 24),
            w - pad * 2,
            1,
            c4(edge_c, 255),
        );
        let (text, color) = match flash {
            Some(f) => (f.to_string(), amber_c),
            None => (
                crate::lang::tr(
                    "Enter تغيير · Delete افتراضي · Esc إغلاق",
                    "Enter change · Delete default · Esc close",
                )
                .to_string(),
                self.muted_color((0x9a, 0xa4, 0xb2)),
            ),
        };
        let seg = [Seg::plain(text, color)];
        let fit = self.squeeze(&seg, w - pad * 2);
        let fw2 = self.measure(&seg, true) * fit;
        self.draw_run(
            &seg,
            true,
            out,
            whole,
            crate::lang::lead_x(x, w, pad, fw2.ceil() as i32) as f32,
            y + h - (self.cell_h as i32 + 14),
            fit,
        );
        self.restore_panel(saved_panel);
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
        let (title_h, query_h, footer_h, row_h) = (px(40.0), px(44.0), px(34.0), px(42.0));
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

    /// The right-click menu: a narrow card at the pointer. Only `card` and
    /// `rows` mean anything; the title, query and footer are empty, so the
    /// palette's hit-testing works on it unchanged. Every row is shown (the
    /// list is short) unless the window is too short, and then the rows
    /// that fit, from `first` on.
    pub fn menu_layout(
        &self,
        fw: usize,
        fh: usize,
        count: usize,
        first: usize,
        anchor: (f64, f64),
    ) -> PaletteLayout {
        let dpi = self.dpi_scale;
        let pad = (6.0 * dpi).round() as i32;
        let row_h = (self.ui_cell_h() + 14.0 * dpi).round() as i32;
        // wide enough for a label and its shortcut side by side
        let width = ((self.ui_cell_w() * 40.0).round() as i32)
            .max((220.0 * dpi) as i32)
            .min((fw as i32 - 8).max(0));
        let fit = ((fh as i32 - pad * 2 - 8).max(0) / row_h.max(1)) as usize;
        let shown = count.min(fit);
        let first = first.min(count - shown);
        let height = pad * 2 + row_h * shown as i32;
        let (x, y) = menu_origin(anchor, (width, height), (fw as i32, fh as i32));
        let rows = (0..shown)
            .map(|i| {
                (
                    first + i,
                    (x + pad, y + pad + i as i32 * row_h, width - pad * 2, row_h),
                )
            })
            .collect();
        PaletteLayout {
            card: (x, y, width, height),
            title: (x, y, 0, 0),
            query: (x, y, 0, 0),
            rows,
            footer: (x, y + height, 0, 0),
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
                self.palette_sel_text((0xa8, 0xb8, 0xc8))
            } else {
                self.menu_hint_ink()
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
        let room = (self.cell_h * 1.25).round() as i32;
        if let Some(icon) = row.icon {
            let ink = if row.destructive {
                let ground = self.palette_fill((0x16, 0x1b, 0x22));
                crate::a11y::ensure_contrast((0xf8, 0x51, 0x49), ground, 4.5)
            } else if picked {
                self.palette_sel_text((0xf0, 0xf6, 0xfc))
            } else {
                self.menu_hint_ink()
            };
            self.draw_row_symbol(
                out,
                icon,
                rect,
                crate::lang::lead_x(rect.0, rect.2, inset, room * 4 / 5),
                ink,
            );
        }
        room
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
                self.palette_sel_text((0xf0, 0xf6, 0xfc))
            } else {
                self.menu_hint_ink()
            };
            let arrow = if crate::lang::rtl() {
                '\u{eab5}'
            } else {
                '\u{eab6}'
            };
            let x = crate::lang::trail_x(rect.0, rect.2, inset, unit * 2);
            self.draw_row_symbol(out, arrow, rect, x, ink);
            return unit * 3;
        }
        let Some(colors) = row.swatch else {
            return 0;
        };
        let w = unit * colors.len() as i32;
        let x = crate::lang::trail_x(rect.0, rect.2, inset, w);
        let y = rect.1 + (rect.3 - unit) / 2;
        let edge = c4(self.edge_color((0x3d, 0x44, 0x4d)), 255);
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

    fn draw_row_symbol(
        &mut self,
        out: &mut Vec<Vertex>,
        symbol: char,
        rect: Rect,
        x: i32,
        ink: (u8, u8, u8),
    ) {
        let seg = [Seg::plain(symbol.to_string(), ink)];
        let y = rect.1 + (rect.3 - self.cell_h as i32) / 2;
        self.draw_run(&seg, true, out, rect, x as f32, y, 1.0);
    }

    /// When the cursor's flight wants its next frame, while there is one.
    pub fn trail_deadline(&self, now: Instant) -> Option<Instant> {
        let trail = self.trail.as_ref()?;
        // a pane that is no longer drawn must not keep the window awake
        (now < trail.at + Trail::LIFE * 2).then_some(trail.next)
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
                self.trail = Some(Trail { from, at, next });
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
        (8.0 * self.dpi_scale).round() as i32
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

    /// A floating card: a soft shadow, a one-pixel edge, and the fill. `cap`
    /// is the coloured band along the top that says what kind of card it is.
    fn card(
        &mut self,
        out: &mut Vec<Vertex>,
        whole: Rect,
        (x, y, w, h): Rect,
        fill: [f32; 4],
        cap: Option<(i32, (u8, u8, u8))>,
    ) {
        let r = self.card_r();
        let step = (2.0 * self.dpi_scale).round() as i32;
        for i in (1..=3).rev() {
            let g = i * step;
            let rect = (x - g, y - g + step, w + 2 * g, h + 2 * g);
            self.rounded(out, whole, rect, r + g, true, c4((0, 0, 0), 26));
        }
        let edge = c4(self.edge_color((0x3d, 0x44, 0x4d)), 255);
        self.rounded(out, whole, (x - 1, y - 1, w + 2, h + 2), r + 1, true, edge);
        let top = cap.map_or(0, |(band, color)| {
            self.rounded(out, whole, (x, y, w, h), r, true, c4(color, 255));
            band
        });
        self.rounded(out, whole, (x, y + top, w, h - top), r, true, fill);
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
        query: &str,
    ) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let layout = self.menu_layout(fw, fh, rows.len(), first, anchor);
        let saved_metrics = self.metrics;
        let saved_cells = (self.cell_w, self.cell_h);
        self.metrics = Metrics::new(
            15.0 * self.dpi_scale * self.system_text_scale,
            self.ui_cell_h(),
        );
        self.cell_w = self.ui_cell_w();
        self.cell_h = self.metrics.line_height;
        let (x, y, w, h) = layout.card;
        let accent = self.focus_color((0x58, 0xa6, 0xff));
        let inset = (12.0 * self.dpi_scale).round() as i32;
        let fill = c4(self.palette_fill((0x16, 0x1b, 0x22)), 255);
        self.card(out, whole, (x, y, w, h), fill, None);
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
                    c4(self.muted_color((0x8b, 0x94, 0x9e)), 255),
                );
            }
        }
        let icons = rows.iter().any(|r| r.icon.is_some());
        for &(idx, rect @ (rx, ry, rw, rh)) in &layout.rows {
            // Phase 4a: a divider is a hairline, never a selected row.
            if rows[idx].separator {
                push_rect(
                    out,
                    layout.card,
                    rx + inset,
                    ry + rh / 2,
                    (rw - inset * 2).max(0),
                    1,
                    c4(self.edge_color((0x3d, 0x44, 0x4d)), 255),
                );
                continue;
            }
            let picked = idx == sel;
            if picked {
                let fill = c4(self.palette_sel_fill((0x21, 0x36, 0x50)), 255);
                self.rounded(
                    out,
                    layout.card,
                    (rx, ry, rw, rh),
                    self.card_r() / 2,
                    true,
                    fill,
                );
                let bar_x = if crate::lang::rtl() { rx + rw - 3 } else { rx };
                push_rect(
                    out,
                    layout.card,
                    bar_x,
                    ry + rh / 4,
                    3,
                    rh / 2,
                    c4(accent, 255),
                );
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
            // Phase 4b: the destructive ink clears 4.5:1 on the menu
            // surface in every theme (a11y::ensure_contrast moves it).
            let ground = self.palette_fill((0x16, 0x1b, 0x22));
            let normal = if rows[idx].destructive {
                crate::a11y::ensure_contrast((0xf8, 0x51, 0x49), ground, 4.5)
            } else {
                self.chrome_fg_or((0xc9, 0xd1, 0xd9))
            };
            let seg = [Seg {
                text: label,
                fg: if picked {
                    self.palette_sel_text((0xf0, 0xf6, 0xfc))
                } else {
                    normal
                },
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
        self.metrics = saved_metrics;
        (self.cell_w, self.cell_h) = saved_cells;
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
        push_rect(out, whole, 0, 0, fw as i32, fh as i32, c4((0, 0, 0), 120));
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
        let accent = self.focus_color((0x58, 0xa6, 0xff));
        let fill = c4(self.palette_fill((0x16, 0x1b, 0x22)), 255);
        self.card(out, whole, (x, y, w, h), fill, None);
        let (tx, ty, twidth, th) = layout.title;
        for i in (0..crate::PALETTE_TABS.len()).filter(|_| tab.is_some()) {
            let rect @ (x, y, w, h) = layout.tab(i);
            let on = tab == Some(i);
            let fg = if on {
                let fill = c4(self.palette_sel_fill((0x21, 0x36, 0x50)), 255);
                let pill = (x + 2, y + 2, w - 4, h - 4);
                self.rounded(out, layout.card, pill, self.card_r() / 2, true, fill);
                self.palette_sel_text((0xf0, 0xf6, 0xfc))
            } else {
                self.muted_color((0x9a, 0xa6, 0xb5))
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
                fg: self.chrome_fg_or((0xe6, 0xed, 0xf3)),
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
        if tab.is_none() && w > (600.0 * self.dpi_scale) as i32 {
            let keys = [Seg::plain(
                "Ctrl + Shift + P",
                self.muted_color((0x8b, 0x94, 0x9e)),
            )];
            let kw = self.measure(&keys, false).ceil() as i32;
            self.draw_run(
                &keys,
                false,
                out,
                layout.title,
                crate::lang::trail_x(tx, twidth, 0, kw) as f32,
                ty + (th - self.cell_h as i32) / 2,
                1.0,
            );
        }
        let (qx, qy, qw, qh) = layout.query;
        push_rect(
            out,
            layout.card,
            qx,
            qy,
            qw,
            qh,
            c4(self.window_fill((0x0d, 0x11, 0x17)), 255),
        );
        push_rect(out, layout.card, qx, qy + qh - 2, qw, 2, c4(accent, 255));
        let query_text = if query.is_empty() {
            match tab {
                None | Some(0) => {
                    crate::lang::tr("ابحث عن أمر أو طرفية…", "Search for a command or shell…")
                }
                _ => crate::lang::tr("بحث…", "Search…"),
            }
            .to_string()
        } else {
            format!("{query}│")
        };
        let query_text = self.guard_label(&query_text, (qw - inset * 2).max(0) as f32);
        let query_seg = [Seg::plain(
            query_text,
            if query.is_empty() {
                self.muted_color((0x8b, 0x94, 0x9e))
            } else {
                self.card_ink()
            },
        )];
        let query_w = self.measure(&query_seg, true).ceil() as i32;
        self.draw_run(
            &query_seg,
            true,
            out,
            layout.query,
            crate::lang::lead_x(qx, qw, inset, query_w) as f32,
            qy + (qh - self.cell_h as i32) / 2,
            1.0,
        );
        let icons = rows.iter().any(|r| r.icon.is_some());
        for &(idx, rect @ (rx, ry, rw, rh)) in &layout.rows {
            let picked = idx == sel;
            if picked {
                let fill = c4(self.palette_sel_fill((0x21, 0x36, 0x50)), 255);
                self.rounded(
                    out,
                    layout.card,
                    (rx, ry + 1, rw, rh - 2),
                    self.card_r() / 2,
                    true,
                    fill,
                );
                let bar = crate::lang::lead_x(rx, rw, 0, 3);
                push_rect(
                    out,
                    layout.card,
                    bar,
                    ry + rh / 4,
                    3,
                    rh / 2,
                    c4(accent, 255),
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
                    self.palette_sel_text((0xf0, 0xf6, 0xfc))
                } else {
                    self.chrome_fg_or((0xad, 0xb7, 0xc3))
                },
                style: if picked { ST_BOLD } else { 0 },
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
            palette_hint(rows.len())
        };
        let hint = self.guard_label(&hint, (layout.footer.2 - inset * 2).max(0) as f32);
        // In the interface's own direction, so each key sits before what it
        // does: an Arabic line forced left to right read "تشغيل Esc إغلاق".
        let hint = [Seg::plain(hint, self.muted_color((0x9a, 0xa6, 0xb5)))];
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
                                style: 0,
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
                style: 0,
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
        push_rect(out, whole, 0, 0, fw as i32, fh as i32, c4((0, 0, 0), 130));
        const MAX: usize = 9;
        let shown = names.len().min(MAX);
        let w = ((self.cell_w * 70.0) as i32).min(fw as i32 - 60);
        let rh = (self.cell_h * 2.0 + 10.0) as i32;
        let h = rh * shown as i32 + (self.cell_h * 3.5) as i32 + 20;
        let x = (fw as i32 - w) / 2;
        let y = self.tab_bar_h() as i32 + (fh as i32 - h) / 6;
        let (fill, cap) = (
            c4(self.surface((0x1c, 0x21, 0x28)), 250),
            self.focus_color((0x2e, 0xa0, 0x43)),
        );
        self.card(out, whole, (x, y, w, h), fill, Some((2, cap)));

        let title = [Seg::plain(
            crate::lang::tr("شكل الموجِّه — معاينة حيّة", "Prompt style — live preview"),
            self.card_ink(),
        )];
        self.draw_run(&title, true, out, whole, (x + 14) as f32, y + 8, 1.0);

        let first = sel
            .saturating_sub(MAX - 1)
            .min(names.len().saturating_sub(shown));
        for i in 0..shown {
            let idx = first + i;
            let ry = y + (self.cell_h * 2.2) as i32 + rh * i as i32;
            if idx == sel {
                let fill = c4(self.palette_sel_fill((0x2c, 0x3a, 0x33)), 255);
                self.rounded(
                    out,
                    whole,
                    (x + 6, ry - 4, w - 12, rh),
                    self.card_r() / 2,
                    true,
                    fill,
                );
            }
            let name_fg = if idx == sel {
                self.palette_sel_text(self.card_ink())
            } else {
                self.muted_color((0x8a, 0x94, 0xa3))
            };
            let n = [Seg {
                text: names[idx].clone(),
                fg: name_fg,
                style: ST_BOLD,
            }];
            self.draw_run(&n, false, out, whole, (x + 14) as f32, ry, 1.0);
            match &previews[idx] {
                Some(bytes) => {
                    // oh-my-posh's own bytes, through our own renderer: the
                    // preview and the real prompt cannot disagree
                    let segs = self.ansi_segments(bytes, self.card_ink());
                    self.draw_run(
                        &segs,
                        false,
                        out,
                        whole,
                        (x + 24) as f32,
                        ry + self.cell_h as i32,
                        1.0,
                    );
                }
                None => {
                    let m = [Seg::plain(
                        crate::lang::tr("(تعذّر التصيير)", "(could not render)"),
                        self.muted_color((0x9a, 0xa4, 0xb2)),
                    )];
                    self.draw_run(
                        &m,
                        true,
                        out,
                        whole,
                        (x + 24) as f32,
                        ry + self.cell_h as i32,
                        1.0,
                    );
                }
            }
        }
        let hint = [Seg::plain(
            crate::lang::tr(
                "Enter تطبيق · ↑↓ تنقّل · Esc إغلاق",
                "Enter apply · ↑↓ move · Esc close",
            ),
            self.muted_color((0x9a, 0xa4, 0xb2)),
        )];
        self.draw_run(
            &hint,
            true,
            out,
            whole,
            (x + 14) as f32,
            y + h - self.cell_h as i32 - 8,
            1.0,
        );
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
        let (x, y, w, h) = layout.card;
        push_rect(out, whole, 0, 0, fw as i32, fh as i32, c4((0, 0, 0), 165));
        let (fill, cap) = (
            c4(self.surface((0x1c, 0x21, 0x28)), 255),
            self.accent_color((0xf2, 0xcc, 0x60)),
        );
        self.card(out, whole, (x, y, w, h), fill, Some((3, cap)));
        let inner = layout.text;
        let note = if can_keep {
            keep_note()
        } else {
            crate::lang::tr(
                "الإغلاق سيوقف الأوامر الجارية.",
                "Closing stops the running commands.",
            )
        };
        for (text, row, bold) in [(msg, 0, true), (note, 1, false)] {
            if row == 1 && inner.3 < (self.cell_h * 2.0).ceil() as i32 + 8 {
                continue;
            }
            let text = self.guard_label(text, inner.2 as f32);
            let seg = [Seg {
                text,
                fg: self.card_ink(),
                style: if bold { ST_BOLD } else { 0 },
            }];
            let tw = self.measure(&seg, true);
            self.draw_run(
                &seg,
                true,
                out,
                inner,
                crate::lang::lead_x(x, w, 16, tw.ceil() as i32) as f32,
                y + 16 + row * (self.cell_h.ceil() as i32 + 8),
                1.0,
            );
        }
        let [run, close, keep] = keep_card_labels();
        let two = [
            crate::lang::tr("إغلاق · Enter", "Close · Enter").to_string(),
            crate::lang::tr("إبقاء · Esc", "Keep · Esc").to_string(),
        ];
        let [close, keep] = if can_keep { [close, keep] } else { two };
        for (rect, label, color) in [
            (layout.run, run, (0x1f, 0x6b, 0x3a)),
            (layout.close, close, (0x9e, 0x32, 0x32)),
            (layout.keep, keep, (0x30, 0x40, 0x50)),
        ] {
            if rect.2 == 0 {
                continue;
            }
            let label = label.as_str();
            let (bx, by, bw, bh) = rect;
            push_rect(out, whole, bx, by, bw, bh, c4(color, 255));
            let label = self.guard_label(label, (bw - 12).max(1) as f32);
            let seg = [Seg::plain(label, (0xee, 0xfb, 0xfa))];
            let tw = self.measure(&seg, true);
            self.draw_run(
                &seg,
                true,
                out,
                rect,
                bx as f32 + (bw as f32 - tw) / 2.0,
                by + (bh - self.cell_h.ceil() as i32) / 2,
                1.0,
            );
        }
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
        let room = (fw as i32 - 32).max(1);
        let w = (self.ui_cell_w() * 58.0).round() as i32;
        let w = w.max(320).min(room);
        let bh = (self.ui_cell_h().ceil() as i32 + 20).max(44);
        let h = (self.ui_cell_h() * 4.0 + 80.0).round() as i32;
        if can_keep {
            let labels = keep_card_labels();
            // measured bold, as `guard_label` measures before it cuts
            let widest = labels.iter().map(|l| {
                self.ui_width(&[Seg {
                    text: l.clone(),
                    fg: (0, 0, 0),
                    style: ST_BOLD,
                }])
            });
            let widest = widest.max().unwrap_or(0) + 24;
            let note = self.segment_width(&[keep_note()]) + 32;
            let w = w.max(widest * 3 + 56).max(note).min(room);
            let row = widest * 3 + 56 <= w;
            let extra = if row { 0 } else { 2 * (bh + 8) };
            let h = (h + extra).min((fh as i32 - 32).max(1));
            let (x, y) = ((fw as i32 - w) / 2, (fh as i32 - h) / 2);
            let bottom = y + h - bh - 16;
            let button = |i: i32| {
                if row {
                    let bw = (w - 56) / 3;
                    (x + 16 + i * (bw + 12), bottom, bw, bh)
                } else {
                    (x + 16, bottom - (2 - i) * (bh + 8), w - 32, bh)
                }
            };
            return CloseGuardLayout {
                card: (x, y, w, h),
                text: (
                    x + 16,
                    y + 16,
                    (w - 32).max(1),
                    (h - extra - bh - 48).max(0),
                ),
                run: button(0),
                close: button(1),
                keep: button(2),
            };
        }
        let h = h.min((fh as i32 - 32).max(1));
        let (x, y) = ((fw as i32 - w) / 2, (fh as i32 - h) / 2);
        let bw = (w - 44) / 2;
        CloseGuardLayout {
            run: (0, 0, 0, 0),
            card: (x, y, w, h),
            text: (x + 16, y + 16, (w - 32).max(1), (h - bh - 48).max(0)),
            close: (x + 16, y + h - bh - 16, bw, bh),
            keep: (x + w - bw - 16, y + h - bh - 16, bw, bh),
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
        let pad = 16;
        let row_h = self.cell_h.ceil() as i32;
        let w = (self.cell_w * 62.0) as i32;
        let w = w.min(fw - 2 * pad);
        let button_h = self.card_button_h();
        let max_rows = ((fh - 4 * pad - button_h) / row_h - 1).max(0) as usize;
        if w <= 2 * pad || max_rows == 0 {
            return;
        }
        let inner_w = w - 2 * pad;
        let rows = self.wrap_error_detail(detail, inner_w as f32);
        let shown = rows.len().min(max_rows) as i32 + 1;
        let h = 2 * pad + shown * row_h + 6 + button_h;
        let (x, y) = ((fw - w) / 2, (fh - h) / 2);
        let whole = (0, 0, fw, fh);
        let clip = (x + pad, y + pad, inner_w, h - 2 * pad);
        push_rect(out, whole, 0, 0, fw, fh, c4((0, 0, 0), 150));
        let err_stripe = self.focus_color((0xcf, 0x22, 0x2e));
        let fill = c4(self.surface((0x1c, 0x21, 0x28)), 255);
        self.card(out, whole, (x, y, w, h), fill, Some((3, err_stripe)));
        let row_fg = self.accent_color((0xf2, 0xcc, 0x60));

        let keys = crate::lang::tr("Enter أو Esc للإغلاق", "Enter or Esc closes");
        let lines = std::iter::once(Seg {
            text: title.into(),
            fg: self.card_ink(),
            style: ST_BOLD,
        })
        .chain(
            rows.iter()
                .take(max_rows)
                .map(move |row| Seg::plain(*row, row_fg)),
        );
        for (i, seg) in lines.enumerate() {
            let seg = [seg];
            let tw = self.measure(&seg, true).ceil() as i32;
            let left = crate::lang::lead_x(x, w, pad, tw);
            self.draw_run(
                &seg,
                true,
                out,
                clip,
                left as f32,
                clip.1 + i as i32 * row_h,
                1.0,
            );
        }
        let keys_w = self.card_buttons_w(keys).min(inner_w);
        let left = crate::lang::lead_x(x, w, pad, keys_w);
        let keys_y = clip.1 + shown * row_h + 6;
        self.draw_card_buttons(out, clip, keys, (left, keys_y), inner_w);
    }

    /// A single line at the bottom of the window. A parse error uses the
    /// amber bar and stays; a "later" notice uses the blue bar and expires.
    /// The bar does not dim the terminal.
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
        let margin = 10;
        let row_h = self.cell_h.ceil() as i32;
        let h = row_h + 8;
        let w = fw - margin * 2;
        let x = margin;
        let y = (fh - h - margin).max(0);
        let whole = (0, 0, fw, fh);
        let bg = if error {
            (0x3a, 0x2a, 0x12)
        } else {
            (0x1a, 0x27, 0x33)
        };
        let accent = if error {
            (0xe0, 0xa0, 0x40)
        } else {
            (0x3d, 0x8f, 0xd1)
        };
        push_rect(out, whole, x, y, w, h, c4(bg, 255));
        push_rect(out, whole, x, y, 3, h, c4(accent, 255));
        let seg = [Seg::plain(text, (0xe6, 0xed, 0xf3))];
        let tw = self.measure(&seg, true).ceil() as i32;
        let left = crate::lang::lead_x(x, w, 12, tw);
        let fit = self.squeeze(&seg, w - 24);
        let left = left.max(x + 12);
        self.draw_run(&seg, true, out, (x, y, w, h), left as f32, y + 4, fit);
    }

    /// A link card. `may_open` is the confirm card (mint bar, Enter opens).
    /// A refusal is the red bar, and Enter only dismisses it.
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
        push_rect(out, whole, 0, 0, fw as i32, fh as i32, c4((0, 0, 0), 150));
        let w = ((self.cell_w * 62.0) as i32).min(fw as i32 - 80);
        let pad = 18;
        // Host on its own line. A second line is the path/query only.
        let (host_line, rest_line) = match target.split_once('\n') {
            Some((host, rest)) => (host, Some(rest)),
            None => (target, None),
        };
        let extra = if rest_line.is_some() { 1.0 } else { 0.0 };
        let h = (self.cell_h * (3.0 + extra)) as i32 + self.card_button_h() + pad * 2 + 16;
        let x = (fw as i32 - w) / 2;
        let y = self.tab_bar_h() as i32 + (fh as i32 - h) / 3;
        let accent = if self.high_contrast {
            if may_open {
                self.chrome.accent
            } else {
                self.chrome.focus
            }
        } else if may_open {
            (0x58, 0xd1, 0xc0)
        } else {
            (0xcf, 0x22, 0x2e)
        };
        let fill = c4(self.surface((0x1c, 0x21, 0x28)), 255);
        self.card(out, whole, (x, y, w, h), fill, Some((3, accent)));
        let prefix = crate::link::card_title_prefix(may_open);
        let title = [Seg {
            text: format!("{prefix} — {reason}"),
            fg: self.card_ink(),
            style: ST_BOLD,
        }];
        self.draw_run(&title, true, out, whole, (x + pad) as f32, y + pad, 1.0);
        // Wider than the card: drop characters from the left so the
        // registrable suffix stays visible. Refuse cards are unchanged.
        let host_color = self.accent_color((0xf2, 0xcc, 0x60));
        let inner = (w - pad * 2 - 2).max(8) as f32;
        let host_draw = if may_open {
            self.elide_left(host_line, inner, host_color)
        } else {
            host_line.to_string()
        };
        let dest = [Seg::plain(host_draw, host_color)];
        self.draw_run(
            &dest,
            false,
            out,
            whole,
            (x + pad) as f32,
            y + pad + self.cell_h as i32,
            1.0,
        );
        let keys_at = if let Some(rest) = rest_line {
            let path = [Seg::plain(
                rest.to_string(),
                self.chrome_fg_or((0xc5, 0xcd, 0xd6)),
            )];
            self.draw_run(
                &path,
                false,
                out,
                whole,
                (x + pad) as f32,
                y + pad + (self.cell_h * 2.0) as i32,
                1.0,
            );
            3.0
        } else {
            2.0
        };
        let (ar, en) = crate::link::card_key_lines(may_open);
        // Both keys close a refused link, so it has one button.
        let keys = match ar.split_once('·') {
            Some((enter, _)) if !may_open => enter,
            _ => ar,
        };
        let keys_y = y + pad + (self.cell_h * keys_at) as i32 + 8;
        self.draw_card_buttons(out, whole, keys, (x + pad, keys_y), w - pad * 2);
        if en.is_empty() {
            return;
        }
        let keys_en = [Seg::plain(
            en.to_string(),
            self.muted_color((0x9a, 0xa4, 0xb2)),
        )];
        self.draw_run(
            &keys_en,
            true,
            out,
            whole,
            (x + pad) as f32,
            keys_y + self.card_button_h() + 6,
            1.0,
        );
    }

    /// Keep the end of `text` when it is wider than `max_w`. Stable for a
    /// given width, so the shaped-run cache hits on the next frame.
    fn elide_left(&mut self, text: &str, max_w: f32, fg: (u8, u8, u8)) -> String {
        let fits = |r: &mut Self, s: &str| {
            let seg = [Seg::plain(s, fg)];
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
        self.cell_h.ceil() as i32 + 12
    }

    /// The width of `hint` drawn as buttons.
    fn card_buttons_w(&mut self, hint: &str) -> i32 {
        let labels: Vec<_> = hint.split('·').map(str::trim).collect();
        let gaps = CARD_BUTTON_GAP * (labels.len() as i32 - 1);
        labels.iter().fold(gaps, |w, label| {
            let seg = [Seg::plain(*label, self.fg)];
            w + self.measure(&seg, true).ceil() as i32 + CARD_BUTTON_PAD * 2
        })
    }

    /// A card's key hint ("Enter confirm · Esc cancel") as one button per
    /// key, from `x` over at most `room` pixels. The key stays in the label,
    /// so one string in each language serves the keyboard and the mouse. A
    /// row too wide for the card is squeezed, never cut.
    fn draw_card_buttons(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        hint: &str,
        (x, y): (i32, i32),
        room: i32,
    ) {
        let scale = (room.max(1) as f32 / self.card_buttons_w(hint).max(1) as f32).min(1.0);
        let px = |v: f32| (v * scale) as i32;
        let h = self.card_button_h();
        let mut left = x;
        for (i, label) in hint.split('·').map(str::trim).enumerate() {
            let seg = [Seg::plain(label, (0xee, 0xfb, 0xfa))];
            let w = px(self.measure(&seg, true).ceil() + (CARD_BUTTON_PAD * 2) as f32);
            let fill = match (i, self.card_hover == Some(i)) {
                (0, false) => (0x1f, 0x5f, 0x58),
                (0, true) => (0x28, 0x74, 0x6b),
                (_, false) => (0x30, 0x40, 0x50),
                (_, true) => (0x3f, 0x54, 0x69),
            };
            let r = self.card_r() / 2;
            self.rounded(out, clip, (left, y, w, h), r, true, c4(fill, 255));
            self.draw_run(
                &seg,
                true,
                out,
                clip,
                (left + px(CARD_BUTTON_PAD as f32)) as f32,
                y + (h - self.cell_h.ceil() as i32) / 2,
                scale,
            );
            self.card_buttons.push((left, y, w, h));
            left += w + px(CARD_BUTTON_GAP as f32);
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
        // heavier dim than the close guard: this card lands on top of whatever
        // the user was reading, and a thin strip over dense text reads as a
        // rendering glitch rather than a question
        push_rect(out, whole, 0, 0, fw as i32, fh as i32, c4((0, 0, 0), 165));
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
        let title = [Seg {
            text: card.heading.unwrap_or(&paste_title).to_string(),
            fg: self.card_ink(),
            style: ST_BOLD,
        }];
        let why = [Seg::plain(
            card.reason,
            self.accent_color((0xf2, 0xcc, 0x60)),
        )];
        let keys = card.hint.unwrap_or(crate::lang::tr(
            "Enter تأكيد   ·   Esc إلغاء",
            "Enter confirm   ·   Esc cancel",
        ));
        let pad = 18;
        // The card is as wide as its longest sentence, which depends on the
        // language; a window too narrow for that squeezes the line instead
        // of cutting it, because this text is a warning.
        let widest = [&title, &why]
            .map(|line| self.measure(line, true).ceil() as i32)
            .into_iter()
            .fold(self.card_buttons_w(keys), i32::max);
        let w = ((self.cell_w * 62.0) as i32)
            .max(widest + pad * 2)
            .min(fw as i32 - 80);
        let [title_fit, why_fit] = [&title, &why].map(|line| self.squeeze(line, w - pad * 2));
        let rows = card.preview.len().max(1);
        let h = (self.cell_h * (2 + rows) as f32) as i32 + self.card_button_h() + pad * 2 + 10;
        let x = (fw as i32 - w) / 2;
        let y = self.tab_bar_h() as i32 + ((fh as i32 - h) / 3).max(0);
        let fill = c4(self.surface((0x1c, 0x21, 0x28)), 255);
        let warn = self.accent_color((0xf2, 0xcc, 0x60));
        self.card(out, whole, (x, y, w, h), fill, Some((3, warn)));

        self.draw_run(
            &title,
            true,
            out,
            whole,
            (x + pad) as f32,
            y + pad,
            title_fit,
        );
        self.draw_run(
            &why,
            true,
            out,
            whole,
            (x + pad) as f32,
            y + pad + self.cell_h as i32,
            why_fit,
        );
        for (i, line) in card.preview.iter().enumerate() {
            let shown = [Seg::plain(
                line.clone(),
                self.chrome_fg_or((0xc5, 0xcd, 0xd6)),
            )];
            self.draw_run(
                &shown,
                true,
                out,
                whole,
                (x + pad) as f32,
                y + pad + (self.cell_h * (2 + i) as f32) as i32,
                1.0,
            );
        }
        let keys_y = y + pad + (self.cell_h * (2 + rows) as f32) as i32 + 10;
        self.draw_card_buttons(out, whole, keys, (x + pad, keys_y), w - pad * 2);
    }

    /// Window-level chrome: tab bar, search bar, Claude badge.
    /// The argument count is the frame's inputs; folding them into a struct
    /// would touch every caller for one badge.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_chrome(
        &mut self,
        out: &mut Vec<Vertex>,
        width: usize,
        height: usize,
        tabs: &[TabInfo],
        bar_text: Option<&str>,
        claude: bool,
        elevated_label: Option<&str>,
    ) {
        let oy = self.tab_bar_h().round() as i32;
        let whole: Rect = (0, 0, width as i32, height as i32);
        // Phase 4f: the nav pair's visibility follows the tabs on screen.
        self.tab_count = tabs.len();

        // search bar (or the copy-mode hint), top-right below the tab bar;
        // it widens past 34 cells for a longer text
        if let Some(text) = bar_text {
            let segs = [Seg::plain(text.to_string(), self.chrome_fg())];
            let text_w = self.measure(&segs, true).ceil() as i32;
            let bar_w = ((self.cell_w * 34.0) as i32).max(text_w + 16);
            let bar_h = (self.cell_h + 10.0) as i32;
            let bx = width as i32 - bar_w - 10;
            let by = oy + 6;
            // Dark pages keep the original slate. A light page uses a
            // slightly darker paper so the bar is not a dark hole. High
            // Contrast takes the system card colour.
            let search_bg = self.surface(if crate::theme::title_bar_dark_for(self.bg) {
                (0x1c, 0x21, 0x28)
            } else {
                (
                    self.bg.0.saturating_sub(12),
                    self.bg.1.saturating_sub(12),
                    self.bg.2.saturating_sub(12),
                )
            });
            push_rect(out, whole, bx, by, bar_w, bar_h, c4(search_bg, 255));
            push_rect(
                out,
                whole,
                bx,
                by + bar_h - 2,
                bar_w,
                2,
                c4(
                    self.accent_color(search_line(self.bg)),
                    if crate::theme::title_bar_dark_for(self.bg) {
                        200
                    } else {
                        255
                    },
                ),
            ); // amber underline = search accent
            self.draw_run(&segs, true, out, whole, (bx + 8) as f32, by + 5, 1.0);
        }

        // the tab bar, drawn last (nothing may bleed into it); hidden bar =
        // no chrome at all, the content owns the full window
        if self.bar_hidden {
            return;
        }
        let bar_bg = self.window_fill(chrome_bar_bg(self.bg));
        let page_dark = crate::theme::title_bar_dark_for(self.bg);
        push_rect(out, whole, 0, 0, width as i32, oy, c4(bar_bg, 255));
        let hair = if self.high_contrast {
            self.chrome.title_text
        } else {
            self.fg
        };
        let hair_a = if self.high_contrast { 255 } else { 28 };
        push_rect(out, whole, 0, oy - 1, width as i32, 1, c4(hair, hair_a));
        // the group chip: which group's tabs these are. Blue, so it never
        // reads as a tab (tabs are the content background, or the bar's).
        // A click steps to the next group; the amber dot is a tab in
        // ANOTHER group waiting on you, which the bar cannot otherwise show.
        if let (Some((gx, gy, gw, gh)), Some((label, elsewhere))) =
            (self.group_chip_rect(), self.group_chip.clone())
        {
            let fill = c4(self.palette_sel_fill((0x1f, 0x3a, 0x5c)), 255);
            self.rounded(out, whole, (gx, gy, gw, gh), self.card_r(), true, fill);
            let fg = self.palette_sel_text((0xc9, 0xdc, 0xf2));
            let dot_room = if elsewhere { 14 } else { 0 };
            let mark = [Seg::plain("⇄", fg)];
            let mark_w = self.measure(&mark, false).ceil() as i32;
            let avail = (gw - 10 - mark_w - 8 - dot_room - 6) as f32;
            let text = self.fit_title(&label, fg, avail);
            let ty = (oy - self.cell_h.ceil() as i32) / 2;
            self.draw_run(&mark, false, out, whole, (gx + 10) as f32, ty, 1.0);
            self.draw_run(
                &[Seg::plain(text, fg)],
                true,
                out,
                (gx, gy, gw - dot_room, gh),
                (gx + 10 + mark_w + 8) as f32,
                ty,
                1.0,
            );
            if elsewhere {
                let d = 6;
                push_rect(
                    out,
                    whole,
                    gx + gw - 12,
                    (oy + 3) / 2 - d / 2,
                    d,
                    d,
                    c4(self.accent_color((0xf2, 0xcc, 0x60)), 255),
                );
            }
        }
        // widths follow the titles now (M26): a fixed 24 cells left "Admin"
        // swimming in three times its own width. Clamped at both ends so a
        // long path can't eat the bar and a short name stays clickable.
        let titles: Vec<_> = tabs.iter().map(|t| t.title.as_str()).collect();
        let active = tabs.iter().position(|t| t.active).unwrap_or(0);
        let mut tip: Option<(Rect, String)> = None;
        let shown = self.tab_rects(width, &titles, active);
        let hidden = tabs.len() - shown.len();
        for (i, x0, tw) in shown {
            let tab = &tabs[i];
            // The active tab takes the CONTENT background, so it reads as the
            // top of the pane below it rather than as a highlighted list row.
            // Inactive tabs recede into the bar instead of floating above it.
            let dim = |c: (u8, u8, u8), f: f32| {
                (
                    (c.0 as f32 * f) as u8,
                    (c.1 as f32 * f) as u8,
                    (c.2 as f32 * f) as u8,
                )
            };
            let (bg, fg): ((u8, u8, u8), (u8, u8, u8)) = if self.high_contrast {
                if tab.active {
                    (self.chrome.card, self.chrome.title_text)
                } else {
                    (self.chrome.tab_bar, self.chrome.muted)
                }
            } else if tab.active {
                (
                    (
                        self.bg.0.saturating_add(14),
                        self.bg.1.saturating_add(14),
                        self.bg.2.saturating_add(14),
                    ),
                    self.fg,
                )
            } else {
                (bar_bg, dim(self.fg, 0.75))
            };
            // tabs sit IN the bar rather than filling it: a gutter above
            // and a real gap between them, so they read as separate cards
            let gap = TAB_GAP.min(tw.saturating_sub(1));
            let tx = x0 + gap / 2;
            let tabw = tw - gap;
            let card = (tx, TAB_TOP, tabw, oy - TAB_TOP - 4);
            let r = self.card_r();
            let mut face = card;
            if tab.active && tabw >= 12 {
                // two pixels of accent that follow the curve, enough to mark
                // focus; the background match already does most of the work
                let accent = self.focus_color(if page_dark {
                    (0x2e, 0xa0, 0x43)
                } else {
                    crate::theme::bar_accent(crate::theme::BarAccent::Green, false)
                });
                self.rounded(out, whole, card, r, false, c4(accent, 255));
                face = (tx, TAB_TOP + 2, tabw, card.3 - 2);
            }
            self.rounded(out, whole, face, r, false, c4(bg, 255));
            if let Some(color) = tab.color.filter(|_| !self.high_contrast) {
                push_rect(
                    out,
                    whole,
                    tx + 4,
                    oy - 8,
                    (tabw - 8).max(0),
                    3,
                    c4(color, 255),
                );
            }
            let close_w = self.tab_close_size();
            let has_close = tabw >= close_w + 20;
            // The title gets the pixels between its start and the status
            // dot / close control, and is fitted by MEASURING the shaped
            // text. Counting cells (tw / cell_w minus a reserve) dropped the
            // last letter on real fonts — "Bayan" → "Baya", "Desktop" →
            // "Deskto" — because the tab's width and the glyphs' advances
            // came from different numbers.
            let has_dot = (tab.attention || tab.busy) && tw >= 28;
            let avail = title_avail(tabw, close_w, has_close, has_dot) as f32;
            let title = self.fit_title(&tab.title, fg, avail);
            if self.hover_tab == Some(i) && title != tab.title {
                tip = Some(((tx, TAB_TOP, tabw, oy - TAB_TOP), tab.title.clone()));
            }
            let segs = [Seg::plain(title, fg)];
            self.draw_run(
                &segs,
                true,
                out,
                (tx, TAB_TOP, tabw, oy - TAB_TOP),
                (tx + TITLE_LEFT) as f32,
                (oy - self.cell_h.ceil() as i32) / 2,
                1.0,
            );
            // close control: same glyph as the window caption close
            if has_close {
                let ch = (oy - TAB_TOP - 4).min(close_w + 4).max(close_w);
                let cx = tx + tabw - close_w - 4;
                let cy = TAB_TOP + ((oy - TAB_TOP - 4) - ch).max(0) / 2;
                let xseg = [Seg::plain(
                    "\u{ea76}",
                    if self.high_contrast {
                        self.chrome.title_text
                    } else {
                        dim(self.fg, 0.55)
                    },
                )];
                let gw = self.measure(&xseg, false);
                self.draw_run(
                    &xseg,
                    false,
                    out,
                    whole,
                    cx as f32 + (close_w as f32 - gw) / 2.0,
                    cy + (ch - self.cell_h.ceil() as i32) / 2,
                    1.0,
                );
            }
            // dots: amber attention (a Claude waiting on you) beats green busy
            let dot = if tab.attention {
                Some(self.accent_color(crate::theme::bar_accent(
                    crate::theme::BarAccent::Amber,
                    page_dark,
                )))
            } else if tab.busy {
                Some(self.focus_color(if page_dark {
                    (0x56, 0xd3, 0x64)
                } else {
                    crate::theme::bar_accent(crate::theme::BarAccent::Green, false)
                }))
            } else {
                None
            };
            if let Some(c) = dot.filter(|_| tw >= 28) {
                let d = 6;
                let dx = if has_close {
                    tx + tabw - close_w - 4 - 12
                } else {
                    tx + tabw - 14
                };
                push_rect(out, whole, dx, (oy + 3) / 2 - d / 2, d, d, c4(c, 255));
            }
            // progress: a 3px bar along the bottom edge, its track dimmed and
            // its fill at the reported percent (full-width dim = indeterminate)
            if let Some(p) = tab.progress.filter(|_| tw >= 28) {
                let (bx, bw, by, bh) = (tx + 6, tabw - 12, oy - 3, 3);
                let c = if p.state == crate::term::ProgressState::Paused {
                    self.ink_on_bar(
                        crate::theme::bar_accent(crate::theme::BarAccent::Amber, page_dark),
                        3.0,
                    )
                } else {
                    progress_color(p, !page_dark)
                };
                push_rect(out, whole, bx, by, bw, bh, c4(c, 70));
                let fill = match p.state {
                    crate::term::ProgressState::Indeterminate => bw,
                    _ => (bw as f32 * p.percent as f32 / 100.0).round() as i32,
                };
                let alpha = if p.state == crate::term::ProgressState::Indeterminate {
                    140
                } else {
                    255
                };
                push_rect(out, whole, bx, by, fill, bh, c4(c, alpha));
            }
        }

        // Phase C2: the insertion caret for an engaged tab reorder drag.
        if let Some(x) = self.drag_tab_x {
            let caret = self.accent_color(crate::theme::bar_accent(
                crate::theme::BarAccent::Amber,
                page_dark,
            ));
            push_rect(
                out,
                whole,
                x - 1,
                TAB_TOP,
                2,
                oy - TAB_TOP - 4,
                c4(caret, 255),
            );
        }

        // Phase C3a: outline the pane a swap drag would drop onto. Drawn here,
        // after the grid, so the border sits on top of the pane content.
        if let Some((x, y, w, h)) = self.pane_swap_rect {
            let c = c4(
                self.accent_color(crate::theme::bar_accent(
                    crate::theme::BarAccent::Amber,
                    page_dark,
                )),
                255,
            );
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

        // 4.6, not 4.5: the search stops on the threshold, and the light
        // bar otherwise lands on 4.501.
        let elevated_color = self.ink_on_bar(
            crate::theme::bar_accent(crate::theme::BarAccent::Amber, page_dark),
            4.6,
        );
        let elevated_w = elevated_label
            .map(|text| {
                let segs = [Seg::plain(text, elevated_color)];
                self.measure(&segs, false).ceil() as i32 + 16
            })
            .unwrap_or(0);
        let end = self
            .tab_rects(width, &titles, active)
            .last()
            .map_or(0, |r| r.1 + r.2);
        self.shell_menu_end = end;
        let end = self.tab_controls(width)[3].0 + self.tab_controls(width)[3].2;
        if claude {
            let label = [Seg::plain(
                "● Claude",
                self.accent_color(crate::theme::bar_accent(
                    crate::theme::BarAccent::Green,
                    page_dark,
                )),
            )];
            let tw = self.measure(&label, false);
            let x = self.controls_left(width) - tw.ceil() as i32 - 18 - elevated_w;
            if x >= end + 12 {
                self.draw_run(
                    &label,
                    false,
                    out,
                    whole,
                    x as f32,
                    (oy - self.cell_h.ceil() as i32) / 2,
                    1.0,
                );
            }
        }
        if let Some(text) = elevated_label {
            let label = [Seg::plain(text, elevated_color)];
            let tw = self.measure(&label, false);
            let x = self.controls_left(width) - tw.ceil() as i32 - 12;
            if x >= end + 12 {
                self.draw_run(
                    &label,
                    false,
                    out,
                    whole,
                    x as f32,
                    (oy - self.cell_h.ceil() as i32) / 2,
                    1.0,
                );
            }
        }

        // the tab strip runs left to right in every language
        let nav_glyphs = ["\u{eab5}", "\u{eab6}", "\u{ea60}", "\u{eab4}"];
        for (i, (rect, glyph)) in self.tab_controls(width).iter().zip(nav_glyphs).enumerate() {
            let (bx, by, bw, bh) = *rect;
            // Phase 4f: the hidden nav pair draws nothing; its space is
            // reclaimed by the tab strip.
            if bw == 0 || bh == 0 {
                continue;
            }
            push_rect(out, whole, bx, by, bw, bh, c4(bar_bg, 255));
            // Phase 4f: dim (not hide) at the first/last tab — the pair
            // still reads as navigation, and chrome::tab_control no-ops.
            let at_end = (i == 0 && active == 0) || (i == 1 && active + 1 >= tabs.len());
            let ink = if at_end {
                self.muted_color((0x6e, 0x76, 0x81))
            } else {
                self.chrome_fg()
            };
            let seg = [Seg::plain(glyph, ink)];
            let gw = self.measure(&seg, false);
            self.draw_run(
                &seg,
                false,
                out,
                whole,
                bx as f32 + (bw as f32 - gw) / 2.0,
                by + bh / 2 - self.cell_h as i32 / 2,
                1.0,
            );
        }

        // window controls, drawn by us because the OS title bar is gone
        // (M24): minimise, maximise/restore, close — close hovers red, the
        // one convention nobody should have to learn.
        for (i, (rect, glyph)) in self
            .window_buttons(width)
            .iter()
            .zip(["\u{eaba}", "\u{eab9}", "\u{eab8}"])
            .enumerate()
        {
            let (bx, by, bw, bh) = *rect;
            let close = i == 2;
            if self.hover_caption == Some(i) {
                let tint = if self.high_contrast {
                    if close {
                        self.chrome.focus
                    } else {
                        self.chrome.card
                    }
                } else {
                    caption_hover(self.bg, close)
                };
                push_rect(out, whole, bx, by, bw, bh, c4(tint, 255));
            }
            let seg = [Seg::plain(
                glyph,
                if self.high_contrast {
                    if self.hover_caption == Some(2) && close {
                        self.chrome.selection_text
                    } else {
                        self.chrome.title_text
                    }
                } else {
                    caption_glyph(self.fg, self.hover_caption == Some(2) && close)
                },
            )];
            let gw = self.measure(&seg, false);
            self.draw_run(
                &seg,
                false,
                out,
                whole,
                bx as f32 + (bw as f32 - gw) / 2.0,
                by + bh / 2 - self.cell_h as i32 / 2,
                1.0,
            );
        }

        // The list of every tab. When some do not fit it says how many are
        // out of sight, in the accent colour, instead of dropping them.
        let (sx, sy, sw, sh) = self.tabs_button_rect(width);
        if self.hover_tabs_button {
            push_rect(
                out,
                whole,
                sx,
                sy,
                sw,
                sh,
                c4(
                    if self.high_contrast {
                        self.chrome.card
                    } else {
                        caption_hover(self.bg, false)
                    },
                    255,
                ),
            );
        }
        let seg = [if hidden == 0 {
            Seg::plain("\u{eb17}", self.chrome_fg_or(caption_glyph(self.fg, false)))
        } else {
            Seg {
                text: hidden_tabs_badge(hidden),
                fg: self.accent_color((0xf2, 0xcc, 0x60)),
                style: ST_BOLD,
            }
        }];
        let gw = self.measure(&seg, false);
        self.draw_run(
            &seg,
            false,
            out,
            whole,
            sx as f32 + (sw as f32 - gw) / 2.0,
            sy + (sh - self.cell_h.ceil() as i32) / 2,
            1.0,
        );

        let (bx, by, bw, bh) = self.side_button_rect();
        if self.hover_side_button || self.side_open {
            let fill = if self.high_contrast {
                self.chrome.card
            } else {
                caption_hover(self.bg, false)
            };
            self.rounded(
                out,
                whole,
                (bx, by + 3, bw, bh - 6),
                self.card_r() / 2,
                true,
                c4(fill, 255),
            );
        }
        let seg = [Seg::plain(
            crate::menu::SIDEBAR.to_string(),
            self.chrome_fg_or(caption_glyph(self.fg, false)),
        )];
        let gw = self.measure(&seg, false);
        self.draw_run(
            &seg,
            false,
            out,
            whole,
            bx as f32 + (bw as f32 - gw) / 2.0,
            by + (bh - self.cell_h.ceil() as i32) / 2,
            1.0,
        );

        // the settings gear sits left of the window controls — discoverable
        // and layout-proof (a shortcut fights an Arabic layout)
        let (bx, by, bw, bh) = self.settings_button_rect(width);
        if self.hover_gear {
            push_rect(
                out,
                whole,
                bx,
                by,
                bw,
                bh,
                c4(
                    if self.high_contrast {
                        self.chrome.card
                    } else {
                        caption_hover(self.bg, false)
                    },
                    255,
                ),
            );
        }
        let seg = [Seg::plain(
            "\u{eaf8}",
            self.chrome_fg_or(caption_glyph(self.fg, false)),
        )];
        let gw = self.measure(&seg, false);
        self.draw_run(
            &seg,
            false,
            out,
            whole,
            bx as f32 + (bw as f32 - gw) / 2.0,
            by + (bh - self.cell_h.ceil() as i32) / 2,
            1.0,
        );
    }

    /// Width of one caption button. Windows uses 46dip; match it so the
    /// controls feel native even though we draw them.
    pub fn caption_btn_w(&self) -> i32 {
        (self.ui_cell_w() * 3.2).max(46.0 * self.dpi_scale) as i32
    }

    /// Previous tab, next tab, new tab, and shell menu; reserve before layout.
    /// Phase 4f: with one tab the prev/next pair is hidden and its space is
    /// RECLAIMED (the new-tab button slides right); with more tabs they
    /// show, dimmed at the first/last tab. `tab_count` is stamped by
    /// draw_chrome each frame, so hits and drawing agree.
    pub fn tab_controls(&self, width: usize) -> [Rect; 4] {
        // The session-file button sits between these controls and the gear.
        let (session_x, _, bw, _) = self.tabs_button_rect(width);
        let h = self.tab_bar_h().round() as i32;
        let mut controls = [(0, 0, 0, 0); 4];
        controls[2] = (session_x - 2 * bw, 0, bw, h);
        controls[3] = (session_x - bw, 0, bw, h);
        if self.tab_count > 1 {
            controls[0] = (session_x - 4 * bw, 0, bw, h);
            controls[1] = (session_x - 3 * bw, 0, bw, h);
        }
        let leftmost = self.controls_left(width);
        controls[3].0 = (self.shell_menu_end.max(self.tabs_x0()) + 4).min((leftmost - bw).max(0));
        controls
    }

    /// The left edge of the visible control block: prev when the nav pair
    /// shows, else the new-tab button. The tab strip and the bar badges
    /// reserve up to this edge.
    fn controls_left(&self, width: usize) -> i32 {
        let (session_x, _, bw, _) = self.tabs_button_rect(width);
        if self.tab_count > 1 {
            session_x - 4 * bw
        } else {
            session_x - 2 * bw
        }
    }

    pub fn tab_control_hit(&self, width: usize, px: f64, py: f64) -> Option<usize> {
        if self.bar_hidden {
            return None;
        }
        crate::chrome::rect_at(&self.tab_controls(width), px, py)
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
        if self.title_fit.len() >= 64 {
            self.title_fit.clear();
        }
        self.title_fit.insert(key, fitted.clone());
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
        let tip_fg = self.card_ink();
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
        let (fill, r) = (c4(self.surface((0x1c, 0x21, 0x28)), 255), self.card_r() / 2);
        let edge = c4(self.edge_color((0x3d, 0x44, 0x4d)), 255);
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
            let x = self
                .cell_geometry
                .get(&(pane, row, col))
                .and_then(|g| g.first().map(|b| b.0))
                .unwrap_or(pane.0 + (col as f32 * self.cell_w).round() as i32);
            let y = pane.1 + (row as f32 * self.cell_h).round() as i32;
            // Dark letters on a filled chip, so a label stands out from the
            // text beside it. One that opens a link has the colour of links.
            let ink = self.surface((0x1c, 0x21, 0x28));
            let fill = if copies {
                self.card_ink()
            } else {
                self.accent_color(LINK_UNDER)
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

    /// Pixel size of the \u{00d7}-style close control on a tab.
    fn tab_close_size(&self) -> i32 {
        // UI/UX 5c: a 24x24 logical minimum hit target, DPI-scaled.
        (self.ui_cell_w() * 1.6).max(24.0 * self.dpi_scale) as i32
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
        let oy = self.tab_bar_h().round() as i32;
        let cw = self.tab_close_size();
        let mut out = Vec::new();
        for (i, x0, tw) in self.tab_rects(width, titles, active) {
            let gap = TAB_GAP.min(tw.saturating_sub(1));
            let tx = x0 + gap / 2;
            let tabw = tw - gap;
            // too narrow for a usable close control — keyboard ClosePane still works
            if tabw < cw + 20 {
                continue;
            }
            let ch = (oy - TAB_TOP - 4).min(cw + 4).max(cw);
            let cx = tx + tabw - cw - 4;
            let cy = TAB_TOP + ((oy - TAB_TOP - 4) - ch).max(0) / 2;
            out.push((i, (cx, cy, cw, ch)));
        }
        out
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
        let x0 = self.tabs_x0();
        let available =
            (self.controls_left(width) - self.settings_button_rect(width).2 - 8 - x0).max(0);
        if titles.is_empty() || available == 0 {
            return Vec::new();
        }
        let active = active.min(titles.len() - 1);
        let mut start = active;
        let mut used = self.tab_width(titles[active]).min(available);
        while start > 0 && used + self.tab_width(titles[start - 1]) <= available {
            start -= 1;
            used += self.tab_width(titles[start]);
        }
        let mut x = 0;
        let mut rects = Vec::new();
        for (i, title) in titles.iter().enumerate().skip(start) {
            let w = self.tab_width(title).min(available);
            if x + w > available {
                break;
            }
            rects.push((i, x0 + x, w));
            x += w;
        }
        rects
    }

    /// minimise, maximise, close — left to right, flush to the top-right.
    pub fn window_buttons(&self, width: usize) -> [Rect; 3] {
        let oy = self.tab_bar_h().round() as i32;
        let w = self.caption_btn_w();
        let right = width as i32;
        [
            (right - 3 * w, 0, w, oy),
            (right - 2 * w, 0, w, oy),
            (right - w, 0, w, oy),
        ]
    }

    /// The settings-gear button rect, left of the caption buttons.
    pub fn settings_button_rect(&self, width: usize) -> Rect {
        let oy = self.tab_bar_h().round() as i32;
        let bw = (self.ui_cell_w() * 3.0).max(28.0) as i32;
        (
            width as i32 - 3 * self.caption_btn_w() - bw - 4,
            3,
            bw,
            oy - 6,
        )
    }

    /// The all-tabs button, immediately left of the settings gear.
    pub fn tabs_button_rect(&self, width: usize) -> Rect {
        let (gx, _, bw, _) = self.settings_button_rect(width);
        (gx - bw - 4, 3, bw, self.tab_bar_h().round() as i32 - 6)
    }

    /// The all-tabs button, hidden together with the tab bar.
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
        assert_eq!(small.metrics.font_size, 16.0);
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
            frame_room: 0,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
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
            frame_room: 0,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            search_match: None,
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
            frame_room: 0,
            claude: true,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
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
            frame_room: 0,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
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
            frame_room: 0,
            claude: true,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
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
            frame_room: 0,
            claude: true,
            claude_from: None,
            search_match: None,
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
                frame_room: 0,
                claude: true,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                search_match: None,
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir,
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                search_match: None,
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
            frame_room: 0,
            claude: true,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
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
                frame_room: 0,
                claude: true,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                search_match: None,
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
                assert!(lay.close.0 + lay.close.2 <= lay.keep.0);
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
                        assert!(
                            bx + bw < other.0 || by + bh < other.1,
                            "{lang:?} {fw}: buttons touch"
                        );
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
                frame_room: 0,
                claude,
                claude_from: None,
                search_match: None,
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                search_match: None,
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                search_match: None,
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
        r.tab_count = 20;
        let titles = vec!["a long terminal title"; 20];
        for width in [400, 800, 1600] {
            for active in 0..titles.len() {
                let rects = r.tab_rects(width, &titles, active);
                assert!(rects.iter().any(|(i, _, _)| *i == active));
                let limit = r.tab_controls(width)[0].0;
                for (_, x, w) in rects {
                    assert!(x >= 0 && w > 0 && x + w <= limit);
                }
            }
        }
    }

    #[test]
    fn shell_menu_follows_the_drawn_tabs() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for width in [800, 1400] {
            let tabs = [TabInfo {
                title: "بيان".into(),
                color: None,
                busy: false,
                attention: false,
                active: true,
                progress: None,
            }];
            r.draw_chrome(&mut Vec::new(), width, 700, &tabs, None, false, None);
            let end = r
                .tab_rects(width, &["بيان"], 0)
                .last()
                .map(|t| t.1 + t.2)
                .unwrap();
            let menu = r.tab_controls(width)[3];
            assert!(
                (menu.0 - end).abs() <= 8,
                "menu must follow the tab, not the window edge"
            );
            assert_eq!(
                r.tab_control_hit(
                    width,
                    (menu.0 + menu.2 / 2) as f64,
                    (menu.1 + menu.3 / 2) as f64
                ),
                Some(3)
            );
        }
    }

    #[test]
    fn tab_controls_hit_the_drawn_buttons_and_hide_with_the_bar() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        r.tab_count = 3;
        for (i, (x, y, w, h)) in r.tab_controls(800).into_iter().enumerate() {
            assert_eq!(
                r.tab_control_hit(800, (x + w / 2) as f64, (y + h / 2) as f64),
                Some(i)
            );
        }
        assert_eq!(r.tab_control_hit(800, 400.0, 10.0), None);
        let (x, y, w, h) = r.tab_controls(800)[2];
        r.set_bar_hidden(true);
        assert_eq!(
            r.tab_control_hit(800, (x + w / 2) as f64, (y + h / 2) as f64),
            None
        );
    }

    /// Phase 4f: one tab hides the prev/next pair and RECLAIMS its space
    /// (the tab strip grows into it); more tabs show the pair, and the
    /// click guard no-ops at the first/last tab (dimmed, not hidden).
    #[test]
    fn one_tab_hides_the_nav_pair_and_reclaims_its_space() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let w = 1000;
        r.tab_count = 1;
        let one = r.tab_controls(w);
        assert_eq!(one[0], (0, 0, 0, 0), "prev hidden with one tab");
        assert_eq!(one[1], (0, 0, 0, 0), "next hidden with one tab");
        assert!(one[2].2 > 0 && one[3].2 > 0, "new-tab and shell menu stay");
        assert_eq!(
            r.tab_control_hit(w, (one[2].0 + one[2].2 / 2) as f64, 10.0),
            Some(2)
        );
        r.tab_count = 3;
        let many = r.tab_controls(w);
        assert!(many[0].2 > 0 && many[1].2 > 0, "the pair shows with tabs");
        // the reclaimed space moves the reserve edge right, so the tab
        // strip may grow into it
        r.tab_count = 1;
        let left_one = r.controls_left(w);
        r.tab_count = 3;
        let left_many = r.controls_left(w);
        assert!(
            left_one > left_many,
            "one tab reclaims the nav pair's space"
        );
        let titles = vec!["a long terminal title"; 20];
        r.tab_count = 1;
        let end_one = r
            .tab_rects(w, &titles, 0)
            .last()
            .map(|t| t.1 + t.2)
            .unwrap();
        r.tab_count = 3;
        let end_many = r
            .tab_rects(w, &titles, 0)
            .last()
            .map(|t| t.1 + t.2)
            .unwrap();
        assert!(
            end_one >= end_many,
            "the strip reaches further with one tab"
        );
        // the click guard: dimmed arrows do nothing at the ends
        assert_eq!(crate::chrome::tab_control(0, 0, 3), None);
        assert_eq!(crate::chrome::tab_control(1, 2, 3), None);
        assert!(crate::chrome::tab_control(0, 1, 3).is_some());
        assert!(crate::chrome::tab_control(1, 1, 3).is_some());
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
        // title area of the active tab is not the close control
        let rects = r.tab_rects(900, &titles, 1);
        let (_, tx, tw) = rects.iter().find(|(i, _, _)| *i == 1).copied().unwrap();
        assert_eq!(
            r.tab_close_at(900, &titles, 1, (tx + 16) as f64, 20.0),
            None
        );
        let _ = tw;
    }

    #[test]
    fn english_mirrors_the_settings_ledger_and_keeps_each_groups_order() {
        use crate::lang::{set, Lang};
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        // a tall window keeps every row visible (no scroll viewport), so the
        // mirroring grammar is checked across the whole ledger
        set(Lang::Ar);
        let ar = r.settings_layout(1400, 2400, "");
        set(Lang::En);
        let en = r.settings_layout(1400, 2400, "");
        set(Lang::Ar);
        // each language may need its own width; the card stays centred
        let (x, y, w, h) = en.card;
        let (ax, ay, aw, ah) = ar.card;
        assert_eq!((ay, ah), (y, h), "the card keeps its place and height");
        assert!((ax * 2 + aw - (x * 2 + w)).abs() <= 1, "both are centred");
        let pad = 24;
        // UI/UX 3a: controls sit BESIDE their label, so in English the group
        // starts after the left-hand label and in Arabic it ends before the
        // right-hand label — never at the far edge any more.
        for (a, e) in [
            ([ar.size_minus, ar.size_plus], [en.size_minus, en.size_plus]),
            (
                [ar.scroll_minus, ar.scroll_plus],
                [en.scroll_minus, en.scroll_plus],
            ),
        ] {
            assert!(e[0].0 > x + pad + 16, "EN group clears its label");
            assert!(
                a[1].0 + a[1].2 < ax + aw - pad - 16,
                "AR group clears its label"
            );
            // order kept: ‹ before ›, − before +, same gap between
            assert!(e[0].0 < e[1].0);
            assert!(a[0].0 < a[1].0);
            assert_eq!(e[1].0 - e[0].0, a[1].0 - a[0].0);
            assert_eq!((e[0].1, e[0].2, e[0].3), (a[0].1, a[0].2, a[0].3));
            for (group, x, w) in [(a, ax, aw), (e, x, w)] {
                for r in group {
                    assert!(r.0 >= x && r.0 + r.2 <= x + w, "group inside the card");
                }
            }
        }
        // UI/UX 3c/3d: the choice rows are single dropdown buttons beside
        // their label, in both directions
        for (a, e) in [
            (ar.font_prev, en.font_prev),
            (ar.arabic_prev, en.arabic_prev),
            (ar.shell_prev, en.shell_prev),
        ] {
            assert!(e.0 > x + pad + 16, "EN button clears its label");
            assert!(a.0 + a.2 < ax + aw - pad - 16, "AR button clears its label");
            assert_eq!((e.1, e.2, e.3), (a.1, a.2, a.3));
            assert!(e.0 >= x && e.0 + e.2 <= x + w);
        }
        assert!(en.bell_btns[0].0 < en.bell_btns[2].0);
        assert!(ar.bell_btns[0].0 < ar.bell_btns[2].0);
        // the gallery keeps the far-edge grammar in both directions
        let last_tile = en.theme_tiles[en.theme_tiles.len() - 1];
        assert_eq!(last_tile.0 + last_tile.2, x + w - pad);
        assert_eq!(ar.theme_tiles[0].0, ax + pad);
        // the header buttons: left in Arabic, right in English, never on
        // top of each other
        for lay in [&ar, &en] {
            let (x, _, w, _) = lay.card;
            let (s, l) = (lay.shortcuts_btn, lay.lang_btn);
            assert!(
                s.0 + s.2 <= l.0 || l.0 + l.2 <= s.0,
                "header buttons overlap"
            );
            assert!(s.0 >= x && l.0 + l.2 <= x + w);
        }
        assert_eq!(ar.shortcuts_btn.0, ax + pad);
        assert_eq!(en.lang_btn.0 + en.lang_btn.2, x + w - pad);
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
    fn the_group_chip_pushes_the_tabs_right_and_hits_where_it_is_drawn() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let titles = ["shell-one", "shell-two"];
        let plain = r.tab_rects(900, &titles, 0);
        let (sx, _, sw, _) = r.side_button_rect();
        assert!(plain[0].1 >= sx + sw, "the panel's button comes first");
        assert!(r.side_button_hit((sx + sw / 2) as f64, 20.0));
        assert!(!r.side_button_hit((plain[0].1 + 5) as f64, 20.0));
        assert!(!r.group_chip_hit(10.0, 20.0));
        r.set_group_chip(Some(("مجموعة 2".into(), false)));
        let (cx, _, cw, _) = r.group_chip_rect().unwrap();
        let rects = r.tab_rects(900, &titles, 0);
        assert!(rects[0].1 >= cx + cw, "the first tab starts after the chip");
        assert_eq!(rects.len(), 2);
        assert!(r.group_chip_hit((cx + cw / 2) as f64, 20.0));
        assert!(!r.group_chip_hit((rects[0].1 + 5) as f64, 20.0));
        // the close controls moved with their tabs
        let closes = r.tab_close_rects(900, &titles, 0);
        assert!(closes.iter().all(|&(_, (x, ..))| x > cx + cw));
        // a hidden bar has no chip to hit
        r.set_bar_hidden(true);
        assert!(!r.group_chip_hit((cx + cw / 2) as f64, 20.0));
        assert!(!r.side_button_hit((sx + sw / 2) as f64, 20.0));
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
            frame_room: 0,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            search_match: None,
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                search_match: None,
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
mod cache_tests {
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
    fn chrome_arabic_gets_its_own_font_runs() {
        let runs = |t: &str| -> Vec<(String, bool)> {
            font_runs(t, ui_family)
                .into_iter()
                .map(|(r, f)| (t[r].to_string(), f.is_some()))
                .collect()
        };
        assert_eq!(runs("البحث"), vec![("البحث".into(), true)]);
        assert_eq!(runs("حجم الخط"), vec![("حجم الخط".into(), true)]);
        assert_eq!(
            runs("Cascadia Code NF"),
            vec![("Cascadia Code NF".into(), false)]
        );
        assert_eq!(
            runs("سجلّ التمرير (التبويبات الجديدة)"),
            vec![("سجلّ التمرير (التبويبات الجديدة)".into(), true)]
        );
        assert_eq!(
            runs("Enter تأكيد"),
            vec![("Enter ".into(), false), ("تأكيد".into(), true)]
        );
        assert!(runs("").is_empty());
        // every byte is covered exactly once
        let t = "إضافة — Build 2";
        let covered: usize = font_runs(t, ui_family).iter().map(|(r, _)| r.len()).sum();
        assert_eq!(covered, t.len());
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
                let gap = TAB_GAP.min(tw.saturating_sub(1));
                let tabw = tw - gap;
                let close_w = r.tab_close_size();
                let has_close = tabw >= close_w + 20;
                let avail = title_avail(tabw, close_w, has_close, false) as f32;
                assert_eq!(
                    r.fit_title(title, (255, 255, 255), avail),
                    title,
                    "{title:?} cut at scale {scale} in a {tw}px tab"
                );
                // the busy-dot budget is the same helper, just tighter
                assert!(
                    title_avail(tabw, close_w, has_close, true)
                        <= title_avail(tabw, close_w, has_close, false)
                );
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
            let last = lay.close_toggle;
            assert!(
                last.1 >= 0 && last.1 + last.3 <= fh as i32,
                "last settings row {}..{} leaves {fh}",
                last.1,
                last.1 + last.3
            );
            let keys = r.shortcuts_layout(fw, fh, 24);
            let (sx, sy, sw, sh) = keys.card;
            assert!(sx >= 0 && sy >= 0 && sx + sw <= fw as i32);
            assert!(sy + sh <= fh as i32, "shortcuts bottom {} > {fh}", sy + sh);
            let row = keys.rows.last().copied().unwrap();
            assert!(
                row.1 + row.3 <= fh as i32,
                "last shortcut row leaves the window"
            );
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
            }],
            None,
            true,
            None,
        );
        assert!(
            quad_has(&out, sys.window),
            "the tab bar was not painted with COLOR_WINDOW"
        );
        assert!(
            quad_has(&out, sys.hotlight)
                || out.iter().any(|v| {
                    let c = (
                        (v.color[0] * 255.0).round() as u8,
                        (v.color[1] * 255.0).round() as u8,
                        (v.color[2] * 255.0).round() as u8,
                    );
                    c == sys.hotlight
                }),
            "the Claude badge was not COLOR_HOTLIGHT"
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
            frame_room: 0,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            search_match: None,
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
            let page_dark = crate::theme::title_bar_dark_for(r.bg);
            let bar = r.window_fill(chrome_bar_bg(r.bg));
            let raw = r.accent_color(crate::theme::bar_accent(
                crate::theme::BarAccent::Amber,
                page_dark,
            ));
            let expected = crate::a11y::ensure_contrast(raw, bar, 4.6);
            if !high_contrast && !page_dark {
                assert_ne!(bar, (255, 255, 255), "light contrast is against the bar");
            }
            if !page_dark {
                assert!(
                    crate::a11y::contrast_ratio(raw, bar) < crate::a11y::MIN_CELL_CONTRAST,
                    "unadjusted {raw:?} already clears the bar {bar:?}; the test is aimed at the wrong surface"
                );
            }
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
                }],
                None,
                false,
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
            if !page_dark || high_contrast {
                assert_ne!(
                    found[0],
                    (0xf2, 0xcc, 0x60),
                    "light or HC kept the hard-coded amber"
                );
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
            let page_dark = crate::theme::title_bar_dark_for(r.bg);
            let bar = r.window_fill(chrome_bar_bg(r.bg));
            let raw = r.accent_color(crate::theme::bar_accent(
                crate::theme::BarAccent::Amber,
                page_dark,
            ));
            let expected = crate::a11y::ensure_contrast(raw, bar, 3.0);
            if !high_contrast && !page_dark {
                assert_ne!(bar, (255, 255, 255), "progress contrast is against the bar");
                assert!(
                    crate::a11y::contrast_ratio((0xf2, 0xcc, 0x60), bar) < 3.0,
                    "the old amber already clears the bar; the test is aimed at the wrong surface"
                );
            }
            if high_contrast {
                assert!(
                    crate::a11y::contrast_ratio(raw, bar) < 3.0,
                    "HC accent {raw:?} already clears the bar {bar:?}"
                );
            }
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
                }],
                None,
                false,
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
        assert_eq!(off.chrome.focus, (0x2e, 0xa0, 0x43));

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
        assert!((r.ui_font_px() - 36.0).abs() < 0.01);
        assert!((r.ui_cell_h() - 22.4 * 1.5 * 1.5).abs() < 0.01);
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
        assert!((held.ui_font_px() - 24.0).abs() < 0.01);

        let follow = crate::config::UserConfig {
            font_size: Some(16.0),
            ..Default::default()
        };
        let grown = Renderer::with_a11y(1.5, &follow, 0.0, snap);
        assert!((grown.terminal_metrics.font_size - 36.0).abs() < 0.01);
        assert!((grown.ui_font_px() - 36.0).abs() < 0.01);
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

    /// Minimise, maximise, close, and the gear. Their ink is the page
    /// foreground (the same as ‹ › +), and each pairing with the bar or
    /// the hover fill clears 3:1 in both themes. The old `#b6c2cf` glyph
    /// and `#333c48` hover are a dark-bar pair; on the light bar they vanish.
    #[test]
    fn title_bar_glyphs_clear_three_to_one_in_light_and_dark() {
        for (bg, fg) in [
            (crate::theme::LIGHT.bg, crate::theme::LIGHT.fg),
            (crate::theme::DARK.bg, crate::theme::DARK.fg),
        ] {
            let bar = chrome_bar_bg(bg);
            let glyph = caption_glyph(fg, false);
            let on_close = caption_glyph(fg, true);
            let rest = caption_hover(bg, false);
            let close = caption_hover(bg, true);
            for (ink, ground, name) in [
                (glyph, bar, "glyph on the bar"),
                (glyph, rest, "glyph on the hover"),
                (on_close, close, "close glyph on red"),
            ] {
                let ratio = crate::theme::contrast_ratio(ink, ground);
                assert!(ratio >= 3.0, "{name} is {ratio}:1 on {bg:?}, want >= 3");
            }
        }

        let mut cfg = crate::config::UserConfig {
            system_apps_light: Some(true),
            ..Default::default()
        };
        let mut r = Renderer::new(1.0, &cfg, 0.0);
        r.use_ui_metrics(true);
        let colours_of = |out: &[crate::gpu::Vertex]| -> Vec<(u8, u8, u8)> {
            out.iter().map(|v| vertex_rgb(v.color)).collect()
        };
        // Each mark in its own frame, so one amber cannot hide a revert of
        // the other.
        let mut out = Vec::new();
        r.draw_chrome(
            &mut out,
            1400,
            800,
            &[TabInfo {
                title: "hi".into(),
                color: None,
                busy: false,
                attention: true,
                active: true,
                progress: None,
            }],
            None,
            false,
            None,
        );
        let attention = colours_of(&out);
        assert!(attention.contains(&crate::theme::bar_accent(
            crate::theme::BarAccent::Amber,
            false
        )));
        assert!(
            !attention.contains(&(0xf2, 0xcc, 0x60)),
            "the light attention dot must not stay the dark-bar amber"
        );
        out.clear();
        r.draw_chrome(
            &mut out,
            1400,
            800,
            &[TabInfo {
                title: "hi".into(),
                color: None,
                busy: true,
                attention: false,
                active: true,
                progress: None,
            }],
            None,
            false,
            None,
        );
        let busy = colours_of(&out);
        assert!(busy.contains(&crate::theme::bar_accent(
            crate::theme::BarAccent::Green,
            false
        )));
        assert!(!busy.contains(&(0x56, 0xd3, 0x64)));
        out.clear();
        r.draw_chrome(
            &mut out,
            1400,
            800,
            &[TabInfo {
                title: "hi".into(),
                color: None,
                busy: false,
                attention: false,
                active: true,
                progress: None,
            }],
            Some("بحث"),
            true,
            None,
        );
        let painted = colours_of(&out);
        let glyph = caption_glyph(r.fg, false);
        assert!(
            painted.contains(&glyph),
            "caption ink is not the page foreground"
        );
        assert!(painted.contains(&crate::theme::bar_accent(
            crate::theme::BarAccent::Green,
            false
        )));
        assert!(painted.contains(&search_line(r.bg)));
        assert!(
            !painted.contains(&PALETTE[11]),
            "the light search line must not stay the dark amber"
        );
        assert!(!painted.contains(&(0xb6, 0xc2, 0xcf)));
        assert!(!painted.contains(&(0x33, 0x3c, 0x48)));

        let plain = [TabInfo {
            title: "hi".into(),
            color: None,
            busy: false,
            attention: false,
            active: true,
            progress: None,
        }];
        r.hover_caption = Some(0);
        r.hover_gear = true;
        out.clear();
        r.draw_chrome(&mut out, 1400, 800, &plain, None, false, None);
        let hovered: Vec<(u8, u8, u8)> = out.iter().map(|v| vertex_rgb(v.color)).collect();
        assert!(hovered.contains(&caption_hover(r.bg, false)));
        assert!(!hovered.contains(&(0x33, 0x3c, 0x48)));

        r.hover_caption = Some(2);
        r.hover_gear = false;
        out.clear();
        r.draw_chrome(&mut out, 1400, 800, &plain, None, false, None);
        let closing: Vec<(u8, u8, u8)> = out.iter().map(|v| vertex_rgb(v.color)).collect();
        assert!(closing.contains(&caption_glyph(r.fg, true)));
        assert!(closing.contains(&caption_hover(r.bg, true)));

        cfg.system_apps_light = Some(false);
        cfg.theme = Some("dark".into());
        let mut dark = Renderer::new(1.0, &cfg, 0.0);
        dark.use_ui_metrics(true);
        let mut dark_out = Vec::new();
        dark.draw_chrome(&mut dark_out, 1400, 800, &plain, None, true, None);
        let dark_painted: Vec<(u8, u8, u8)> =
            dark_out.iter().map(|v| vertex_rgb(v.color)).collect();
        assert!(dark_painted.contains(&caption_glyph(dark.fg, false)));
        assert!(dark_painted.contains(&crate::theme::bar_accent(
            crate::theme::BarAccent::Green,
            true
        )));
    }

    #[test]
    fn link_underline_and_search_line_clear_three_to_one() {
        let light = crate::theme::LIGHT.bg;
        let dark = crate::theme::DARK.bg;
        let light_search = (
            light.0.saturating_sub(12),
            light.1.saturating_sub(12),
            light.2.saturating_sub(12),
        );
        let dark_search = (0x1c, 0x21, 0x28);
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
            (
                search_line(light),
                light_search,
                "search line on the light bar",
            ),
            (
                search_line(dark),
                dark_search,
                "search line on the dark bar",
            ),
        ] {
            let ratio = crate::theme::contrast_ratio(ink, ground);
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
            let ratio = crate::theme::contrast_ratio(ink, fill.4);
            if ratio < 4.5 {
                bad.push(format!("{ink:?} on {:?} is {ratio:.2}:1", fill.4));
            }
        }
        (checked, bad)
    }

    fn settings_view<'a>() -> SettingsView<'a> {
        SettingsView {
            theme: None,
            appearance: Some(crate::theme::ThemeChoice::System),
            font_family: "Cascadia Mono",
            font_size: 18,
            arabic_font: "تلقائي",
            cursor: crate::config::CursorStyle::Block,
            cursor_blink: true,
            cursor_trail: false,
            scrollback: 10_000,
            copy_on_select: true,
            ligatures: true,
            bell: crate::config::BellMode::Attention,
            notifications: true,
            padding: 8,
            opacity_pct: 100,
            shell: "PowerShell",
            hide_single_tab: false,
            confirm_close: true,
            on_close: crate::keep::OnClose::Ask,
            wheel_speed_pct: 100,
            copy_trim_trailing: false,
            paste_warn_chars: 2000,
            new_tab_after_current: false,
            startup_mode: crate::config::StartupMode::Normal,
            always_on_top: false,
            inactive_dim: 34,
            cursor_thickness_pct: 100,
            cursor_color_name: "Default".into(),
            unfocused_hollow: false,
            pane_border: 1,
            startup_dir_name: "Default".into(),
            middle_click_paste: false,
            hide_mouse_on_typing: false,
            fast_screen: false,
            bold_as_bright: false,
            min_contrast: 4.5,
            alt_screen_scroll: false,
            focus_follows_mouse: false,
            startup_cols: 110,
            startup_rows: 32,
            title_mode: 0,
            line_height_pct: 100,
            bold_weight: 700,
            digit_shaping: 0,
            query: "",
            focus: None,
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
                    let mut right = 0;
                    for (i, &(x, y, w, h)) in buttons.iter().enumerate() {
                        assert!(w > 0 && h > 0 && x >= right, "{hint} at {fw}");
                        let middle = (x as f64 + w as f64 / 2.0, y as f64 + h as f64 / 2.0);
                        assert_eq!(r.card_button_at(middle.0, middle.1), Some(i));
                        assert_eq!(r.card_button_at(x as f64 - 1.0, middle.1), None);
                        right = x + w;
                    }
                    assert!(right < fw as i32 - 40, "{hint} at {fw}: {right}");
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
                    label: "نسخ".into(),
                    hint: "Ctrl+C".into(),
                    separator: false,
                    destructive: false,
                    icon: Some('\u{ebcc}'),
                    submenu: true,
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
                }],
                None,
                false,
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
        let tip_fill = (0x1c, 0x21, 0x28);
        for light in [true, false] {
            for (name, verts) in paint(light) {
                let (checked, bad) = if name == "tab tip" {
                    card_text_on(&verts, Some(tip_fill))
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                search_match: None,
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

    /// The settings panel layout: one clickable tile per theme, distinct
    /// −/+ and toggle regions, all inside the card and on-screen.
    #[test]
    fn settings_layout_places_clickable_controls() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let (fw, fh) = (1400usize, 900usize);
        let lay = r.settings_layout(fw, fh, "");
        // the gallery is built-ins PLUS plugin themes, and the tile count
        // must follow it — a tile without a theme behind it is a dead click
        assert_eq!(lay.theme_tiles.len(), gallery().len());
        assert!(gallery().len() >= THEMES.len(), "plugins add, never remove");
        // and the built-ins keep their positions, so an index stored in a
        // config yesterday still means the same theme today
        for (i, t) in THEMES.iter().enumerate() {
            assert_eq!(gallery()[i].bg, t.bg, "built-in {i} moved");
        }
        let (cx, cy, cw, ch) = lay.card;
        // the card is centered and fully on-screen
        assert!(cx > 0 && cy > 0 && cx + cw <= fw as i32 && cy + ch <= fh as i32);
        // every theme tile is inside the card and non-overlapping (left to
        // right, then the next line)
        let (mut last_right, mut line) = (0, 0);
        for &(tx, ty, tw, th) in &lay.theme_tiles {
            assert!(tx >= cx && tx + tw <= cx + cw && ty >= cy && ty + th <= cy + ch);
            if ty != line {
                assert!(ty >= line + th, "lines must not overlap");
                (last_right, line) = (0, ty);
            }
            assert!(tx >= last_right, "tiles must not overlap");
            last_right = tx + tw;
        }
        // every control is a distinct rect, inside the card, and none of
        // them overlap (each row's controls sit in their own band)
        let mut controls: Vec<Rect> = vec![
            lay.font_prev,
            lay.font_next,
            lay.size_minus,
            lay.size_plus,
            lay.scroll_minus,
            lay.scroll_plus,
            lay.copy_toggle,
            lay.liga_toggle,
            lay.pad_minus,
            lay.pad_plus,
            lay.opacity_minus,
            lay.opacity_plus,
            lay.shell_prev,
            lay.shell_next,
            lay.bar_toggle,
            lay.close_toggle,
            lay.blink_toggle,
            lay.trail_toggle,
            lay.notif_toggle,
            lay.wheel_speed_minus,
            lay.wheel_speed_plus,
            lay.trim_toggle,
            lay.paste_minus,
            lay.paste_plus,
            lay.topmost_toggle,
            lay.dim_minus,
            lay.dim_plus,
            lay.thick_minus,
            lay.thick_plus,
            lay.cursor_color_btn,
            lay.border_minus,
            lay.border_plus,
            lay.startup_dir_btn,
            lay.mid_paste_toggle,
            lay.hide_mouse_toggle,
            lay.fast_toggle,
            lay.bold_bright_toggle,
            lay.contrast_minus,
            lay.contrast_plus,
            lay.alt_scroll_toggle,
            lay.focus_mouse_toggle,
            lay.startup_cols_minus,
            lay.startup_cols_plus,
            lay.startup_rows_minus,
            lay.startup_rows_plus,
            lay.line_height_minus,
            lay.line_height_plus,
            lay.bold_weight_minus,
            lay.bold_weight_plus,
        ];
        controls.extend(lay.cursor_btns);
        controls.extend(lay.bell_btns);
        controls.extend(lay.appearance_btns);
        controls.extend(lay.newtab_btns);
        controls.extend(lay.startup_btns);
        controls.extend(lay.unfocused_btns);
        controls.extend(lay.title_mode_btns);
        controls.extend(lay.digit_shaping_btns);
        // removed/hidden controls (zero rects) are not hit-testable at all
        let controls: Vec<Rect> = controls
            .into_iter()
            .filter(|r| r.2 > 0 && r.3 > 0)
            .collect();
        for (i, &(rx, ry, rw, rh)) in controls.iter().enumerate() {
            assert!(
                rx >= cx && rx + rw <= cx + cw && ry >= cy && ry + rh <= cy + ch,
                "control {i} {:?} escapes the card {:?} rowh {} heads {} apy {}",
                (rx, ry, rw, rh),
                (cx, cy, cw, ch),
                lay.rowh,
                lay.headings.len(),
                lay.appearance_label_y
            );
            assert!(rect_hit(controls[i], (rx + 2) as f64, (ry + 2) as f64));
            for &other in &controls[i + 1..] {
                let (ox, oy, ow, oh) = other;
                let disjoint = rx + rw <= ox || ox + ow <= rx || ry + rh <= oy || oy + oh <= ry;
                assert!(
                    disjoint,
                    "controls overlap: {:?} vs {:?}",
                    controls[i], other
                );
            }
        }
        // a point in the first tile does NOT hit the +/− or toggle
        let (t0x, t0y, _, _) = lay.theme_tiles[0];
        assert!(!rect_hit(lay.size_plus, (t0x + 2) as f64, (t0y + 2) as f64));
    }

    /// Every Tier-1 row id has a label and a live control rect, and the
    /// focus list reaches it — the table-driven completeness the search,
    /// RTL and keyboard navigation all rely on.
    #[test]
    fn tier_one_rows_have_labels_rects_and_focus() {
        use crate::lang::{set, Lang};
        set(Lang::En);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        // a tall window so no row is scaled away
        let lay = r.settings_layout(1400, 2400, "");
        // each new row id resolves to a non-empty label in both languages
        for row in 16..=23 {
            assert!(
                !settings_row_label(row).is_empty(),
                "row {row} has no label"
            );
        }
        set(Lang::Ar);
        for row in 16..=23 {
            assert!(!settings_row_label(row).is_empty(), "row {row} Arabic");
        }
        set(Lang::En);
        // the steppers, toggles and segments all produced live rects
        let rects = [
            lay.wheel_speed_minus,
            lay.wheel_speed_plus,
            lay.trim_toggle,
            lay.paste_minus,
            lay.paste_plus,
            lay.topmost_toggle,
            lay.dim_minus,
            lay.dim_plus,
            lay.thick_minus,
            lay.thick_plus,
            lay.newtab_btns[0],
            lay.newtab_btns[1],
            lay.startup_btns[0],
            lay.startup_btns[1],
            lay.startup_btns[2],
        ];
        for (i, rc) in rects.iter().enumerate() {
            assert!(rc.2 > 0 && rc.3 > 0, "Tier-1 rect {i} is empty: {rc:?}");
        }
        assert!(lay.wheel_speed_label_y >= 0 && lay.trim_label_y >= 0);
        assert!(lay.paste_label_y >= 0 && lay.newtab_label_y >= 0);
        assert!(lay.startup_label_y >= 0 && lay.topmost_label_y >= 0);
        assert!(lay.dim_label_y >= 0 && lay.thick_label_y >= 0);
        // the focus list reaches every new control
        let foc = r.settings_focusables(1400, 2400, "");
        for rc in rects {
            assert!(foc.contains(&rc), "focus missing {rc:?}");
        }
        // search filters the new rows by their label like every other row
        let only = r.settings_layout(1400, 1600, "scroll speed");
        assert!(only.wheel_speed_label_y >= 0, "the matching row stays");
        assert!(only.trim_label_y < 0, "a non-matching row hides");
        assert!(only.trim_toggle.2 == 0, "hidden rows have no hit rect");
    }

    /// Batch-3 rows (cursor colour, unfocused cursor, pane border, startup
    /// directory) have labels, live rects and focus, and search reaches them.
    #[test]
    fn batch_three_rows_have_labels_rects_and_focus() {
        use crate::lang::{set, Lang};
        set(Lang::En);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let lay = r.settings_layout(1400, 2400, "");
        for row in 24..=27 {
            assert!(!settings_row_label(row).is_empty(), "row {row} label");
        }
        set(Lang::Ar);
        for row in 24..=27 {
            assert!(!settings_row_label(row).is_empty(), "row {row} Arabic");
        }
        set(Lang::En);
        let rects = [
            lay.cursor_color_btn,
            lay.unfocused_btns[0],
            lay.unfocused_btns[1],
            lay.border_minus,
            lay.border_plus,
            lay.startup_dir_btn,
        ];
        for (i, rc) in rects.iter().enumerate() {
            assert!(rc.2 > 0 && rc.3 > 0, "batch-3 rect {i} empty: {rc:?}");
        }
        assert!(lay.cursor_color_label_y >= 0 && lay.unfocused_label_y >= 0);
        assert!(lay.border_label_y >= 0 && lay.startup_dir_label_y >= 0);
        let foc = r.settings_focusables(1400, 2400, "");
        for rc in rects {
            assert!(foc.contains(&rc), "focus missing {rc:?}");
        }
        let only = r.settings_layout(1400, 1600, "startup directory");
        assert!(only.startup_dir_label_y >= 0, "the matching row stays");
        assert!(only.border_label_y < 0, "a non-matching row hides");
        assert!(only.border_plus.2 == 0, "hidden rows have no hit rect");
    }

    /// The renderer reads the batch-3 appearance from config and defaults to
    /// the historical look (theme cursor, no unfocused cursor, 1px border).
    #[test]
    fn batch_three_appearance_reads_config_with_historical_defaults() {
        let d = crate::config::UserConfig::default();
        let r = Renderer::new(1.0, &d, 0.0);
        assert_eq!(r.cursor_color_override, None);
        assert!(!r.unfocused_cursor_hollow);
        assert_eq!(r.pane_border, 1);
        let cfg: crate::config::UserConfig = serde_json::from_str(
            r##"{"cursor_color":"#22d3ee","unfocused_cursor":"hollow","pane_border":4}"##,
        )
        .unwrap();
        let r2 = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(r2.cursor_color_override, Some((0x22, 0xd3, 0xee)));
        assert!(r2.unfocused_cursor_hollow);
        assert_eq!(r2.pane_border, 4);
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

    /// Batch-4 rows (middle-click paste, hide mouse, bold-as-bright) have
    /// labels, live rects and focus, and search reaches them.
    #[test]
    fn batch_four_rows_have_labels_rects_and_focus() {
        use crate::lang::{set, Lang};
        set(Lang::En);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let lay = r.settings_layout(1400, 2400, "");
        for row in 28..=30 {
            assert!(!settings_row_label(row).is_empty(), "row {row} label");
        }
        set(Lang::Ar);
        for row in 28..=30 {
            assert!(!settings_row_label(row).is_empty(), "row {row} Arabic");
        }
        set(Lang::En);
        let rects = [
            lay.mid_paste_toggle,
            lay.hide_mouse_toggle,
            lay.bold_bright_toggle,
        ];
        for (i, rc) in rects.iter().enumerate() {
            assert!(rc.2 > 0 && rc.3 > 0, "batch-4 rect {i} empty: {rc:?}");
        }
        assert!(lay.mid_paste_label_y >= 0 && lay.hide_mouse_label_y >= 0);
        assert!(lay.bold_bright_label_y >= 0);
        let foc = r.settings_focusables(1400, 2400, "");
        for rc in rects {
            assert!(foc.contains(&rc), "focus missing {rc:?}");
        }
        let only = r.settings_layout(1400, 2400, "middle-click");
        assert!(only.mid_paste_label_y >= 0, "the matching row stays");
        assert!(only.hide_mouse_label_y < 0, "a non-matching row hides");
        assert!(
            only.hide_mouse_toggle.2 == 0,
            "hidden rows have no hit rect"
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

    /// Batch-5 rows (minimum contrast, alt-screen scroll, focus follows mouse)
    /// have labels, live rects and focus, and search reaches them.
    #[test]
    fn batch_five_rows_have_labels_rects_and_focus() {
        use crate::lang::{set, Lang};
        set(Lang::En);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let lay = r.settings_layout(1400, 2400, "");
        for row in 31..=33 {
            assert!(!settings_row_label(row).is_empty(), "row {row} label");
        }
        set(Lang::Ar);
        for row in 31..=33 {
            assert!(!settings_row_label(row).is_empty(), "row {row} Arabic");
        }
        set(Lang::En);
        let rects = [
            lay.contrast_minus,
            lay.contrast_plus,
            lay.alt_scroll_toggle,
            lay.focus_mouse_toggle,
        ];
        for (i, rc) in rects.iter().enumerate() {
            assert!(rc.2 > 0 && rc.3 > 0, "batch-5 rect {i} empty: {rc:?}");
        }
        assert!(lay.contrast_label_y >= 0 && lay.alt_scroll_label_y >= 0);
        assert!(lay.focus_mouse_label_y >= 0);
        let foc = r.settings_focusables(1400, 2400, "");
        for rc in rects {
            assert!(foc.contains(&rc), "focus missing {rc:?}");
        }
        let only = r.settings_layout(1400, 2400, "alt-screen");
        assert!(only.alt_scroll_label_y >= 0, "the matching row stays");
        assert!(only.focus_mouse_label_y < 0, "a non-matching row hides");
        assert!(
            only.focus_mouse_toggle.2 == 0,
            "hidden rows have no hit rect"
        );
    }

    /// Batch-6 rows (startup columns/rows, tab title mode) have labels, live
    /// rects and focus, and search reaches them.
    #[test]
    fn batch_six_rows_have_labels_rects_and_focus() {
        use crate::lang::{set, Lang};
        set(Lang::En);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let lay = r.settings_layout(1400, 2400, "");
        for row in 34..=36 {
            assert!(!settings_row_label(row).is_empty(), "row {row} label");
        }
        set(Lang::Ar);
        for row in 34..=36 {
            assert!(!settings_row_label(row).is_empty(), "row {row} Arabic");
        }
        set(Lang::En);
        let rects = [
            lay.startup_cols_minus,
            lay.startup_cols_plus,
            lay.startup_rows_minus,
            lay.startup_rows_plus,
            lay.title_mode_btns[0],
            lay.title_mode_btns[1],
            lay.title_mode_btns[2],
        ];
        for (i, rc) in rects.iter().enumerate() {
            assert!(rc.2 > 0 && rc.3 > 0, "batch-6 rect {i} empty: {rc:?}");
        }
        assert!(lay.startup_cols_label_y >= 0 && lay.startup_rows_label_y >= 0);
        assert!(lay.title_mode_label_y >= 0);
        let foc = r.settings_focusables(1400, 2400, "");
        for rc in rects {
            assert!(foc.contains(&rc), "focus missing {rc:?}");
        }
        let only = r.settings_layout(1400, 2400, "startup columns");
        assert!(only.startup_cols_label_y >= 0, "the matching row stays");
        assert!(only.startup_rows_label_y < 0, "a non-matching row hides");
        assert!(
            only.startup_rows_plus.2 == 0,
            "hidden rows have no hit rect"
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

    /// The line-height row (37) has a label, live rects and focus, and search
    /// reaches it.
    #[test]
    fn line_height_row_has_label_rects_and_focus() {
        use crate::lang::{set, Lang};
        set(Lang::En);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let lay = r.settings_layout(1400, 2400, "");
        assert!(!settings_row_label(37).is_empty());
        set(Lang::Ar);
        assert!(!settings_row_label(37).is_empty());
        set(Lang::En);
        assert!(lay.line_height_minus.2 > 0 && lay.line_height_plus.2 > 0);
        assert!(lay.line_height_label_y >= 0);
        let foc = r.settings_focusables(1400, 2400, "");
        assert!(foc.contains(&lay.line_height_minus));
        assert!(foc.contains(&lay.line_height_plus));
        let only = r.settings_layout(1400, 2400, "line height");
        assert!(only.line_height_label_y >= 0, "the matching row stays");
        assert!(only.title_mode_label_y < 0, "a non-matching row hides");
    }

    /// The bold-weight row (38) has a label, live rects and focus, and the
    /// renderer reads the configured weight (default 700).
    #[test]
    fn bold_weight_row_and_renderer_read_config() {
        use crate::lang::{set, Lang};
        set(Lang::En);
        let d = crate::config::UserConfig::default();
        let mut r = Renderer::new(1.0, &d, 0.0);
        assert_eq!(r.bold_weight, 700);
        let lay = r.settings_layout(1400, 2400, "");
        assert!(!settings_row_label(38).is_empty());
        set(Lang::Ar);
        assert!(!settings_row_label(38).is_empty());
        set(Lang::En);
        assert!(lay.bold_weight_minus.2 > 0 && lay.bold_weight_plus.2 > 0);
        assert!(lay.bold_weight_label_y >= 0);
        let foc = r.settings_focusables(1400, 2400, "");
        assert!(foc.contains(&lay.bold_weight_minus));
        assert!(foc.contains(&lay.bold_weight_plus));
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

    /// The digit-shaping row (39) has a label, live rects and focus.
    #[test]
    fn digit_shaping_row_has_label_rects_and_focus() {
        use crate::lang::{set, Lang};
        set(Lang::En);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let lay = r.settings_layout(1400, 2400, "");
        assert!(!settings_row_label(39).is_empty());
        set(Lang::Ar);
        assert!(!settings_row_label(39).is_empty());
        set(Lang::En);
        for rc in lay.digit_shaping_btns {
            assert!(rc.2 > 0 && rc.3 > 0);
        }
        assert!(lay.digit_shaping_label_y >= 0);
        let foc = r.settings_focusables(1400, 2400, "");
        for rc in lay.digit_shaping_btns {
            assert!(foc.contains(&rc));
        }
    }

    /// The ledger scrolls instead of shrinking: a short window caps the card,
    /// keeps fit at 1, hides the rows below the viewport, and scrolling to the
    /// bottom reveals the last row while the first scrolls out. A tall window
    /// fits everything with no scroll. The theme tile stays fixed.
    #[test]
    fn settings_ledger_scrolls_instead_of_shrinking() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let lay = r.settings_layout(1400, 600, "");
        assert!(r.settings_scroll_max > 0, "28 rows overflow a 600px window");
        assert_eq!(lay.fit, 1.0, "scroll, not shrink");
        assert!(
            lay.card.1 + lay.card.3 <= 600,
            "the capped card stays on screen"
        );
        assert!(
            !lay.theme_tiles.is_empty(),
            "the theme tile shows at the top"
        );
        // at the top: the first row shows, the last is scrolled out
        assert!(lay.font_label_y >= 0, "first row visible at scroll 0");
        assert!(lay.startup_dir_label_y < 0, "last row hidden at scroll 0");
        assert_eq!(lay.startup_dir_btn.2, 0, "hidden rows have no hit rect");
        // scrolling to the bottom reveals the last row and hides the first
        r.settings_scroll = r.settings_scroll_max;
        let bottom = r.settings_layout(1400, 600, "");
        assert!(
            bottom.startup_dir_label_y >= 0,
            "last row revealed at max scroll"
        );
        assert!(
            bottom.font_label_y < 0,
            "first row scrolled out at max scroll"
        );
        assert!(
            bottom.theme_tiles.is_empty(),
            "the theme tile scrolls out too"
        );
        assert!(bottom.card.1 + bottom.card.3 <= 600);
        // the focus list follows what is visible
        let foc = r.settings_focusables(1400, 600, "");
        assert!(foc.contains(&bottom.startup_dir_btn));
        assert!(!foc.contains(&bottom.font_prev));
        // a tall window fits the whole ledger: no scroll, every row present
        let mut r2 = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let tall = r2.settings_layout(1400, 2400, "");
        assert_eq!(r2.settings_scroll_max, 0, "a tall window needs no scroll");
        assert!(tall.font_label_y >= 0 && tall.startup_dir_label_y >= 0);
        // a search query resets to a fitting ledger (scroll clamps to 0)
        r.settings_scroll = r.settings_scroll_max;
        let _ = r.settings_layout(1400, 600, "bell");
        assert_eq!(r.settings_scroll, 0, "a filtered ledger clamps scroll to 0");
    }

    /// The inactive-pane dim and cursor thickness come from config and
    /// default to the historical look (34 alpha; 100% thickness).
    #[test]
    fn dim_and_cursor_thickness_read_config_with_historical_defaults() {
        let d = crate::config::UserConfig::default();
        let r = Renderer::new(1.0, &d, 0.0);
        assert_eq!(r.inactive_dim, 34);
        assert_eq!(r.cursor_thickness, 100);
        let cfg: crate::config::UserConfig =
            serde_json::from_str(r#"{"inactive_dim":80,"cursor_thickness":200}"#).unwrap();
        let r2 = Renderer::new(1.0, &cfg, 0.0);
        assert_eq!(r2.inactive_dim, 80);
        assert_eq!(r2.cursor_thickness, 200);
        // High Contrast scales the dim proportionally: default 34 -> 72,
        // 0 -> 0, and the ceiling stays inside a u8.
        for (dim, want) in [(34u32, 72u32), (0, 0), (120, 254)] {
            let hc = (dim * 72 / 34).min(255);
            assert_eq!(hc, want, "dim {dim}");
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

    /// UI/UX 2a: the opaque complement tiles exactly the window minus the
    /// panes — no hole, no overlap — so chrome never shows the backdrop.
    #[test]
    fn opaque_complement_covers_everything_but_the_panes() {
        let panes = [(10, 40, 100, 200), (114, 40, 100, 200)];
        let comp = Renderer::opaque_complement(224, 260, &panes);
        let area: i32 = comp.iter().map(|r| r.2 * r.3).sum();
        let pane_area: i32 = panes.iter().map(|r| r.2 * r.3).sum();
        assert_eq!(area + pane_area, 224 * 260);
        for c in &comp {
            for p in &panes {
                assert!(
                    c.0 + c.2 <= p.0 || p.0 + p.2 <= c.0 || c.1 + c.3 <= p.1 || p.1 + p.3 <= c.1,
                    "complement overlaps a pane"
                );
            }
        }
        assert_eq!(
            Renderer::opaque_complement(100, 50, &[]),
            vec![(0, 0, 100, 50)]
        );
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

    /// UI/UX 3c/3d: the dropdown list is bounded, stays inside its card, and
    /// shows scroll arrows only when the items overflow.
    #[test]
    fn settings_menu_layout_bounds_and_overflow_arrows() {
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let few = r.settings_menu_layout(1400, 900, 3, 0);
        assert_eq!(few.rows.len(), 3);
        assert_eq!(few.up.2, 0, "no arrows without overflow");
        assert_eq!(few.down.2, 0);
        let many = r.settings_menu_layout(1400, 900, 40, 5);
        assert_eq!(many.rows.len(), MENU_ROWS);
        assert!(many.up.2 > 0 && many.down.2 > 0);
        assert_eq!(many.first, 5);
        for rect in many.rows.iter().chain([&many.search, &many.up, &many.down]) {
            assert!(rect.0 >= many.card.0 && rect.0 + rect.2 <= many.card.0 + many.card.2);
            assert!(rect.1 >= many.card.1 && rect.1 + rect.3 <= many.card.1 + many.card.3);
        }
        let end = r.settings_menu_layout(1400, 900, 40, 99);
        assert_eq!(end.first, 39);
        assert_eq!(end.rows.len(), 1);
    }

    /// UI/UX 3b/3i/3j: headings group the ledger, a query hides non-matching
    /// rows (and the headings), and the focus list follows what is visible.
    #[test]
    fn settings_search_filters_rows_and_focus_follows() {
        use crate::lang::{set, Lang};
        set(Lang::En);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        // a tall window so the whole ledger fits without scrolling — this
        // test is about search filtering, not the scroll viewport
        let all = r.settings_layout(1400, 2400, "");
        assert_eq!(all.headings.len(), 4, "four group headings");
        assert!(all.font_label_y >= 0 && all.bell_label_y >= 0);
        let foc = r.settings_focusables(1400, 2400, "");
        assert_eq!(foc[0], all.search, "the search field is first in Tab order");
        assert!(foc.iter().all(|f| f.2 > 0 && f.3 > 0));
        let n_all = foc.len();

        let only = r.settings_layout(1400, 900, "bell");
        assert!(only.headings.is_empty(), "no headings while searching");
        assert!(only.bell_label_y >= 0, "the matching row stays");
        assert!(only.font_label_y < 0, "non-matching rows hide");
        assert!(only.font_prev.2 == 0, "hidden rows have no hit rect");
        let foc_q = r.settings_focusables(1400, 900, "bell");
        assert!(foc_q.len() < n_all);
        assert!(foc_q.contains(&only.bell_btns[0]));
        assert!(!foc_q.contains(&all.font_prev));

        // the query matches the label the user reads, in either language
        set(Lang::Ar);
        let ar = r.settings_layout(1400, 900, "الجرس");
        assert!(ar.bell_label_y >= 0 && ar.font_label_y < 0);
        set(Lang::En);
    }

    /// Phase 5: WCAG legibility across the shipped themes — popup/menu/
    /// tooltip text ≥4.5:1 on its surface, toggle track ≥3:1 on the panel
    /// in BOTH states (the OFF track is the one that used to sit too close
    /// to the panel). Reads the same colors the drawers use.
    #[test]
    fn chrome_text_and_toggle_states_clear_wcag_on_every_theme() {
        for theme in [None, Some("dark".to_string()), Some("light".to_string())] {
            let cfg = crate::config::UserConfig {
                theme: theme.clone(),
                ..Default::default()
            };
            let r = Renderer::new(1.0, &cfg, 0.0);
            let ratio = crate::theme::contrast_ratio;
            let panel = r.surface((0x14, 0x19, 0x20));
            let popup = r.surface((0x0d, 0x11, 0x14));
            let menu = r.palette_fill((0x16, 0x1b, 0x22));
            let tip = r.surface((0x1c, 0x21, 0x28));
            assert!(ratio(r.card_ink(), popup) >= 4.5, "popup text {theme:?}");
            assert!(
                ratio(r.chrome_fg_or((0xc9, 0xd1, 0xd9)), menu) >= 4.5,
                "menu text {theme:?}"
            );
            assert!(ratio(r.card_ink(), tip) >= 4.5, "tooltip text {theme:?}");
            assert!(
                ratio(r.menu_hint_ink(), menu) >= 4.5,
                "menu shortcut hint {theme:?}"
            );
            let on = r.focus_color((0x2e, 0xa0, 0x43));
            assert!(ratio(on, panel) >= 3.0, "ON track {theme:?}");
            assert!(
                ratio(r.toggle_off_track(), panel) >= 3.0,
                "OFF track {theme:?}"
            );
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
        assert_eq!((a.rowh, a.head_h), (b.rowh, b.head_h), "row height moved");
        for (ta, tb) in a.theme_tiles.iter().zip(&b.theme_tiles) {
            assert_eq!((ta.2, ta.3), (tb.2, tb.3), "theme tile size moved");
            assert_eq!(ta.0 - a.card.0, tb.0 - b.card.0, "tile offset moved");
        }
        assert_eq!(a.size_plus.2, b.size_plus.2, "stepper size moved");
        assert_eq!(a.bell_btns[2].0 - a.card.0, b.bell_btns[2].0 - b.card.0);
        // a click reads the layout outside the chrome pass: same rects
        big.use_ui_metrics(true);
        let drawn = big.settings_layout(fw, fh, "");
        big.use_ui_metrics(false);
        assert_eq!(b.card, drawn.card, "clicks miss what is drawn");
        assert_eq!(b.more_btn, drawn.more_btn);
        assert_eq!(b.lang_btn, drawn.lang_btn);
        assert_eq!(b.bell_btns, drawn.bell_btns);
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
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let lay = r.menu_layout(1400, 900, 12, 0, (700.0, 200.0));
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
                let lay = r.menu_layout(1100, 760, 15, 0, (600.0, py));
                let (x, y, w, h) = lay.card;
                assert!(y as f64 <= py && py <= (y + h) as f64, "{py}: {y} {h}");
                assert!(y >= 0 && y + h <= 760);
                let again = menu_anchor_for((x as f64, y as f64), w);
                assert_eq!(r.menu_layout(1100, 760, 15, 0, again).card, lay.card);
            }
        }
        // a window too short for all of them shows the ones that fit
        let short = r.menu_layout(1400, 160, 12, 0, (700.0, 10.0));
        assert!(short.rows.len() < 12 && !short.rows.is_empty());
        // and the rest of them once it is scrolled, never past the last
        let end = r.menu_layout(1400, 160, 12, 99, (700.0, 10.0));
        assert_eq!(end.rows.last().map(|r| r.0), Some(11));
        assert_eq!(end.card, short.card);
    }

    /// The shortcuts editor layout: one clickable strip per action, all
    /// inside the card, none overlapping, in row order top to bottom.
    #[test]
    fn shortcuts_layout_places_one_strip_per_action() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let n = crate::keybinds::Action::ALL.len();
        let lay = r.shortcuts_layout(1400, 900, n);
        assert_eq!(lay.rows.len(), n);
        let (cx, cy, cw, ch) = lay.card;
        assert!(cx > 0 && cy > 0 && cx + cw <= 1400 && cy + ch <= 900);
        // 30 actions take two columns at this height, so "no overlap" is
        // checked between every pair, not as one stack
        for (i, &(rx, ry, rw, rh)) in lay.rows.iter().enumerate() {
            assert!(rx >= cx && rx + rw <= cx + cw && ry >= cy && ry + rh <= cy + ch);
            for &(ox, oy, ow, oh) in &lay.rows[..i] {
                let apart = rx >= ox + ow || ox >= rx + rw || ry >= oy + oh || oy >= ry + rh;
                assert!(apart, "strips must not overlap");
            }
        }
        // a window tall enough keeps one column, stacked in order
        let tall = r.shortcuts_layout(1400, 2000, n);
        assert!(tall.rows.windows(2).all(|p| p[1].1 >= p[0].1 + p[0].3));
        // the settings panel's header button exists and sits inside ITS card
        let slay = r.settings_layout(1400, 900, "");
        let (bx, by, bw, bh) = slay.shortcuts_btn;
        let (scx, scy, scw, sch) = slay.card;
        assert!(bx >= scx && bx + bw <= scx + scw && by >= scy && by + bh <= scy + sch);
    }

    #[test]
    fn shortcuts_fit_the_default_window_with_all_workflow_actions() {
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let lay = r.shortcuts_layout(1100, 730, crate::keybinds::Action::ALL.len());
        assert_eq!(lay.rows.len(), crate::keybinds::Action::ALL.len());
        assert!(lay.card.1 + lay.card.3 <= 730);
        for (i, &(x, y, w, h)) in lay.rows.iter().enumerate() {
            assert!(x >= 0 && y >= 0 && x + w <= 1100 && y + h <= 730);
            for &(a, b, c, d) in &lay.rows[..i] {
                assert!(x + w <= a || a + c <= x || y + h <= b || b + d <= y);
            }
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
        };
        let mut out = Vec::new();
        r.draw_chrome(
            &mut out,
            1400,
            900,
            std::slice::from_ref(&tab),
            None,
            false,
            None,
        );
        assert!(out.iter().any(|v| vertex_rgb(v.color) == (251, 17, 83)));
        r.high_contrast = true;
        out.clear();
        r.draw_chrome(&mut out, 1400, 900, &[tab], None, false, None);
        assert!(!out.iter().any(|v| vertex_rgb(v.color) == (251, 17, 83)));
    }

    /// The settings gear button hit-test: a click on it registers, a click
    /// elsewhere on the tab bar does not (so settings is reachable by mouse
    /// regardless of keyboard layout).
    #[test]
    fn settings_button_is_clickable() {
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let w = 1000;
        let (bx, by, bw, bh) = r.settings_button_rect(w);
        // a point inside the button hits
        assert!(r.settings_button_hit(w, (bx + bw / 2) as f64, (by + bh / 2) as f64));
        // the far left of the tab bar (where tabs live) does not
        assert!(!r.settings_button_hit(w, 20.0, (by + bh / 2) as f64));
        // the button sits at the right edge
        assert!(bx + bw <= w as i32 && bx > w as i32 / 2);
    }

    #[test]
    fn the_settings_panel_opens_short_and_a_search_reaches_every_row() {
        crate::lang::set(crate::lang::Lang::Ar);
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let all = r.settings_layout(1400, 2400, "");
        r.settings_all = false;
        let short = r.settings_layout(1400, 2400, "");
        assert!(short.card.3 < all.card.3, "fewer rows, a smaller card");
        assert!(short.font_label_y >= 0 && short.startup_dir_label_y >= 0);
        assert!(short.digit_shaping_label_y < 0, "not one of the basics");
        assert!(!short.theme_tiles.is_empty());
        let (x, y, w, h) = short.card;
        let (bx, by, bw, bh) = short.more_btn;
        assert!(bw > 0 && bx >= x && bx + bw <= x + w && by > y && by + bh <= y + h);
        assert!(r
            .settings_focusables(1400, 2400, "")
            .contains(&short.more_btn));
        // hidden from the short list, found by either language's name
        for query in ["تشكيل الأرقام", "digit shaping"] {
            let found = r.settings_layout(1400, 2400, query);
            assert!(found.digit_shaping_label_y >= 0, "{query}");
            assert_eq!(found.more_btn.2, 0, "a search already shows everything");
        }
    }

    /// Every label fits beside its control in every language: the panel
    /// widens for the long ones instead of cutting them.
    #[test]
    fn settings_labels_fit_beside_their_controls_in_every_language() {
        use crate::lang::{set, Lang};
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        r.settings_all = true;
        for lang in Lang::ALL {
            set(lang);
            r.language_changed();
            let lay = r.settings_layout(1600, 2400, "");
            let (x, _, w, _) = lay.card;
            assert!(w < 1200, "{lang:?} needs {w}px");
            let inner = w - 48;
            for (row, y, group) in [
                (3, lay.cursor_label_y, &lay.cursor_btns[..]),
                (41, lay.trail_label_y, &[lay.trail_toggle]),
                (40, lay.fast_label_y, &[lay.fast_toggle]),
                (10, lay.bell_label_y, &lay.bell_btns),
                (14, lay.close_label_y, &[lay.close_toggle]),
                (42, lay.on_close_label_y, &lay.on_close_btns),
                (15, lay.appearance_label_y, &lay.appearance_btns),
                (17, lay.trim_label_y, &[lay.trim_toggle]),
                (20, lay.startup_label_y, &lay.startup_btns),
                (27, lay.startup_dir_label_y, &[lay.startup_dir_btn]),
                (36, lay.title_mode_label_y, &lay.title_mode_btns),
                (39, lay.digit_shaping_label_y, &lay.digit_shaping_btns),
            ] {
                assert!(y >= 0, "{lang:?}: row {row} is off screen");
                let left = group.iter().map(|b| b.0).min().unwrap();
                let right = group.iter().map(|b| b.0 + b.2).max().unwrap();
                let label = r.ui_width(&[Seg::plain(settings_row_label(row), (0, 0, 0))]);
                assert!(
                    label + (right - left) + 8 <= inner,
                    "{lang:?}: {:?} meets its control",
                    settings_row_label(row)
                );
            }
            let (s, l) = (lay.shortcuts_btn, lay.lang_btn);
            assert!(s.0 >= x && l.0 + l.2 <= x + w && s.0 + s.2 < l.0);
        }
        set(Lang::Ar);
    }

    /// "100%" was cut to "10…" on a real PC, whose UI font is wider than
    /// the four cells the value had.
    #[test]
    fn a_stepper_shows_its_widest_value_whole() {
        for scale in [1.0, 1.5] {
            let mut r = Renderer::new(scale, &crate::config::UserConfig::default(), 0.0);
            r.settings_all = true;
            let lay = r.settings_layout(2000, 3600, "");
            let mut fits = |minus: Rect, plus: Rect, values: &[&str]| {
                // the room draw_settings gives the value
                let room = plus.0 - (minus.0 + minus.2) - 8;
                for v in values {
                    let seg = [Seg {
                        text: (*v).into(),
                        fg: (0, 0, 0),
                        style: ST_BOLD,
                    }];
                    let w = r.ui_width(&seg);
                    assert!(w <= room, "{v} needs {w}px of {room} at {scale}");
                }
            };
            for (minus, plus) in [
                (lay.size_minus, lay.size_plus),
                (lay.pad_minus, lay.pad_plus),
                (lay.opacity_minus, lay.opacity_plus),
                (lay.thick_minus, lay.thick_plus),
                (lay.border_minus, lay.border_plus),
            ] {
                assert!(minus.2 > 0, "the row is shown");
                fits(minus, plus, &STEPPER_WIDEST);
            }
            fits(lay.scroll_minus, lay.scroll_plus, &[COUNT_WIDEST]);
            fits(lay.paste_minus, lay.paste_plus, &["100000"]);
        }
    }

    /// A row the short list or a search hides has empty rects; its button
    /// labels used to pile up in the window's top-left corner.
    #[test]
    fn hidden_settings_rows_draw_no_text() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for (all, query) in [(false, ""), (true, ""), (true, "a")] {
            r.settings_all = all;
            let mut v = settings_view();
            v.query = query;
            let (x, y, w, h) = r.settings_layout(1400, 900, query).card;
            let mut out = Vec::new();
            r.draw_settings(&mut out, 1400, 900, &v);
            for g in without_corners(&r, &out) {
                if g.uv == [WHITE_UV, WHITE_UV] {
                    continue;
                }
                let [gx, gy] = g.pos;
                assert!(
                    gx >= x as f32
                        && gx <= (x + w) as f32
                        && gy >= y as f32
                        && gy <= (y + h) as f32,
                    "all {all}, query {query:?}: text at {gx},{gy}"
                );
            }
        }
    }

    #[test]
    fn settings_controls_share_one_edge_and_the_theme_name_has_its_own_line() {
        use crate::lang::{set, Lang};
        for lang in Lang::ALL {
            set(lang);
            let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
            r.settings_all = false;
            let lay = r.settings_layout(1400, 900, "");
            let (x, _, w, _) = lay.card;
            // the outermost rect of each group, on the side away from the label
            let ends = if crate::lang::rtl() {
                [
                    lay.font_prev,
                    lay.size_minus,
                    lay.cursor_btns[0],
                    lay.copy_toggle,
                    lay.close_toggle,
                    lay.notif_toggle,
                    lay.startup_btns[0],
                ]
                .map(|b| b.0 - x)
            } else {
                [
                    lay.font_prev,
                    lay.size_plus,
                    lay.cursor_btns[2],
                    lay.copy_toggle,
                    lay.close_toggle,
                    lay.notif_toggle,
                    lay.startup_btns[2],
                ]
                .map(|b| x + w - b.0 - b.2)
            };
            assert_eq!(ends, [24; 7], "{lang:?}");
            // the name sits on the heading above the tiles, clear of the Font row
            let name = lay.theme_name_y().expect("the heading shows");
            assert!(name + lay.rowh <= lay.theme_tiles[0].1 + 2);
            assert!(lay.font_label_y > name + lay.rowh);
            assert!(r
                .settings_layout(1400, 900, "theme")
                .theme_name_y()
                .is_none());
        }
        set(Lang::Ar);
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
    fn all_tabs_button_is_clickable_and_does_not_overlap_other_controls() {
        let r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let w = 1000;
        let (sx, sy, sw, sh) = r.tabs_button_rect(w);
        let (gx, _, gw, _) = r.settings_button_rect(w);
        assert!(sx + sw <= gx, "session button ends before the gear");
        assert!(gx + gw <= w as i32);
        assert!(r.tabs_button_hit(w, (sx + sw / 2) as f64, (sy + sh / 2) as f64));
        assert!(!r.settings_button_hit(w, (sx + sw / 2) as f64, (sy + sh / 2) as f64));
        assert!(!r.tabs_button_hit(w, 20.0, (sy + sh / 2) as f64));
        for control in r.tab_controls(w) {
            assert!(
                control.0 + control.2 <= sx,
                "tab control {:?} overlaps the session button",
                control
            );
        }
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

    /// The theme strip must fit every tile between the card's left pad and
    /// the row label, however many themes the gallery holds — the eighth
    /// built-in was the one that first ran under the label.
    #[test]
    fn theme_tiles_stay_clear_of_the_row_label() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let lay = r.settings_layout(1400, 900, "");
        let (cx, _, cw, _) = lay.card;
        let label_reserve = (r.ui_cell_w() * 6.0) as i32;
        let last = lay.theme_tiles[lay.theme_tiles.len() - 1];
        assert!(
            gallery().len() >= 8,
            "this test assumes the eighth theme exists"
        );
        assert!(
            last.0 + last.2 <= cx + cw - 24 - label_reserve,
            "the last tile ends at {} but the label starts at {}",
            last.0 + last.2,
            cx + cw - 24 - label_reserve
        );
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
            frame_room: 0,
            claude: true,
            claude_from: None,
            search_match: None,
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                search_match: None,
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                search_match: None,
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                search_match: None,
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                search_match: search.then_some(&range),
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
            frame_room: 0,
            claude: false,
            claude_from: None,
            reorder: true,
            line_dir: &[],
            search_match: None,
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                search_match: None,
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
        let text = format!("بحث: HISTORY-OLD-_{tail}");
        r.draw_chrome(&mut Vec::new(), 1600, 600, &[], Some(&text), false, None);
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
    fn the_bar_draws_and_holds_its_text() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let by = r.tab_bar_h().round() + 6.0;
        let bar = |r: &mut Renderer, text: Option<&str>| -> Option<f32> {
            let mut out = Vec::new();
            r.draw_chrome(&mut out, 1600, 600, &[], text, false, None);
            out.chunks(6)
                .find(|q| q[0].pos[1] == by)
                .map(|q| q[1].pos[0] - q[0].pos[0])
        };
        assert_eq!(bar(&mut r, None), None);
        let short = bar(&mut r, Some("بحث: x_")).expect("a search bar");
        let long = bar(&mut r, Some(&"م".repeat(80))).expect("a long bar");
        assert!(long > short, "{long} <= {short}");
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
        };
        // the bar's quads: 3px tall, on the tab's bottom edge (track, then fill)
        let bar_y = r.tab_bar_h().round() - 3.0;
        let quads = |r: &mut Renderer, p: Option<Progress>| -> Vec<(f32, [f32; 4])> {
            let mut out = Vec::new();
            r.draw_chrome(&mut out, 800, 400, &[tab(p)], None, false, None);
            out.chunks(6)
                .filter(|q| q[0].pos[1] == bar_y && q[5].pos[1] - q[0].pos[1] == 3.0)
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
        assert_eq!(c100, c4((0x2e, 0xa0, 0x43), 255), "working = green");
        let err = quads(
            &mut r,
            Some(Progress {
                state: ProgressState::Error,
                percent: 30,
            }),
        );
        assert_eq!(err[1].1, c4((0xcf, 0x22, 0x2e), 255), "error = red");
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
        let top = TAB_TOP as f32;
        let h = (r.tab_bar_h().round() as i32 - TAB_TOP - 4) as f32;
        let carets = |r: &mut Renderer| -> Vec<f32> {
            let tab = TabInfo {
                title: "بيان".into(),
                color: None,
                busy: false,
                attention: false,
                active: true,
                progress: None,
            };
            let mut out = Vec::new();
            r.draw_chrome(&mut out, 800, 400, &[tab], None, false, None);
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
            };
            let mut out = Vec::new();
            r.draw_chrome(&mut out, 800, 400, &[tab], None, false, None);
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

    /// UI/UX 2e: popup ink clears WCAG AA (4.5:1) on the popup surface for
    /// the shipped themes — computed from the palette, not eyeballed.
    #[test]
    fn popup_ink_clears_wcag_aa_on_the_shipped_themes() {
        for theme in [None, Some("dark".to_string()), Some("light".to_string())] {
            let cfg = crate::config::UserConfig {
                theme: theme.clone(),
                ..Default::default()
            };
            let r = Renderer::new(1.0, &cfg, 0.0);
            let ratio = crate::theme::contrast_ratio(r.card_ink(), r.surface((0x0d, 0x11, 0x14)));
            assert!(ratio >= 4.5, "theme {theme:?}: contrast {ratio}");
        }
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
            };
            let mut out = Vec::new();
            r.draw_chrome(&mut out, 800, 400, &[tab], None, false, None);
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
                    marks: &[],
                    link_hover: None,
                    link_tip: None,
                    frame_room: 0,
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                reorder: true,
                line_dir: &[],
                bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                search_match: None,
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
            frame_room: 0,
            claude: false,
            claude_from: None,
            reorder,
            bidi_mode: mode,
            line_dir: &[],
            search_match: None,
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
                frame_room: 0,
                claude: false,
                claude_from: None,
                reorder: true,
                bidi_mode: mode,
                line_dir: &[],
                search_match: None,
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
            frame_room: 0,
            claude: false,
            claude_from: None,
            reorder,
            bidi_mode: crate::bidi_ctl::BidiReorder::Full,
            line_dir: &[],
            search_match: None,
            marks: &[],
            link_hover: None,
            link_tip: None,
            scroll_px: 0,
            peek_dir: ParagraphDir::Default,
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
                    frame_room: 0,
                    claude: false,
                    claude_from: None,
                    reorder: true,
                    bidi_mode: crate::bidi_ctl::BidiReorder::Full,
                    line_dir: &line_dir,
                    search_match: None,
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
        let overlay = c4(renderer.bg, 34);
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
