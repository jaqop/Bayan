//! Cells as bytes, for lines that are only kept.
//!
//! A cell is 24 bytes, and most of a line of output is letters that share one style. A line is
//! written as runs of cells with the same style, each run as its style and then its text:
//!
//! - a run starts with the byte length of its text and a byte that says which parts of the style
//!   differ from the default one, followed by those parts;
//! - the text is UTF-8, one character per cell, and two bytes that UTF-8 never contains: [`REPEAT`]
//!   and a count repeat the cell before it, [`MARKS`] and a count give it zero-width characters.
//!
//! A line with a hyperlink is not written at all: links are shared between cells and lines.

use std::sync::Arc;

use super::{Cell, CellExtra, Flags, MAX_ZEROWIDTH_CHARS};
use crate::vte::ansi::{Color, NamedColor, Rgb};

/// Followed by a number: that many more cells equal to the one before.
const REPEAT: u8 = 0xff;
/// Followed by a count and that many characters: the zero-width ones of the cell before.
const MARKS: u8 = 0xfe;
/// Shortest repetition that is written as one.
const MIN_REPEAT: usize = 4;

/// Parts of a run's style that follow its first byte.
const HAS_FLAGS: u8 = 1;
const HAS_FG: u8 = 2;
const HAS_BG: u8 = 4;
const HAS_UNDERLINE: u8 = 8;

/// Color tags. Smaller ones are positions in [`NAMED`].
const INDEXED: u8 = 0xfe;
const RGB: u8 = 0xff;

const DEFAULT_FG: Color = Color::Named(NamedColor::Foreground);
const DEFAULT_BG: Color = Color::Named(NamedColor::Background);

const NAMED: [NamedColor; 29] = [
    NamedColor::Black,
    NamedColor::Red,
    NamedColor::Green,
    NamedColor::Yellow,
    NamedColor::Blue,
    NamedColor::Magenta,
    NamedColor::Cyan,
    NamedColor::White,
    NamedColor::BrightBlack,
    NamedColor::BrightRed,
    NamedColor::BrightGreen,
    NamedColor::BrightYellow,
    NamedColor::BrightBlue,
    NamedColor::BrightMagenta,
    NamedColor::BrightCyan,
    NamedColor::BrightWhite,
    NamedColor::Foreground,
    NamedColor::Background,
    NamedColor::Cursor,
    NamedColor::DimBlack,
    NamedColor::DimRed,
    NamedColor::DimGreen,
    NamedColor::DimYellow,
    NamedColor::DimBlue,
    NamedColor::DimMagenta,
    NamedColor::DimCyan,
    NamedColor::DimWhite,
    NamedColor::BrightForeground,
    NamedColor::DimForeground,
];

fn same_style(a: &Cell, b: &Cell) -> bool {
    a.flags == b.flags
        && a.fg == b.fg
        && a.bg == b.bg
        && (a.extra.is_none() && b.extra.is_none() || a.underline_color() == b.underline_color())
}

fn put_number(out: &mut Vec<u8>, mut n: usize) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn put_char(out: &mut Vec<u8>, c: char) {
    if c.is_ascii() {
        out.push(c as u8);
    } else {
        out.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
    }
}

fn put_color(out: &mut Vec<u8>, color: Color) {
    match color {
        Color::Named(name) => {
            // The names after the first sixteen start at 256.
            let n = name as usize;
            out.push(if n < 16 { n } else { n - 240 } as u8);
        },
        Color::Indexed(i) => out.extend_from_slice(&[INDEXED, i]),
        Color::Spec(Rgb { r, g, b }) => out.extend_from_slice(&[RGB, r, g, b]),
    }
}

