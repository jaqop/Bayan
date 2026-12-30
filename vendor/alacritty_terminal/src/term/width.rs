//! How many cells a character takes, where the width table and Windows disagree.
//!
//! `unicode-width` gives no cells to some characters that do take room: vowel
//! signs written after their letter in Bengali, Tamil, Kannada, Malayalam and
//! other scripts, the voiced marks of half-width katakana, the soft hyphen.
//! The console host counts one cell for each, and so does glibc, so programs
//! on this machine and over ssh place the cursor by that. (Bayan's addition.)

use unicode_width::UnicodeWidthChar;

/// The cells of `c`, `None` for a control character.
#[inline]
pub fn width(c: char) -> Option<usize> {
    match c.width() {
        Some(0) if takes_room(c) => Some(1),
        // Two Khmer signs the table counts by the letters they stand for.
        Some(_) if matches!(c, '\u{17a4}' | '\u{17d8}') => Some(1),
        width => width,
    }
}

fn takes_room(c: char) -> bool {
    matches!(
        c as u32,
        0xad | 0x9be
            | 0x9d7
            | 0xb3e
            | 0xb57
            | 0xbbe
            | 0xbd7
            | 0xcc0
            | 0xcc2
            | 0xcc7..=0xcc8
            | 0xcca..=0xccb
            | 0xcd5..=0xcd6
            | 0xd3e
            | 0xd57
            | 0xdcf
            | 0xddf
            | 0x1715
            | 0x1734
            | 0x1b35
            | 0x1b3b
            | 0x1b3d
            | 0x1b43..=0x1b44
            | 0x1baa
            | 0x1bf2..=0x1bf3
            | 0xa8fa
            | 0xa953
            | 0xa9c0
            | 0xff9e..=0xffa0
            | 0x111c0
            | 0x11235
            | 0x1133e
            | 0x1134d
            | 0x11357
            | 0x114b0
            | 0x114bd
            | 0x115af
            | 0x116b6
            | 0x11930
            | 0x1193d
            | 0x11f41
            | 0x1d165..=0x1d166
            | 0x1d16d..=0x1d172
    )
}
