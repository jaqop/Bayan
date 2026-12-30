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
            // braille
            | 0x2800..=0x28ff
            // kana and CJK, but for the two signs that are also emoji
            | 0x3040..=0x3296
            | 0x329a..=0x9fff
            // Hangul syllables
            | 0xac00..=0xd7a3
    )
}

/// Could `c` continue a cell that ends in `before`? Cheap; [`continues`]
/// decides. Punctuation, symbols and emoji do it only after a joiner; the five
/// skin tones do it after any emoji.
#[inline]
pub fn may_continue(c: char, before: Option<char>) -> bool {
    !matches!(c as u32, 0x2000..=0x2fff | 0x1f300..=0x1f3fa | 0x1f400..=0x1faff)
        || before == Some(JOINER)
}

/// The emoji of two cells that programs print most. Each is a picture to
/// Unicode, so it joins the one before it after a joiner and never otherwise.
#[inline]
pub fn is_wide_emoji(c: char) -> bool {
    /// One bit a character, from U+1F300.
    static WIDE: [u64; 0x700 / 64] = {
        let mut bits = [0; 0x700 / 64];
        let mut i = 0;
        while i < 0x700 {
            bits[i as usize / 64] |= (is_listed_emoji(0x1f300 + i) as u64) << (i % 64);
            i += 1;
        }
        bits
    };
    let i = (c as usize).wrapping_sub(0x1f300);
    if i < 0x700 {
        return WIDE[i / 64] >> (i % 64) & 1 != 0;
    }
    matches!(c, '\u{2705}' | '\u{274c}')
}

const fn is_listed_emoji(c: u32) -> bool {
    matches!(
        c,
        0x1f300..=0x1f320
            | 0x1f337..=0x1f37c
            | 0x1f380..=0x1f393
            | 0x1f3a0..=0x1f3ca
            | 0x1f3e0..=0x1f3f0
            | 0x1f400..=0x1f43e
            | 0x1f442..=0x1f4fc
            | 0x1f4ff..=0x1f53d
            | 0x1f5fb..=0x1f64f
            | 0x1f680..=0x1f6c5
            | 0x1f7e0..=0x1f7eb
            | 0x1f90c..=0x1f93a
            | 0x1f947..=0x1f9ff
    )
}

/// Is `c` part of the cluster in a cell that holds `base` and `marks`?
pub fn continues(base: char, marks: &[char], c: char) -> bool {
    // Two pictures and a joiner, the usual case, without the segmentation.
    if marks == [JOINER] && is_wide_emoji(base) && is_wide_emoji(c) {
        return true;
    }
    let mut text = String::with_capacity(16);
    // Two cells hold no more of such a stack than two cells' worth.
    if marks.iter().any(|&mark| stacks_only_in_newer_unicode(mark)) {
        let cells = |c: &char| super::width::width(*c).unwrap_or(0);
        if cells(&base) + marks.iter().map(cells).sum::<usize>() >= 2 {
            return false;
        }
    }
    text.push(base);
    text.extend(marks);
    text.push(c);
    text.graphemes(true).count() == 1
}

/// The last cluster of a line of text: the byte it starts at, and the cells `Term::input` gives
/// it. For a caller that has to erase what it printed.
pub fn last(text: &str) -> (usize, usize) {
    let (mut start, mut cells) = (text.len(), 0);
    let mut base = ' ';
    let mut marks: Vec<char> = Vec::new();
    for (at, c) in text.char_indices() {
        let width = super::width::width(c).unwrap_or(1);
        let joins = width == 0
            || !stands_alone(c)
                && may_continue(c, marks.last().copied())
                && continues(base, &marks, c);
        if at > 0 && joins {
            marks.push(c);
            if width > 0 || c == '\u{fe0f}' {
                cells = 2;
            }
        } else {
            (start, cells, base) = (at, width, c);
            marks.clear();
        }
    }
    (start, cells)
}

/// Signs that stack the next consonant under this one, in the scripts where
/// Unicode called the two one cluster only after 15.1. The console host goes
/// by 15.1, which knew Devanagari, Bengali, Gujarati, Odia, Telugu and
/// Malayalam. In Khmer it starts a new cluster at each stacked consonant, so
/// the word gets a cell for each of them and one for a vowel after them. The
/// first stack still shares its two cells here, because it is drawn as one.
fn stacks_only_in_newer_unicode(c: char) -> bool {
    matches!(
        c as u32,
        0x1039
            | 0x17d2
            | 0x1a60
            | 0x1b44
            | 0x1bab
            | 0x1cf5..=0x1cf6
            | 0xa9c0
            | 0xaaf6
            | 0x10a3f
            | 0x11133
            | 0x113d0
            | 0x1193e
            | 0x11a3a
            | 0x11a47
            | 0x11a99
            | 0x11f42
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_stands_alone_never_joins_a_letter_or_an_emoji() {
        for c in ('\u{300}'..='\u{ffff}').filter(|&c| stands_alone(c)) {
            // marks have no width and never get here
            if super::super::width::width(c).unwrap_or(0) == 0 {
                continue;
            }
            for (base, marks) in [('a', &[][..]), ('\u{628}', &[]), ('\u{1f468}', &[JOINER][..])] {
                assert!(!continues(base, marks, c), "{:x} after {base}", c as u32);
            }
        }
    }

    /// `Term::input_str` writes its letters without asking.
    #[test]
    fn a_letter_written_in_a_run_stands_alone_and_has_the_width_of_its_run() {
        let width = super::super::width::width;
        for c in ' '..=char::MAX {
            let narrow = super::super::is_plain_narrow(c);
            let wide = super::super::is_plain_wide(c);
            assert!(!(narrow && wide));
            if narrow || wide {
                assert!(stands_alone(c) || is_wide_emoji(c), "{:x}", c as u32);
                assert_eq!(width(c), Some(1 + usize::from(wide)), "{:x}", c as u32);
            }
        }
    }

    /// What a run takes for granted about an emoji, asked of the segmentation.
    #[test]
    fn a_wide_emoji_joins_after_a_joiner_and_not_otherwise() {
        let one = |text: String| text.graphemes(true).count() == 1;
        for c in (' '..=char::MAX).filter(|&c| is_wide_emoji(c)) {
            assert!(one(format!("{c}{JOINER}{c}")), "{:x}", c as u32);
            assert!(one(format!("\u{1f468}{JOINER}{c}")), "{:x}", c as u32);
            assert!(one(format!("{c}{JOINER}\u{1f4bb}")), "{:x}", c as u32);
            for before in ["a", "\u{628}", "\u{1f468}", "\u{1f468}\u{1f3fd}", "\u{2764}\u{fe0f}", "\u{1f1e6}"] {
                assert!(!one(format!("{before}{c}")), "{:x} after {before}", c as u32);
            }
        }
    }

    /// The quick answer has to agree with the segmentation it saves.
    #[test]
    fn what_may_not_continue_does_not() {
        for c in '\u{1f300}'..='\u{1faff}' {
            if may_continue(c, None) || super::super::width::width(c).unwrap_or(0) == 0 {
                continue;
            }
            for base in ['a', '\u{628}', '\u{4f60}', '\u{1f468}', '\u{1f1e6}', '\u{2764}'] {
                assert!(!continues(base, &[], c), "{:x} after {:x}", c as u32, base as u32);
                assert!(!continues(base, &['\u{fe0f}'], c), "{:x} after {:x}", c as u32, base as u32);
            }
        }
    }
}
