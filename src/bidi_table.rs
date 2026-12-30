//! Claude's table rows, visual back to logical.
//!
//! Claude runs the BiDi algorithm over a whole table row, borders and all. A
//! row whose first letter is Arabic comes out mirrored, with its inner
//! borders in the wrong columns, and in the others neighbouring Arabic cells
//! change places. Restoring each cell where it stands, as `bidi.rs` does for
//! a line of text, leaves them there. The row has to be undone as a whole.
//!
//! The visual row does not always say which way it was laid out: Latin at
//! the left edge and Arabic at the right fit both, and a number beside
//! Arabic may belong to either side of it. The rule rows of the table decide
//! then, because they show where the borders were. Without one the padding
//! does: Claude leaves one blank before a cell's text and the rest after.

use std::cmp::Reverse;

use crate::bidi::{is_number_sign as is_sign, is_rtl_script, turns_digits_arabic, unit_starts};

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
    if is_rtl_script(c) && c.is_alphabetic() {
        Class::Arabic
    } else if c.is_numeric() || matches!(c, '٫' | '٬') {
        Class::Digit
    } else if c.is_alphabetic() {
        Class::Latin
    } else {
        Class::Neutral
    }
}

/// The columns of the borders in the rule (`├───┼───┤`) next to line `row`,
/// counted from the first of them. Empty when that line is no table row or
/// its table has no rule among the `count` lines. `line` gives a line's
/// characters with their columns.
pub fn nearest_rule<I>(count: usize, row: usize, line: impl Fn(usize) -> I) -> Vec<usize>
where
    I: Iterator<Item = (usize, char)>,
{
    let bordered = |i: usize| line(i).filter(|(_, c)| *c == BORDER).count() > 1;
    if !bordered(row) {
        return Vec::new();
    }
    let rule = |i: usize| {
        let mut joints = line(i)
            .filter(|(_, c)| matches!(c, '┌'..='╋'))
            .map(|(col, _)| col);
        let first = joints.next()?;
        Some(
            std::iter::once(0)
                .chain(joints.map(|col| col - first))
                .collect(),
        )
    };
    let above = (0..row).rev().find(|&i| !bordered(i));
    let below = (row + 1..count).find(|&i| !bordered(i));
    [above, below]
        .into_iter()
        .flatten()
        .filter_map(rule)
        .find(|joints: &Vec<usize>| joints.len() > 2)
        .unwrap_or_default()
}

/// Digits the algorithm always lays out as part of right-to-left text.
fn is_arabic_number(c: char) -> bool {
    matches!(c, '٠'..='٩' | '٫' | '٬')
}

