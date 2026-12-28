//! Claude's table rows, visual back to logical.
//!
//! Claude runs the BiDi algorithm over a whole table row, borders and all. A
//! row whose first letter is Arabic comes out mirrored, with its inner
//! borders in the wrong columns, and in the others neighbouring Arabic cells
//! change places. Restoring each cell where it stands, as `bidi.rs` does for
//! a line of text, leaves them there. The row has to be undone as a whole.
//!
//! The visual row does not always say which way it was laid out: Latin at
//! the left edge and Arabic at the right fit both. The padding decides then,
//! because Claude leaves one blank before a cell's text and the rest after.

use crate::bidi::{is_arabic_letter, is_combining};

const BORDER: char = '│';

#[derive(Clone, Copy, PartialEq)]
enum Class {
    Latin,
    Digit,
    Arabic,
    Neutral,
}

/// A character with the marks on it: what the reordering moves.
struct Unit {
    c: char,
    class: Class,
    /// Where its characters are in the row.
    from: usize,
    to: usize,
}

fn class_of(c: char) -> Class {
    if is_arabic_letter(c) && c.is_alphabetic() {
        Class::Arabic
    } else if c.is_numeric() {
        Class::Digit
    } else if c.is_alphabetic() {
        Class::Latin
    } else {
        Class::Neutral
    }
}

/// The logical order of a table row, as indexes into its characters. `None`
/// when `chars` is no table row of two cells or more with Arabic in it, or
/// when its cells were laid out one by one.
/// The margin and the outer borders stay where they are.
pub fn logical_order(chars: &[char]) -> Option<Vec<usize>> {
    let mut borders = chars.iter().enumerate().filter(|(_, c)| **c == BORDER);
    let first = borders.next()?.0;
    borders.next()?;
    let last = borders.next_back()?.0;
    let blank = |part: &[char]| part.iter().all(|c| *c == ' ');
    if !blank(&chars[..first]) || !blank(&chars[last + 1..]) {
        return None;
    }
    let mut units: Vec<Unit> = Vec::new();
    for (i, &c) in chars.iter().enumerate().take(last).skip(first + 1) {
        match units.last_mut() {
            Some(unit) if is_combining(c) => unit.to = i + 1,
            _ => units.push(Unit {
                c,
                class: class_of(c),
                from: i,
                to: i + 1,
            }),
        }
    }
    let mut strong = units
        .iter()
        .map(|u| u.class)
        .filter(|c| matches!(c, Class::Latin | Class::Arabic));
    let left = strong.next()?;
    let right = strong.next_back().unwrap_or(left);
    if !units.iter().any(|u| u.class == Class::Arabic) {
        return None;
    }
    let order = if left == Class::Arabic {
        undo_rtl(&units, 0, units.len())
    } else {
        let mut best = undo_ltr(&units, false);
        let mut candidates = vec![undo_ltr(&units, true)];
        if right == Class::Arabic {
            candidates.push(undo_rtl(&units, 0, units.len()));
        }
        for order in candidates {
            if fit(&units, &order) > fit(&units, &best) {
                best = order;
            }
        }
        best
    };
    // Boxes side by side are no table: each was laid out by itself, and its
    // text already starts one blank in.
    let as_sent: Vec<usize> = (0..units.len()).collect();
    if fit(&units, &as_sent) > fit(&units, &order) {
        return None;
    }
    let moved = order.into_iter().flat_map(|u| units[u].from..units[u].to);
    Some((0..=first).chain(moved).chain(last..chars.len()).collect())
}

/// Undo a right-to-left stretch: reverse it, but keep what reads left to
/// right inside it.
fn undo_rtl(units: &[Unit], from: usize, to: usize) -> Vec<usize> {
    let mut blocks = Vec::new();
    let mut i = from;
    while i < to {
        let end = match units[i].class {
            Class::Latin | Class::Digit => ltr_island(units, i, to),
            _ => i + 1,
        };
        blocks.push(i..end);
        i = end;
    }
    blocks.into_iter().rev().flatten().collect()
}

/// The end of the left-to-right island that starts at `from`. After a Latin
/// letter it runs on to the next letter or digit, over blanks and borders. A
/// number alone goes on only over one separator, as in `2026-12-28`.
fn ltr_island(units: &[Unit], from: usize, to: usize) -> usize {
    let mut latin = false;
    let mut end = from;
    while end < to {
        let next = (end..to).find(|&i| units[i].class != Class::Neutral);
        let Some(next) = next.filter(|&i| units[i].class != Class::Arabic) else {
            break;
        };
        let separator = next == end + 1
            && units[next].class == Class::Digit
            && matches!(units[end].c, '.' | ',' | ':' | '/' | '-' | '+');
        if !(next == end || latin || separator) {
            break;
        }
        latin |= units[next].class == Class::Latin;
        end = next + 1;
    }
    end
}