pub(super) fn freeze(cells: &[Cell], budget: usize) -> Option<Box<[u8]>> {
    let mut out = Vec::with_capacity(cells.len() + 16);
    let mut text = Vec::with_capacity(cells.len() + 16);
    let mut rest = cells;
    while let Some(first) = rest.first() {
        let len = rest.iter().position(|cell| !same_style(first, cell)).unwrap_or(rest.len());
        let (run, after) = rest.split_at(len);
        rest = after;

        text.clear();
        let mut i = 0;
        while i < run.len() {
            let cell = &run[i];
            put_char(&mut text, cell.c);
            if let Some(extra) = &cell.extra {
                if extra.hyperlink.is_some() {
                    return None;
                }
                // Also without any: a cell that has the storage is not equal to one that has not.
                if extra.underline_color.is_none() || !extra.zerowidth.is_empty() {
                    text.extend_from_slice(&[MARKS, extra.zerowidth.len() as u8]);
                    extra.zerowidth.iter().for_each(|&c| put_char(&mut text, c));
                }
            }
            let more = run[i + 1..].iter().take_while(|next| *next == cell).count();
            if more >= MIN_REPEAT {
                text.push(REPEAT);
                put_number(&mut text, more);
                i += more;
            }
            i += 1;
        }

        put_number(&mut out, text.len());
        let underline = first.underline_color();
        let has = |part: bool, bit: u8| if part { bit } else { 0 };
        out.push(
            has(!first.flags.is_empty(), HAS_FLAGS)
                | has(first.fg != DEFAULT_FG, HAS_FG)
                | has(first.bg != DEFAULT_BG, HAS_BG)
                | has(underline.is_some(), HAS_UNDERLINE),
        );
        if !first.flags.is_empty() {
            out.extend_from_slice(&first.flags.bits().to_le_bytes());
        }
        if first.fg != DEFAULT_FG {
            put_color(&mut out, first.fg);
        }
        if first.bg != DEFAULT_BG {
            put_color(&mut out, first.bg);
        }
        if let Some(color) = underline {
            put_color(&mut out, color);
        }
        out.extend_from_slice(&text);
        if out.len() > budget {
            return None;
        }
    }
    Some(out.into_boxed_slice())
}

/// Reads what [`freeze`] wrote. The bytes never leave the grid, so they are taken to be whole.
struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> &'a [u8] {
        let (taken, rest) = self.0.split_at(len);
        self.0 = rest;
        taken
    }

    fn byte(&mut self) -> u8 {
        self.take(1)[0]
    }

    fn number(&mut self) -> usize {
        let (mut n, mut shift) = (0, 0);
        loop {
            let byte = self.byte();
            n |= usize::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return n;
            }
            shift += 7;
        }
    }

    fn char(&mut self) -> char {
        let len = match self.0[0] {
            0..=0x7f => return self.byte() as char,
            0x80..=0xdf => 2,
            0xe0..=0xef => 3,
            _ => 4,
        };
        let text = std::str::from_utf8(self.take(len)).ok();
        text.and_then(|s| s.chars().next()).unwrap_or(char::REPLACEMENT_CHARACTER)
    }

    fn color(&mut self) -> Color {
        match self.byte() {
            INDEXED => Color::Indexed(self.byte()),
            RGB => {
                let rgb = self.take(3);
                Color::Spec(Rgb { r: rgb[0], g: rgb[1], b: rgb[2] })
            },
            name => Color::Named(NAMED[usize::from(name)]),
        }
    }
}

pub(super) fn thaw(bytes: &[u8]) -> Vec<Cell> {
    let mut cells: Vec<Cell> = Vec::with_capacity(bytes.len());
    let mut bytes = Reader(bytes);
    while !bytes.0.is_empty() {
        let text_len = bytes.number();
        let has = bytes.byte();
        let mut style = Cell::default();
        if has & HAS_FLAGS != 0 {
            let flags = bytes.take(2);
            style.flags = Flags::from_bits_retain(u16::from_le_bytes([flags[0], flags[1]]));
        }
        if has & HAS_FG != 0 {
            style.fg = bytes.color();
        }
        if has & HAS_BG != 0 {
            style.bg = bytes.color();
        }
        if has & HAS_UNDERLINE != 0 {
            style.set_underline_color(Some(bytes.color()));
        }

        let mut text = Reader(bytes.take(text_len));
        while let Some(&next) = text.0.first() {
            match (next, cells.last_mut()) {
                (REPEAT, Some(last)) => {
                    let last = last.clone();
                    text.byte();
                    let count = text.number();
                    cells.resize(cells.len() + count, last);
                },
                (MARKS, Some(last)) => {
                    text.byte();
                    let count = usize::from(text.byte()).min(MAX_ZEROWIDTH_CHARS);
                    let mut extra = CellExtra {
                        underline_color: last.underline_color(),
                        ..CellExtra::default()
                    };
                    extra.zerowidth.extend((0..count).map(|_| text.char()));
                    last.extra = Some(Arc::new(extra));
                },
                _ => cells.push(Cell { c: text.char(), ..style.clone() }),
            }
        }
    }
    cells
}

