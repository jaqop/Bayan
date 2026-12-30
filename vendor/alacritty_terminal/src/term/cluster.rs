//! Characters that continue the one before them: joined emoji, flags, skin
//! tones, the spacing vowels of Indic scripts.
//!
//! Windows' console host measures text by grapheme cluster, two cells at most
//! to a cluster, and places the cursor by that. A terminal that gives each
//! character its own cells draws 👨‍👩‍👧‍👦 eight wide where the host counted two, and
//! everything after it on the row is off. (Bayan's addition; upstream gives
//! every character cells of its own.)

use unicode_segmentation::UnicodeSegmentation;

const JOINER: char = '\u{200d}';

/// Could `c` continue what is before it? Cheap, and right about the text that
/// makes up nearly all output; [`continues`] decides.
#[inline]
pub fn may_continue(c: char, before: Option<char>) -> bool {
    match c as u32 {
        ..0x300 => false,
        // Arabic and Hebrew letters, punctuation, lines, CJK and Hangul
        // syllables start their own cluster
        0x370..=0x8ff | 0x2000..=0x2fff | 0x3040..=0x9fff | 0xac00..=0xd7a3 => {
            before == Some(JOINER)
        },
        _ => true,
    }
}

/// Is `c` part of the cluster in a cell that holds `base` and `marks`?
pub fn continues(base: char, marks: &[char], c: char) -> bool {
    let mut text = String::with_capacity(16);
    text.push(base);
    text.extend(marks);
    text.push(c);
    text.graphemes(true).count() == 1
}