/// The logical order of a table row, as indexes into its characters. `None`
/// when `chars` is no table row of two cells or more with Arabic in it, or
/// when its cells were laid out one by one.
/// The margin and the outer borders stay where they are. `rule` is what
/// [`nearest_rule`] found: of several readings, the one with its borders
/// there is right.
pub fn logical_order(chars: &[char], rule: &[usize]) -> Option<Vec<usize>> {
    let mut borders = chars.iter().enumerate().filter(|(_, c)| **c == BORDER);
    let first = borders.next()?.0;
    borders.next()?;
    let last = borders.next_back()?.0;
    let blank = |part: &[char]| part.iter().all(|c| *c == ' ');
    if !blank(&chars[..first]) || !blank(&chars[last + 1..]) {
        return None;
    }
    let mut units: Vec<Unit> = Vec::new();
    let starts = unit_starts(chars);
    for (i, &c) in chars.iter().enumerate().take(last).skip(first + 1) {
        match units.last_mut() {
            Some(unit) if !starts[i] => unit.to = i + 1,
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
    let mut candidates = Vec::new();
    if left != Class::Arabic {
        candidates = undo_ltr(&units);
    }
    if right == Class::Arabic || left == Class::Arabic {
        candidates.extend([true, false].map(|join| undo_rtl(&units, 0, units.len(), join)));
    }
    // the first of the best
    let score = |order: &[usize]| {
        (
            on_rule(&units, order, rule),
            Reverse(stray_signs(&units, order)),
            fit(&units, order),
        )
    };
    let mut candidates = candidates.into_iter();
    let mut order = candidates.next()?;
    let mut best = score(&order);
    for other in candidates {
        let its = score(&other);
        if its > best {
            (order, best) = (other, its);
        }
    }
    // Boxes side by side are no table: each was laid out by itself, and its
    // text already starts one blank in.
    let as_sent: Vec<usize> = (0..units.len()).collect();
    if (on_rule(&units, &as_sent, rule), fit(&units, &as_sent)) > (best.0, best.2) {
        return None;
    }
    let moved = order.into_iter().flat_map(|u| units[u].from..units[u].to);
    Some((0..=first).chain(moved).chain(last..chars.len()).collect())
}

/// Undo a right-to-left stretch: reverse it, but keep what reads left to
/// right inside it. `join` settles what the blanks leave open: whether the
/// number in the cell after a Latin one was sent behind it.
fn undo_rtl(units: &[Unit], from: usize, to: usize, join: bool) -> Vec<usize> {
    let mut blocks = Vec::new();
    let mut i = from;
    while i < to {
        let end = ltr_island(units, i, to, join).unwrap_or(i + 1);
        blocks.push(i..end);
        i = end;
    }
    blocks.into_iter().rev().flatten().collect()
}

/// The end of the left-to-right island that starts at `from`, if one does.
/// After a Latin letter it runs on to the next letter or digit, over blanks
/// and borders. A number goes on over one separator, as in `12:30`. The
/// algorithm treats a number that follows Arabic otherwise than one that
/// does not: only the second keeps `-` between digits and its `%` or `$`.
fn ltr_island(units: &[Unit], from: usize, to: usize, join: bool) -> Option<usize> {
    // `at` is a digit; Arabic-Indic ones never count as European
    let follows_arabic = |at: usize| {
        is_arabic_number(units[at].c)
            || units[at..to]
                .iter()
                .find(|u| matches!(u.class, Class::Latin | Class::Arabic))
                .is_some_and(|u| turns_digits_arabic(u.c))
    };
    let signs = |at: usize| units[at..to].iter().take_while(|u| is_sign(u.c)).count();
    let start = from + signs(from);
    let class = units.get(start).filter(|_| start < to)?.class;
    let mut latin = class == Class::Latin && start == from;
    let digit = class == Class::Digit && (start == from || !follows_arabic(start));
    if !latin && !digit {
        return None;
    }
    let mut end = start + 1;
    while let Some(next) = (end..to).find(|&i| units[i].class != Class::Neutral) {
        let class = units[next].class;
        let separator = next == end + 1
            && class == Class::Digit
            && match units[end].c {
                '.' | ',' | ':' | '/' => true,
                '-' | '+' => !follows_arabic(next),
                _ => false,
            };
        if class == Class::Arabic || !(next == end || latin || separator) {
            break;
        }
        if class == Class::Digit && !separator {
            // Latin, border, number: a cell's one blank is on its left if
            // the two cells were sent left to right, else on its right
            let gap = &units[end..next];
            if let Some(border) = gap.iter().rposition(|u| u.c == BORDER) {
                let blanks = |part: &[Unit]| part.iter().filter(|u| u.c == ' ').count();
                let (before, after) = (blanks(&gap[..border]), blanks(&gap[border..]));
                if after > 1 || (before == 1 && !join) {
                    break;
                }
            }
        }
        latin |= class == Class::Latin;
        end = next + 1;
    }
    if units[end - 1].class == Class::Digit && (latin || !follows_arabic(end - 1)) {
        end += signs(end);
    }
    Some(end)
}

/// Undo a left-to-right row, in which every stretch of Arabic between Latin
/// letters was laid out right to left. The numbers left of a stretch belong
/// before it, or any of them ends it: `10 ىلإ` is `10 إلى` or `إلى 10`.
/// These are all the readings, the one that takes in no number first.
fn undo_ltr(units: &[Unit]) -> Vec<Vec<usize>> {
    // more than any real row has; past it a number stays before its stretch
    const MOST: usize = 64;
    let mut readings = Vec::new();
    let mut open = vec![(0, Vec::with_capacity(units.len()))];
    while let Some((at, mut order)) = open.pop() {
        let next = (at..units.len()).find(|&i| {
            matches!(units[i].class, Class::Arabic | Class::Digit)
                && (i == at || units[i - 1].class != Class::Digit)
        });
        let Some(start) = next else {
            order.extend(at..units.len());
            readings.push(order);
            continue;
        };
        order.extend(at..start);
        let (short, long) = stretch(units, start);
        let mut ends = [short, long.filter(|_| long != short)];
        if short.is_none() {
            // the number as part of the left-to-right text
            ends[0] = Some(start);
        }
        let room = readings.len() + open.len() < MOST;
        let ends = ends.into_iter().flatten().take(if room { 2 } else { 1 });
        let taken: Vec<_> = ends
            .map(|end| {
                let mut order = order.clone();
                if end > start {
                    order.extend(undo_rtl(units, start, end, true));
                    return (end, order);
                }
                let number = units[start..]
                    .iter()
                    .take_while(|u| u.class == Class::Digit);
                let end = start + number.count();
                order.extend(start..end);
                (end, order)
            })
            .collect();
        open.extend(taken.into_iter().rev());
    }
    readings
}

/// Where a right-to-left stretch that starts at `start` can end. The first
/// end is that of a stretch with no European number in it. The second is for
/// one that has them: they need an Arabic letter on their right, which came
/// before them.
fn stretch(units: &[Unit], start: usize) -> (Option<usize>, Option<usize>) {
    let latin = (start..units.len())
        .find(|&i| units[i].class == Class::Latin)
        .unwrap_or(units.len());
    let european = |i: usize| units[i].class == Class::Digit && !is_arabic_number(units[i].c);
    // from `from` on, up to the next European number
    let plain = |from: usize| {
        let stop = (from..latin).find(|&i| european(i)).unwrap_or(latin);
        (from..stop)
            .rfind(|&i| units[i].class != Class::Neutral)
            .map(|i| i + 1)
    };
    let letter = (start..latin).rfind(|&i| units[i].class == Class::Arabic);
    let long = letter.and_then(plain);
    let short = plain(start);
    let letters = |end: usize| units[start..end].iter().any(|u| u.class == Class::Arabic);
    if short.is_some_and(letters) {
        // numbers between two Arabic letters are never left out
        (long, None)
    } else {
        (short, long)
    }
}

/// Whether the borders of a reading are in the columns of the rule.
fn on_rule(units: &[Unit], order: &[usize], rule: &[usize]) -> bool {
    let inner = order
        .iter()
        .enumerate()
        .filter(|(_, u)| units[**u].c == BORDER)
        .map(|(at, _)| at + 1);
    std::iter::once(0)
        .chain(inner)
        .chain([units.len() + 1])
        .eq(rule.iter().copied())
}

/// Percent and currency signs a reading puts right after an Arabic letter.
/// They belong to a number.
fn stray_signs(units: &[Unit], order: &[usize]) -> usize {
    order
        .windows(2)
        .filter(|w| units[w[0]].class == Class::Arabic && is_sign(units[w[1]].c))
        .count()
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
        restored_by(sent, &[])
    }

    fn restored_by(sent: &str, rule: &[usize]) -> Option<String> {
        let chars: Vec<char> = sent.chars().collect();
        logical_order(&chars, rule).map(|order| {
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
            &["שלום ", "קובץ עברי"],
            &["עברית   ", "привет мир", "你好"],
            &["Rust", "מ־50% עד 100%  ", "15  "],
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

    /// Every row of three of these cells, padded as Claude pads them. Some
    /// rows say too little to be undone for certain; whatever comes out must
    /// still be a row that Claude would have sent this way.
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
            "من 5 إلى 10",
            "من 100% إلى 225%",
            "15% نص",
            "2026-12-28",
            "نص 12-28",
            "$5",
            "12:30",
            "٢٥٪",
            "من ٥ إلى ١٠",
        ];
        let n = words.len();
        let (mut rows, mut alone, mut ruled) = (0, 0, 0);
        for i in 0..n.pow(3) {
            let cells = [i % n, i / n % n, i / n / n].map(|w| format!("{:<17}", words[w]));
            let row = format!("│ {} │", cells.join(" │ "));
            let sent = as_claude(&row);
            let Some(got) = restored(&sent) else {
                assert!(
                    !row.chars().any(|c| class_of(c) == Class::Arabic),
                    "{row:?}"
                );
                continue;
            };
            assert_eq!(as_claude(&got), sent, "{row:?} came out as {got:?}");
            rows += 1;
            alone += usize::from(got == row);
            let got = restored_by(&sent, &[0, 20, 40, 60])
                .unwrap_or_else(|| panic!("{row:?} sent as {sent:?}"));
            assert_eq!(as_claude(&got), sent, "{row:?} came out as {got:?}");
            let columns: Vec<_> = got
                .match_indices(BORDER)
                .map(|(b, _)| got[..b].chars().count())
                .collect();
            assert_eq!(columns, [0, 20, 40, 60], "{row:?} came out as {got:?}");
            ruled += usize::from(got == row);
        }
        eprintln!("{rows} rows: {alone} exact alone, {ruled} with a rule");
        assert!(alone * 100 >= rows * 94 && ruled * 100 >= rows * 98);
    }

    /// Found on a PC with Claude Code 2.1.358.
    #[test]
    fn a_number_that_ends_a_cell_stays_in_it() {
        let sent = "  │ I    │ 225 ىلإ %100 نم │           ريبكت% │";
        let logical = "  │ I    │ تكبير           │ من 100% إلى 225% │";
        assert_eq!(restored(sent).as_deref(), Some(logical));
        // no sign to go by: only the rule tells
        let row = "│ I │ تكبير       │ من 5 إلى 10 │";
        let sent = as_claude(row);
        let lines = ["● ┌───┬─────────────┬─────────────┐", &sent, &sent];
        let rule = nearest_rule(3, 2, |i| lines[i].chars().enumerate());
        assert_eq!(rule, [0, 4, 18, 32]);
        assert_eq!(restored_by(&sent, &rule).as_deref(), Some(row));
    }

    #[test]
    fn only_a_rule_of_the_same_table_counts() {
        let rule_at =
            |lines: &[&str], row| nearest_rule(lines.len(), row, |i| lines[i].chars().enumerate());
        assert_eq!(rule_at(&["│ a │ b │", "├───┼───┤"], 0), [0, 4, 8]);
        assert!(rule_at(&["├───┼───┤", "text", "│ a │ b │"], 2).is_empty());
        assert!(rule_at(&["├───┼───┤", "text"], 1).is_empty());
        assert!(rule_at(&["─────────", "│ a │ b │"], 1).is_empty());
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