/// Undo a left-to-right row: every stretch from an Arabic letter to the last
/// one before Latin was laid out right to left. A number left of such a
/// stretch may belong before it or, with `numbers`, after it.
fn undo_ltr(units: &[Unit], numbers: bool) -> Vec<usize> {
    let mut order = Vec::with_capacity(units.len());
    let mut i = 0;
    while i < units.len() {
        let opens = match units[i].class {
            Class::Arabic => true,
            Class::Digit => numbers,
            _ => false,
        };
        let end = opens
            .then(|| {
                (i..units.len())
                    .take_while(|&j| units[j].class != Class::Latin)
                    .filter(|&j| units[j].class == Class::Arabic)
                    .last()
            })
            .flatten()
            .map_or(i + 1, |last| last + 1);
        order.extend(undo_rtl(units, i, end));
        i = end;
    }
    order
}

/// How well the cells of a candidate look like cells Claude padded.
fn fit(units: &[Unit], order: &[usize]) -> usize {
    order
        .split(|&u| units[u].c == BORDER)
        .map(|cell| {
            let blank = |u: &&usize| units[**u].c == ' ';
            let lead = cell.iter().take_while(blank).count();
            let trail = cell.iter().rev().take_while(blank).count();
            match lead {
                1 => 2,
                _ => usize::from(lead <= trail),
            }
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn restored(sent: &str) -> Option<String> {
        let chars: Vec<char> = sent.chars().collect();
        logical_order(&chars).map(|order| {
            let mut all = order.clone();
            all.sort_unstable();
            assert!(all.into_iter().eq(0..chars.len()), "{sent:?}");
            order.into_iter().map(|i| chars[i]).collect()
        })
    }

    /// What Claude does to a row: the standard algorithm, over all of it.
    fn as_claude(logical: &str) -> String {
        let info = unicode_bidi::BidiInfo::new(logical, None);
        let para = &info.paragraphs[0];
        info.reorder_line(para, para.range.clone()).into_owned()
    }

    /// Rows as Claude Code 2.1.358 sent them.
    #[test]
    fn recorded_rows_come_back_with_their_borders_in_line() {
        for (sent, logical) in [
            (
                "  │             فصولا             │ ةادألا │",
                "  │ الأداة │             الوصف             │",
            ),
            (
                "  │ Claude │ ةيفرطلا لخاد لمعي يجمرب دعاسم │",
                "  │ Claude │ مساعد برمجي يعمل داخل الطرفية │",
            ),
            (
                "  │  Rust ةغلب ةبوتكم ةيبرع ةيفرط │   نايب │",
                "  │ بيان   │ طرفية عربية مكتوبة بلغة Rust  │",
            ),
        ] {
            assert_eq!(restored(sent).as_deref(), Some(logical));
        }
    }

    #[test]
    fn a_row_undoes_what_the_algorithm_did() {
        for cells in [
            &["بيان   ", "طرفية"][..],
            &["Claude", "مساعد ", "عربي"],
            &["بيان", "Claude Code", "Rust 2", "نص"],
            &["2026-12-28", "تاريخ"],
            &["عدد", "15   ", "وحدة"],
            &["Rust", "سرعة عالية   ", "15  "],
            &["العنوان", "الوصف", "الحالة"],
        ] {
            let row = format!("│ {} │", cells.join(" │ "));
            let sent = as_claude(&row);
            assert_eq!(restored(&sent).as_deref(), Some(row.as_str()), "{sent:?}");
        }
    }

    /// In the grid a mark sits on its letter, whichever way the row runs.
    #[test]
    fn marks_stay_on_their_letters() {
        assert_eq!(
            restored("│ ةلاح │ دمَحمُ │").as_deref(),
            Some("│ مُحمَد │ حالة │")
        );
    }

    /// Every table of up to three of these cells, padded as Claude pads
    /// them. Some rows say too little to be undone for certain; whatever
    /// comes out must still be a row that Claude would have sent this way.
    #[test]
    fn what_comes_out_would_have_been_sent_the_same_way() {
        let words = [
            "بيان",
            "نص عربي",
            "Claude",
            "a b",
            "15",
            "لغة Rust",
            "Rust لغة",
        ];
        let (mut rows, mut exact) = (0, 0);
        for n in 0..words.len().pow(3) {
            let cells = [n % 7, n / 7 % 7, n / 49].map(|w| format!("{:<9}", words[w]));
            let row = format!("│ {} │", cells.join(" │ "));
            let sent = as_claude(&row);
            let Some(got) = restored(&sent) else {
                assert!(!row.chars().any(is_arabic_letter));
                continue;
            };
            assert_eq!(as_claude(&got), sent, "{row:?} came out as {got:?}");
            rows += 1;
            exact += usize::from(got == row);
        }
        eprintln!("{exact} of {rows} rows exact");
        assert!(exact * 100 >= rows * 90, "{exact} of {rows}");
    }

    #[test]
    fn other_rows_are_left_to_the_line_rule() {
        for row in [
            "│ ابحرم │",
            "├────┼────┤",
            "│ a │ b │",
            "x │ ابحرم │ b │",
            "ملاع ابحرم",
            // two boxes side by side, one of them empty
            "│             │ ابحرم       │",
            "│ ملاع        │ ابحرم       │",
        ] {
            assert_eq!(restored(row), None, "{row:?}");
        }
    }
}