#[cfg(test)]
mod tests {
    use super::super::Hyperlink;
    use super::*;

    fn round_trip(cells: &[Cell]) -> usize {
        let bytes = freeze(cells, usize::MAX).expect("cells without a link have a byte form");
        assert_eq!(thaw(&bytes), cells);
        bytes.len()
    }

    fn line(text: &str) -> Vec<Cell> {
        text.chars().map(|c| Cell { c, ..Cell::default() }).collect()
    }

    #[test]
    fn plain_text_costs_its_length_and_two_bytes() {
        assert_eq!(round_trip(&line("cargo build --release")), 21 + 2);
        assert_eq!(round_trip(&[]), 0);
        // A line longer than a one-byte number can say.
        round_trip(&line(&"abc".repeat(100)));
    }

    #[test]
    fn every_named_color_comes_back() {
        for name in NAMED {
            let cell = Cell { fg: Color::Named(name), bg: Color::Named(name), ..Cell::default() };
            round_trip(&[cell]);
        }
    }

    #[test]
    fn a_repeated_cell_is_written_once() {
        assert!(round_trip(&line(&"\u{2500}".repeat(300))) < 10);
        let mut blue = line(&" ".repeat(120));
        blue.iter_mut().for_each(|cell| cell.bg = Color::Indexed(4));
        assert!(round_trip(&blue) < 10);
    }

    #[test]
    fn marks_and_storage_without_marks_come_back() {
        let mut cells = line("\u{645}\u{631}\u{62d}\u{628}\u{627}\u{1f600}xx");
        cells[0].push_zerowidth('\u{64e}');
        cells[0].push_zerowidth('\u{651}');
        for _ in 0..MAX_ZEROWIDTH_CHARS {
            cells[1].push_zerowidth('\u{65f}');
        }
        cells[2].extra = Some(Arc::default());
        cells[3].set_underline_color(Some(Color::Spec(Rgb { r: 0xff, g: 0xfe, b: 0 })));
        cells[4].set_underline_color(Some(Color::Indexed(255)));
        cells[4].push_zerowidth('\u{64b}');
        cells[5].flags = Flags::WIDE_CHAR | Flags::WRAPLINE | Flags::DASHED_UNDERLINE;
        round_trip(&cells);
    }

    #[test]
    fn a_link_or_too_many_bytes_leave_the_cells_alone() {
        let mut cells = line("see the docs");
        assert!(freeze(&cells, 13).is_none());
        assert!(freeze(&cells, 14).is_some());
        cells[5].set_hyperlink(Some(Hyperlink::new(Some("a"), "https://a.b".into())));
        assert!(freeze(&cells, usize::MAX).is_none());
    }

    /// Arbitrary cells from a small set of parts, so that runs and repetitions occur.
    #[test]
    fn arbitrary_cells_come_back() {
        let mut seed = 0x2545_f491_u32;
        let mut random = |below: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize % below
        };
        let colors = [
            DEFAULT_FG,
            DEFAULT_BG,
            Color::Indexed(0xfe),
            Color::Indexed(0xff),
            Color::Spec(Rgb { r: 0xff, g: 0, b: 0xfe }),
            Color::Named(NamedColor::DimForeground),
        ];
        let chars = [' ', 'a', '\t', '\0', '\u{7f}', '\u{80}', '\u{7ff}', '\u{800}', '\u{ffff}'];
        for _ in 0..3000 {
            let mut cells: Vec<Cell> = Vec::new();
            for _ in 0..random(30) {
                let mut cell = Cell {
                    c: if random(8) == 0 { char::MAX } else { chars[random(chars.len())] },
                    fg: colors[random(colors.len())],
                    bg: colors[random(2)],
                    flags: Flags::from_bits_retain(1 << random(16)),
                    extra: None,
                };
                if random(4) == 0 {
                    cell.set_underline_color(Some(colors[random(colors.len())]));
                }
                for _ in 0..random(12).saturating_sub(8) {
                    cell.push_zerowidth(chars[random(chars.len())]);
                }
                if random(20) == 0 {
                    cell.extra = Some(Arc::default());
                }
                let count = 1 + if random(2) == 0 { 0 } else { random(200) };
                cells.extend(std::iter::repeat_n(cell, count));
            }
            round_trip(&cells);
        }
    }
}
