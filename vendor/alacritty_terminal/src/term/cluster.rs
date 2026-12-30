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

/// Does `c` start its own cluster whatever is before it? Asked of every
/// character, before the cell it might continue is looked up: that look costs
/// a quarter of the speed of Arabic output.
#[inline]
pub fn stands_alone(c: char) -> bool {
    matches!(
        c as u32,
        ..0x300
            // Greek, Cyrillic, Hebrew and Arabic letters
            | 0x370..=0x8ff
            // lines and blocks
            | 0x2500..=0x259f
            // kana and CJK, but for the two signs that are also emoji
            | 0x3040..=0x3296
            | 0x329a..=0x9fff
            // Hangul syllables
            | 0xac00..=0xd7a3
    )
}

/// Could `c` continue a cell that ends in `before`? Cheap; [`continues`]
/// decides. Punctuation and symbols do it only after a joiner.
#[inline]
pub fn may_continue(c: char, before: Option<char>) -> bool {
    !matches!(c as u32, 0x2000..=0x2fff) || before == Some(JOINER)
}

/// Is `c` part of the cluster in a cell that holds `base` and `marks`?
pub fn continues(base: char, marks: &[char], c: char) -> bool {
    let mut text = String::with_capacity(16);
    text.push(base);
    text.extend(marks);
    text.push(c);
    text.graphemes(true).count() == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_stands_alone_never_joins_a_letter_or_an_emoji() {
        for c in ('\u{300}'..='\u{ffff}').filter(|&c| stands_alone(c)) {
            // marks have no width and never get here
            if unicode_width::UnicodeWidthChar::width(c).unwrap_or(0) == 0 {
                continue;
            }
            for (base, marks) in [('a', &[][..]), ('\u{628}', &[]), ('\u{1f468}', &[JOINER][..])] {
                assert!(!continues(base, marks, c), "{:x} after {base}", c as u32);
            }
        }
    }

    /// `Term::input_str` writes its letters without asking.
    #[test]
    fn a_letter_written_in_a_run_stands_alone() {
        assert!((' '..='\u{6ff}')
            .filter(|c| super::super::is_plain_narrow(*c))
            .all(stands_alone));
    }
}
