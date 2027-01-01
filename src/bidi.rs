//! Claude mode: reverse UAX#9 rule L2 — visual back to logical.
//!
//! Claude Code (Ink) applies BiDi itself on Windows and emits Arabic in
//! REVERSED, VISUAL order. Feeding that to a shaping engine that applies
//! BiDi again produces mangled text. These functions restore logical order
//! so cosmic-text's own BiDi then renders correctly. Ported line-for-line
//! from EasyTer, where this logic carried daily Arabic Claude sessions.
//! (PowerShell itself emits logical order — this only runs for Claude.)

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

/// Arabic LETTERS only: Arabic-Indic and Persian digits are numbers — like
/// 0-9 they form weak LTR runs and must keep digit order (١٧٥ stays ١٧٥).
pub fn is_arabic_letter(c: char) -> bool {
    let o = c as u32;
    if (0x0660..=0x0669).contains(&o) || (0x06F0..=0x06F9).contains(&o) {
        return false;
    }
    matches!(o,
        0x0600..=0x06FF | 0x0750..=0x077F | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
}

/// Letters of the scripts UAX#9 lays out right to left: Arabic, Hebrew,
/// Syriac, Thaana, NKo. Claude reorders all of them, not only Arabic.
pub(crate) fn is_rtl_script(c: char) -> bool {
    // asked of every cell of a screen, and most hold ASCII
    if c < '\u{590}' {
        return false;
    }
    let nko_digit = matches!(c, '\u{07C0}'..='\u{07C9}');
    is_arabic_letter(c) || (crate::render::is_rtl(c) && !c.is_numeric() && !nko_digit)
}

/// Combining marks (Arabic tashkeel, Hebrew points, generic): must travel
/// WITH their base character when reversing, or shadda, tanwin and niqqud
/// land on the wrong letter.
pub(crate) fn is_combining(c: char) -> bool {
    matches!(c as u32,
        0x0300..=0x036F | 0x0610..=0x061A | 0x064B..=0x065F | 0x0670
        | 0x06D6..=0x06DC | 0x06DF..=0x06E4 | 0x06E7..=0x06E8 | 0x06EA..=0x06ED
        | 0x08D3..=0x08FF
        // Hebrew points and accents, without the maqaf and the other
        // punctuation between them
        | 0x0591..=0x05BD | 0x05BF | 0x05C1..=0x05C2 | 0x05C4..=0x05C5 | 0x05C7
        // Syriac, Thaana, NKo
        | 0x0711 | 0x0730..=0x074A | 0x07A6..=0x07B0 | 0x07EB..=0x07F3)
}

/// A character that belongs to the one before it: a mark, a joiner
/// (`می‌خواهم` has one that is seen only as a gap), what picks an emoji's look
/// or skin.
fn is_glue(c: char) -> bool {
    is_combining(c)
        || matches!(c as u32,
            0x200C..=0x200D | 0x20E3 | 0xFE00..=0xFE0F | 0x1F3FB..=0x1F3FF | 0xE0020..=0xE007F)
}

/// Where the characters that readers see begin. Claude moves each as one: a
/// letter with its marks, a flag of two letters, a family of four people.
pub(crate) fn unit_starts(chars: &[char]) -> Vec<bool> {
    let mut starts: Vec<bool> = chars.iter().map(|&c| !is_glue(c)).collect();
    let mut flag = false;
    for i in 1..chars.len() {
        let letter = |c: char| matches!(c, '\u{1F1E6}'..='\u{1F1FF}');
        // the second letter of a flag, and what a joiner ties to an emoji
        flag = !flag && letter(chars[i - 1]) && letter(chars[i]);
        let tied = chars[i - 1] == '\u{200D}' && !chars[i].is_alphanumeric();
        starts[i] &= !flag && !tied;
    }
    starts
}

/// Reverse character order keeping each base char glued to its combining
/// marks — a plain reverse would put marks before their base.
/// `origin[i]` is the caller's index of `chars[i]`; it travels with the
/// char so a later hit-test can point a displayed glyph back at the cell
/// Claude actually stored.
fn rev_indexed(chars: &[char], origin: &[usize]) -> (Vec<char>, Vec<usize>) {
    let mut units: Vec<Vec<usize>> = Vec::new();
    for (i, starts) in unit_starts(chars).into_iter().enumerate() {
        if !starts {
            if let Some(last) = units.last_mut() {
                last.push(i);
                continue;
            }
        }
        units.push(vec![i]);
    }
    units.reverse();
    let mut out_c = Vec::with_capacity(chars.len());
    let mut out_o = Vec::with_capacity(chars.len());
    for unit in units {
        for i in unit {
            out_c.push(chars[i]);
            out_o.push(origin[i]);
        }
    }
    (out_c, out_o)
}

#[cfg(test)]
fn rev_clusters(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let origin: Vec<usize> = (0..chars.len()).collect();
    rev_indexed(&chars, &origin).0.into_iter().collect()
}

/// Did Claude lay this line out as an RTL paragraph (reversing all of it)?
///
/// Claude picks the base from the line's first strong letter, as UAX#9
/// does. On screen an LTR line starts (left edge) with its logical start
/// and an RTL line ends (right edge) with it, which fixes two cases:
/// Arabic at both strong edges is RTL, Latin at both is LTR — however the
/// letters are counted. Latin then Arabic could be either: `D:\الكتابة`
/// (LTR) or `git status` closing an Arabic sentence (RTL). Arabic glued to
/// the Latin before it by a path separator is a path, so LTR (a colon or
/// other punctuation can end an Arabic sentence just as well); otherwise
/// the majority of letters decides, as it always has.
pub fn line_is_rtl_visual(text: &str) -> bool {
    let (mut ar, mut lt) = (0usize, 0usize);
    let (mut first_arabic, mut last_arabic) = (None, None);
    let mut glued = false;
    let mut prev = ' ';
    for ch in text.chars() {
        if is_rtl_script(ch) {
            if ar == 0 && first_arabic == Some(false) && matches!(prev, '\\' | '/') {
                glued = true;
            }
            ar += 1;
            first_arabic.get_or_insert(true);
            last_arabic = Some(true);
        } else if is_ltr_letter(ch) {
            lt += 1;
            first_arabic.get_or_insert(false);
            last_arabic = Some(false);
        }
        prev = ch;
    }
    let latin_then_arabic = (first_arabic, last_arabic) == (Some(false), Some(true));
    if let Some(rtl) = latin_then_arabic.then(|| learned_base(text)).flatten() {
        return rtl;
    }
    let stop = text.trim_end().chars().next_back();
    match (first_arabic, last_arabic) {
        // A Latin island cannot change an Arabic paragraph into an English
        // paragraph merely by growing.
        (Some(true), Some(true)) => true,
        // `$ cd D:\الكتابة && ls`: an RTL line would end on Arabic.
        (Some(false), Some(false)) => false,
        (Some(false), Some(true)) if glued => false,
        (Some(false), Some(true)) if matches!(stop, Some('.' | '!' | '?' | ':' | '…' | '،')) => {
            false
        }
        _ => ar > 0 && ar >= lt,
    }
}

/// Directions the input box gave away, by [`base_key`]: true is RTL. The row
/// is looked up again once the caret has left it, in the message Claude
/// prints from it, and when it is copied, read out or settled, so one memory
/// serves them all.
static LEARNED: LazyLock<Mutex<HashMap<String, bool>>> = LazyLock::new(Mutex::default);
/// Typed rows, far more than a day's worth.
const LEARNED_MAX: usize = 10_000;

/// A row whichever way it is asked about: without its prompt, its margins and
/// its marks, and with the digits the painter may have replaced.
fn base_key(text: &str) -> String {
    text.trim_start_matches(|c: char| c.is_whitespace() || matches!(c, '❯' | '>'))
        .trim_end()
        .chars()
        .filter(|c| !is_combining(*c))
        .map(|c| match c as u32 {
            d @ 0x0660..=0x0669 => char::from(b'0' + (d - 0x0660) as u8),
            _ => c,
        })
        .collect()
}

pub(crate) fn learned_base(text: &str) -> Option<bool> {
    let known = LEARNED.lock().unwrap_or_else(|e| e.into_inner());
    if known.is_empty() {
        return None;
    }
    known.get(&base_key(text)).copied()
}

/// Remember the direction Claude laid `text`, a visual row, out in.
pub(crate) fn learn_base(text: &str, rtl: bool) {
    let mut known = LEARNED.lock().unwrap_or_else(|e| e.into_inner());
    if known.len() >= LEARNED_MAX {
        known.clear();
    }
    known.insert(base_key(text), rtl);
}

/// Reverse L2 for an RTL-base line: reverse the whole line, then re-reverse
/// the left-to-right islands in it (Latin text, numbers).
/// The second vec is the index of each output char in `chars`.
fn unbidi_indexed(chars: &[char]) -> (Vec<char>, Vec<usize>) {
    let origin: Vec<usize> = (0..chars.len()).collect();
    let (rev, rev_i) = rev_indexed(chars, &origin);
    let mut out = Vec::with_capacity(rev.len());
    let mut out_i = Vec::with_capacity(rev.len());
    let mut i = 0;
    // digits after an Arabic letter are Arabic numbers to the algorithm;
    // after a Hebrew one they stay European
    let mut after_arabic = false;
    // brackets of the line itself still open: the next `)` closes one
    let mut open = 0usize;
    while i < rev.len() {
        if let Some(j) =
            latin_island_end(&rev, i, open > 0).or_else(|| number_end(&rev, i, after_arabic))
        {
            let (island, island_i) = rev_indexed(&rev[i..j], &rev_i[i..j]);
            out.extend(island);
            out_i.extend(island_i);
            after_arabic &= !rev[i..j].iter().any(|&c| is_ltr_letter(c));
            i = j;
        } else {
            if is_rtl_letter(rev[i]) && !is_combining(rev[i]) {
                after_arabic = turns_digits_arabic(rev[i]);
            }
            match rev[i] {
                '(' | '[' | '{' => open += 1,
                ')' | ']' | '}' => open = open.saturating_sub(1),
                _ => {}
            }
            out.push(rev[i]);
            out_i.push(rev_i[i]);
            i += 1;
        }
    }
    (out, out_i)
}

/// An Arabic comma is a neutral, like any other punctuation.
fn is_rtl_letter(c: char) -> bool {
    is_rtl_script(c) && c != '،'
}

/// The numbers after this letter are Arabic ones to the algorithm, whose
/// dashes and percent signs are punctuation. After Hebrew and NKo they are
/// not: `2026-12-28` and `50%` stay whole there.
pub(crate) fn turns_digits_arabic(c: char) -> bool {
    is_rtl_script(c)
        && !matches!(c, '\u{0590}'..='\u{05FF}' | '\u{07C0}'..='\u{07FF}' | '\u{FB1D}'..='\u{FB4F}')
}

/// What the algorithm calls a European number terminator.
pub(crate) fn is_number_sign(c: char) -> bool {
    matches!(c, '%' | '٪' | '#' | '$' | '¢'..='¥' | '°' | '±' | '‰' | '₠'..='⃀' | '−')
}

/// A letter of any left-to-right script: Latin, Cyrillic, Greek, Han, …
fn is_ltr_letter(c: char) -> bool {
    c.is_alphabetic() && !crate::render::is_rtl(c) && !is_combining(c)
}

/// The direction UAX#9 gives a line of the interface: its first letter's.
pub(crate) fn starts_rtl(text: &str) -> Option<bool> {
    (text.chars()).find_map(|c| match is_rtl_script(c) {
        true => Some(true),
        false => is_ltr_letter(c).then_some(false),
    })
}

fn is_digit(c: char) -> bool {
    matches!(c, '0'..='9' | '٠'..='٩' | '۰'..='۹')
}

/// The end of the Latin text that starts at `from` of a reversed line: up to
/// the last Latin letter before an Arabic one, whatever punctuation stands
/// between, so `config.txt` and `Claude Code (Rust)` stay whole while the
/// full stop after them is the sentence's. A number that follows Latin text
/// belongs to it. Claude does not mirror brackets, so a pair that belongs to
/// the Latin reads backwards here, `)…(`, and any other bracket ends it.
/// `bracketed`: the line has a bracket open in front of `from`.
fn latin_island_end(rev: &[char], from: usize, bracketed: bool) -> Option<usize> {
    // `test 50%`: the sign goes with the number, and both with the word
    let signs = rev[from..]
        .iter()
        .take_while(|c| is_number_sign(**c))
        .count();
    if signs > 0 {
        let end = latin_island_end(rev, from + signs, bracketed)
            .filter(|_| rev[from + signs].is_ascii_digit())?;
        let word = rev[from..end].iter().any(|c| is_ltr_letter(*c));
        return word.then_some(end);
    }
    if from >= rev.len() {
        return None;
    }
    if !is_ltr_letter(rev[from]) && !is_digit(rev[from]) && !matches!(rev[from], ')' | ']' | '}') {
        return None;
    }
    let mut end = None;
    let mut depth = 0usize;
    for (i, &c) in rev.iter().enumerate().skip(from) {
        if is_rtl_letter(c) {
            break;
        }
        match c {
            ')' | ']' | '}' => {
                let inside = rev[i + 1..]
                    .iter()
                    .take_while(|&&c| !is_rtl_letter(c) && !matches!(c, '(' | '[' | '{'));
                let len = inside.clone().count();
                let closed = matches!(rev.get(i + 1 + len), Some('(' | '[' | '{'));
                if (bracketed && depth == 0)
                    || !closed
                    || !inside.into_iter().any(|&c| is_ltr_letter(c) || is_digit(c))
                {
                    break;
                }
                depth += 1;
            }
            '(' | '[' | '{' if depth == 0 => break,
            '(' | '[' | '{' => depth -= 1,
            _ if depth == 0
                && (is_ltr_letter(c) || ((is_digit(c) || is_glue(c)) && end == Some(i))) =>
            {
                end = Some(i + 1);
            }
            _ => {}
        }
    }
    end
}

/// The end of the number that starts at `from` of a reversed line. `12:30`
/// and `3.5` are one number. `2026-12-28` and `50%` are one only when no
/// Arabic letter comes before them: after one the dashes and the signs are
/// punctuation, and the date was sent as `28-12-2026`.
fn number_end(rev: &[char], from: usize, after_arabic: bool) -> Option<usize> {
    let signs = |at: usize| match after_arabic {
        true => 0,
        false => rev[at..].iter().take_while(|c| is_number_sign(**c)).count(),
    };
    let first = from + signs(from);
    if !rev.get(first).is_some_and(|c| is_digit(*c)) {
        return None;
    }
    let european = !matches!(rev[first], '٠'..='٩');
    if first > from && !european {
        return None;
    }
    let mut i = first + 1;
    while let Some(&c) = rev.get(i) {
        let joins = matches!(c, '.' | ',' | ':' | '/') || (matches!(c, '-' | '+') && !after_arabic);
        if !is_digit(c) && !(joins && rev.get(i + 1).is_some_and(|c| is_digit(*c))) {
            break;
        }
        i += 1;
    }
    Some(if european { i + signs(i) } else { i })
}

#[cfg(test)]
fn unbidi_rtl_line(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    unbidi_indexed(&chars).0.into_iter().collect()
}

/// LTR-base line with Arabic in it (an English sentence quoting Arabic, or
/// Arabic after an English word): undo each right-to-left run in place and
/// leave the rest. A run goes from one Arabic letter to the last one before a
/// Latin letter, with the punctuation, brackets and numbers between them:
/// they were moved together, and only the numbers kept their digits in order.
fn reverse_arabic_indexed(chars: &[char]) -> (Vec<char>, Vec<usize>) {
    let mut out = Vec::with_capacity(chars.len());
    let mut out_i = Vec::with_capacity(chars.len());
    let mut i = 0;
    // brackets of the line itself still open: the next `)` closes one
    let mut open = 0usize;
    while i < chars.len() {
        let closes = open > 0 && matches!(chars[i], ')' | ']' | '}');
        if let Some(end) = (!closes).then(|| rtl_run_end(chars, i, open > 0)).flatten() {
            let (run, run_i) = unbidi_indexed(&chars[i..end]);
            out.extend(run);
            out_i.extend(run_i.into_iter().map(|k| k + i));
            i = end;
        } else {
            open += usize::from(matches!(chars[i], '(' | '[' | '{'));
            open -= usize::from(closes);
            out.push(chars[i]);
            out_i.push(i);
            i += 1;
        }
    }
    (out, out_i)
}

/// The end of the right-to-left run of an LTR line that starts at `from`.
///
/// Brackets show whether they are in the run: Claude does not mirror them, so
/// a pair that moved reads `)…(` and one that belongs to the line `(…)`. An
/// Arabic comma is a neutral, and at the edge of a run it is the line's too.
/// `bracketed`: the line has a bracket open in front of `from`.
fn rtl_run_end(chars: &[char], from: usize, bracketed: bool) -> Option<usize> {
    let moved = |c: char| matches!(c, ')' | ']' | '}');
    if !is_rtl_letter(chars[from]) && !moved(chars[from]) {
        return None;
    }
    let mut end = None;
    // where the run ended before each bracket still open
    let mut open: Vec<Option<usize>> = Vec::new();
    for (i, &c) in chars.iter().enumerate().skip(from) {
        if is_rtl_letter(c) || (is_glue(c) && end == Some(i)) {
            end = Some(i + 1);
        } else if moved(c) {
            open.push(end);
        } else if matches!(c, '(' | '[' | '{') {
            match open.pop() {
                // no Arabic between them: not a pair
                Some(before) if before == end => return before,
                Some(None) => end = Some(i + 1),
                Some(_) => {}
                // `(` still being typed has no partner and moved with the text
                None if chars[i..].iter().any(|&c| moved(c)) => break,
                None => {}
            }
        } else if is_ltr_letter(c) {
            break;
        }
    }
    match open.first() {
        // it closes the line's bracket, or starts nothing: stop in front of it
        Some(&before) if bracketed || before.is_none() => before,
        _ => end,
    }
}

/// The list marker Claude put in front of a line, with the blank after it.
///
/// Claude reverses an item's text and then adds `1. `, `- ` or `● ` on the
/// left, so the marker is the logical start and not the end of the sentence.
/// A sentence ending in `1.` cannot be taken for one: it arrives as `.1`.
/// The input box is not a list: see [`restore_field_map`].
fn list_marker(chars: &[char]) -> Option<(usize, usize)> {
    let from = chars.iter().position(|c| *c != ' ')?;
    let mut to = from;
    // `● 1. ` when an answer opens with a list
    while let Some(len) = one_marker(&chars[to..]) {
        to += len;
    }
    (to > from).then_some((from, to))
}

/// Length of the marker `chars` starts with, its blank included.
fn one_marker(chars: &[char]) -> Option<usize> {
    let digits = chars.iter().take_while(|c| c.is_ascii_digit()).count();
    let len = match chars.get(digits)? {
        '.' | ')' if (1..=3).contains(&digits) => digits + 1,
        '-' | '*' | '•' | '◦' | '▪' | '●' | '⏺' if digits == 0 => 1,
        _ => return None,
    };
    (chars.get(len) == Some(&' ')).then_some(len + 1)
}

/// Convert Claude's visual line to logical, and record where each output
/// char sat in `text`. Mouse hit-testing needs the index: the shaped glyph
/// is in restored order, the grid cell is still Claude's visual column.
/// None = leave unchanged.
pub fn restore_bidi_map(text: &str) -> Option<(String, Vec<usize>)> {
    restore_row_map(text, &[])
}

/// [`restore_bidi_map`] for a row that may belong to a table, whose
/// borders are at `rule` ([`crate::bidi_table::nearest_rule`]).
pub fn restore_row_map(text: &str, rule: &[usize]) -> Option<(String, Vec<usize>)> {
    let chars: Vec<char> = text.chars().collect();
    if let Some(order) = crate::bidi_table::logical_order(&chars, rule) {
        return Some((order.iter().map(|&i| chars[i]).collect(), order));
    }
    restore_map(text, true)
}

/// [`restore_bidi_map`] for one field of a row laid out in columns, which
/// starts at grid column `col`. A field starts at its first letter, except
/// in Claude's input box, where it starts at the caret's blank. A dash on
/// the left is the end of what is being typed there, not a list marker.
pub fn restore_field_map(text: &str, col: usize) -> Option<(String, Vec<usize>)> {
    restore_map(text, col == 0 || !text.starts_with(' '))
}

fn restore_map(text: &str, markers: bool) -> Option<(String, Vec<usize>)> {
    let chars: Vec<char> = text.chars().collect();
    if line_is_rtl_visual(text) {
        if let Some((from, to)) = markers.then(|| list_marker(&chars)).flatten() {
            // marker, item, margin: the margin ends up past the text, where
            // reversing the whole line puts it too
            let (item, item_i) = unbidi_indexed(&chars[to..]);
            let order = (from..to)
                .chain(item_i.into_iter().map(|i| i + to))
                .chain(0..from);
            let mut out: String = chars[from..to].iter().collect();
            out.extend(item);
            out.extend(&chars[..from]);
            return Some((out, order.collect()));
        }
        let (out, idx) = unbidi_indexed(&chars);
        return Some((out.into_iter().collect(), idx));
    }
    if chars.iter().copied().any(is_rtl_script) {
        let (out, idx) = reverse_arabic_indexed(&chars);
        return Some((out.into_iter().collect(), idx));
    }
    None
}

/// `text`, a few words in logical order, as Claude lays them out in a
/// right-to-left row and in a left-to-right one. Empty when nothing moves.
pub(crate) fn visual_orders(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    if !chars.iter().any(|c| is_rtl_letter(*c)) {
        return Vec::new();
    }
    // undoing a reversal and doing it are the same steps
    let mut orders = [unbidi_indexed(&chars).0, reverse_arabic_indexed(&chars).0]
        .map(|order| order.into_iter().collect::<String>())
        .to_vec();
    orders.dedup();
    orders.retain(|order| order != text);
    orders
}

/// Convert Claude's visual line to logical. None = leave unchanged.
#[cfg(test)]
pub fn restore_bidi_line(text: &str) -> Option<String> {
    restore_bidi_map(text).map(|(s, _)| s)
}

/// The characters of a text line with their grid columns, wide characters
/// aside: a table with those falls back to its padding.
pub fn columns(line: &str) -> impl Iterator<Item = (usize, char)> + '_ {
    line.chars().filter(|c| !is_combining(*c)).enumerate()
}

/// A whole copied block (selection in Claude mode): restore each line, so
/// pasted text is logical-order Arabic, not Claude's visual order.
pub fn restore_block(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    (0..lines.len())
        .map(|i| {
            let rule = crate::bidi_table::nearest_rule(lines.len(), i, |i| columns(lines[i]));
            restore_row_map(lines[i], &rule).map_or_else(|| lines[i].to_string(), |(s, _)| s)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The program a word of a command names: no folder, no quotes, no `.exe`.
pub fn program(tok: &str) -> String {
    let base = tok
        .trim_matches(|c| c == '"' || c == '\'')
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .to_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".ps1"] {
        if let Some(s) = base.strip_suffix(ext) {
            return s.to_string();
        }
    }
    base
}

/// Is the command that entered the alternate screen Claude itself? Other
/// full-screen tools (vim, less, htop) emit LOGICAL Arabic and must NOT be
/// reversed. Matches the INVOKED PROGRAM (basename, extension stripped),
/// allowing runners: `claude`, `npx claude`, `C:\...\claude.exe` match;
/// `vim claude.py` and `git log claude` do not.
pub fn cmd_is_claude(cmd: &str) -> bool {
    let mut toks = cmd.split_whitespace();
    let Some(first) = toks.next() else {
        return false;
    };
    let first = program(first);
    if first == "claude" {
        return true;
    }
    const RUNNERS: &[&str] = &[
        "&", "npx", "npm", "pnpm", "bun", "node", "py", "python", "python3", "uv", "uvx",
    ];
    RUNNERS.contains(&first.as_str()) && toks.any(|t| program(t) == "claude")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What Claude does to a row: the standard algorithm.
    fn as_claude(logical: &str) -> (String, bool) {
        let info = unicode_bidi::BidiInfo::new(logical, None);
        let para = &info.paragraphs[0];
        let sent = info.reorder_line(para, para.range.clone()).into_owned();
        (sent, para.level.is_rtl())
    }

    /// Sentences made up of these words are sent through the algorithm,
    /// undone, and sent again: what is drawn has to be what Claude meant.
    /// The few that miss have a number whose neighbours do not tell which
    /// side of them it was typed on.
    #[test]
    fn a_line_undoes_what_the_algorithm_did() {
        undoes(
            2,
            &[
                "test",
                "Bayan",
                "ملف",
                "مرحبا",
                "كيف حالك",
                "(نص)",
                "(abc)",
                "،",
                "12",
                "3.5",
                "نعم.",
                "ok.",
                "«قول»",
                "a-b",
                "؟",
                "سطر:",
                "2026-12-28",
            ],
        );
    }

    /// The same for Hebrew, whose numbers keep their dashes and signs, and
    /// for left-to-right text that is not Latin.
    #[test]
    fn every_script_undoes_what_the_algorithm_did() {
        undoes(
            5,
            &[
                "שלום",
                "מה שלומך",
                "(קובץ)",
                "צה״ל",
                "בית־ספר",
                "Bayan",
                "12",
                "3.5",
                "2026-12-28",
                "50%",
                "$5",
                "כן.",
                "?",
            ],
        );
        undoes(
            3,
            &[
                "שלום",
                "עולם",
                "привет",
                "мир.",
                "файл.txt",
                "12",
                "(да)",
                "50%",
            ],
        );
        undoes(
            3,
            &[
                "مرحبا",
                "العالم",
                "привет",
                "你好",
                "世界。",
                "12",
                "καλά",
                "(да)",
            ],
        );
        undoes(3, &["שלום", "עולם", "你好", "世界", "한국어", "12", "(好)"]);
    }

    /// `most` is how many in a hundred may miss.
    fn undoes(most: usize, words: &[&str]) {
        let mut seed = 7u64;
        let mut pick = |n: usize| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) as usize % n
        };
        let (mut all, mut missed) = ([0; 2], [0; 2]);
        for _ in 0..4000 {
            let text = (0..2 + pick(5))
                .map(|_| words[pick(words.len())])
                .collect::<Vec<_>>()
                .join(" ");
            let (sent, rtl) = as_claude(&text);
            if !sent.chars().any(is_rtl_script) {
                continue;
            }
            let chars: Vec<char> = sent.chars().collect();
            let (back, order) = if rtl {
                unbidi_indexed(&chars)
            } else {
                reverse_arabic_indexed(&chars)
            };
            let mut every = order.clone();
            every.sort_unstable();
            assert!(every.into_iter().eq(0..chars.len()), "{sent:?}");
            let mark = if rtl { '\u{200f}' } else { '\u{200e}' };
            let back: String = std::iter::once(mark).chain(back).collect();
            all[usize::from(rtl)] += 1;
            let again = as_claude(&back).0.replace(mark, "");
            missed[usize::from(rtl)] += usize::from(again != sent);
        }
        for (missed, all) in missed.into_iter().zip(all) {
            assert!(
                all > 200 && missed * 100 < all * most,
                "{missed} of {all} {words:?}"
            );
        }
    }

    /// Rows of the input box as Claude Code 2.1.358 sent them.
    #[test]
    fn hebrew_russian_and_chinese_rows_come_back() {
        for (sent, logical) in [
            ("םלוע םולש", "שלום עולם"),
            ("test 123 םולש", "שלום test 123"),
            ("hello םלוע םולש now", "hello שלום עולם now"),
            ("םלוע םוֹלשָׁ", "שָׁלוֹם עולם"),
            ("םלוע привет мир םולש", "שלום привет мир עולם"),
            ("ملاعلا привет мир ابحرم", "مرحبا привет мир العالم"),
            ("ملاعلا 你好 世界 ابحرم", "مرحبا 你好 世界 العالم"),
            ("你好，世界人们！ םולש", "你好，世界人们！ שלום"),
        ] {
            assert_eq!(restore_bidi_line(sent).as_deref(), Some(logical));
        }
        assert_eq!(restore_bidi_line("привет мир"), None);
        assert_eq!(restore_bidi_line("你好，世界"), None);
        // a number with its sign after a word goes with the word
        assert_eq!(
            restore_bidi_line("ملاع test 50% ابحرم").as_deref(),
            Some("مرحبا test 50% عالم")
        );
    }

    /// Rows as Claude Code 2.1.358 sent them.
    #[test]
    fn arabic_after_an_english_word_keeps_its_brackets_and_numbers() {
        for (sent, logical) in [
            ("test (صن) رطس 12 )معن( ةملك", "test (نص) كلمة (نعم) 12 سطر"),
            (
                "Bayan رثكأ ىلع دتمي )اليوط اصن( اهيف بتكت ةيبرع ةيفرط وه",
                "Bayan هو طرفية عربية تكتب فيها (نصا طويلا) يمتد على أكثر",
            ),
            // the closing bracket is not typed yet
            ("Bayan اليوط اصن( اهيف", "Bayan فيها (نصا طويلا"),
        ] {
            let chars: Vec<char> = sent.chars().collect();
            let back: String = reverse_arabic_indexed(&chars).0.into_iter().collect();
            assert_eq!(back, logical);
            assert_eq!(as_claude(logical).0, sent);
        }
        let rtl = "رطس )Rust( 12 )صن( 28-12-2026 ابحرم";
        assert_eq!(unbidi_rtl_line(rtl), "مرحبا 2026-12-28 (نص) 12 (Rust) سطر");
    }

    #[test]
    fn a_full_stop_on_the_right_ends_a_left_to_right_line() {
        assert!(!line_is_rtl_visual("Claude ةيبرعلا ةباتكلا يف كدعاسي."));
        assert!(line_is_rtl_visual(".Claude ةيبرعلا ةباتكلا يف كدعاسي"));
    }

    #[test]
    fn a_learned_direction_holds_for_the_row_however_it_is_asked_about() {
        let row = "alpha 12 ةملعتم";
        assert!(line_is_rtl_visual(row), "the majority of letters");
        learn_base(row, false);
        for seen in [
            "❯\u{a0}alpha 12 ةملعتم",
            "❯ alpha 12 ةملعتم  ",
            "  alpha ١٢ ةملعتم",
        ] {
            assert!(!line_is_rtl_visual(seen), "{seen:?}");
        }
        learn_base(row, true);
        assert!(line_is_rtl_visual(row));
    }

    /// The caret of the input box and a typed space, then the dash typed
    /// before it: the same characters as a list item with its margin.
    #[test]
    fn a_dash_typed_after_arabic_is_no_list_marker() {
        for (sent, logical) in [(" - ابحرم", "مرحبا - "), ("  - ابحرم", "مرحبا -  ")]
        {
            assert_eq!(restore_field_map(sent, 2).unwrap().0, logical);
        }
        let item = "  - ابحرم";
        assert_eq!(restore_field_map(item, 0).unwrap().0, "- مرحبا  ");
        assert_eq!(restore_field_map("- ابحرم", 5).unwrap().0, "- مرحبا");
    }

    /// Rows as Claude Code 2.1.358 sent them.
    #[test]
    fn a_list_marker_stays_at_the_start_of_its_item() {
        for (sent, logical) in [
            ("  1. .ىلوألا ةذفانلا حتفا", "1. افتح النافذة الأولى.  "),
            ("  - .حضاو يبرعلا طخلا", "- الخط العربي واضح.  "),
            ("● .ةبرجتلل زهاج صنلا", "● النص جاهز للتجربة."),
            ("12. test ابحرم", "12. مرحبا test"),
            ("● 1. ابحرم", "● 1. مرحبا"),
            // the end of a sentence, not a marker
            (".1 مقر", "رقم 1."),
            ("2026 ماع", "عام 2026"),
        ] {
            let (text, order) = restore_bidi_map(sent).unwrap();
            assert_eq!(text, logical, "{sent:?}");
            let chars: Vec<char> = sent.chars().collect();
            let mapped: String = order.iter().map(|&i| chars[i]).collect();
            assert_eq!(mapped, logical, "the index map of {sent:?}");
            let mut all = order;
            all.sort_unstable();
            assert!(all.into_iter().eq(0..chars.len()), "{sent:?}");
        }
    }

    #[test]
    fn restoration_keeps_a_permutation_for_repeated_letters_and_marks() {
        for text in [
            "ابحرم",
            "ملس ملس",
            "مَّلَس",
            "quoted ملس then ملس",
            "txt.1 رابتخا 123",
        ] {
            let (restored, order) = restore_bidi_map(text).unwrap();
            assert_eq!(Some(restored.clone()), restore_bidi_line(text));
            let chars: Vec<_> = text.chars().collect();
            assert_eq!(
                order.iter().map(|&i| chars[i]).collect::<String>(),
                restored
            );
            let mut indices = order;
            indices.sort_unstable();
            assert_eq!(indices, (0..chars.len()).collect::<Vec<_>>());
        }
    }

    #[test]
    fn pure_arabic_round_trips() {
        // what Claude emits (visual) restores to logical
        assert_eq!(restore_bidi_line("ابحرم").as_deref(), Some("مرحبا"));
        // and reversing logical twice is identity
        assert_eq!(
            unbidi_rtl_line(&rev_clusters("مرحبا بالعالم")),
            "مرحبا بالعالم"
        );
    }

    #[test]
    fn digits_keep_their_order() {
        // logical "رقم ١٧٥": digits are a weak-LTR island inside the RTL line
        assert_eq!(unbidi_rtl_line("١٧٥ مقر"), "رقم ١٧٥");
    }

    #[test]
    fn ltr_islands_survive() {
        // an RTL-base line quoting a filename: the island must not flip
        let logical = "افتح ملف config.txt رجاء";
        // construct Claude's visual output: reverse all, islands stay LTR
        let visual = {
            let rev = rev_clusters(logical);
            // config.txt got reversed with everything; Claude keeps it LTR,
            // so un-reverse it in the constructed input
            rev.replace("txt.gifnoc", "config.txt")
        };
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
    }

    #[test]
    fn ltr_base_reverses_arabic_runs_in_place() {
        // EasyTer's canonical example: English line with a reversed Arabic tail
        assert_eq!(
            restore_bidi_line("What are you working on ؟كتدعاسم").as_deref(),
            Some("What are you working on مساعدتك؟")
        );
        assert_eq!(restore_bidi_line("pure english"), None);
    }

    #[test]
    fn combining_marks_travel_with_their_base() {
        // معاً = م ع ا + tanwin on the ا: reversal keeps the mark attached
        let logical = "\u{645}\u{639}\u{627}\u{64b}";
        let visual = rev_clusters(logical);
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
    }

    /// Claude moves whole characters, however many code points they have.
    #[test]
    fn emoji_flags_and_joiners_stay_whole() {
        use unicode_segmentation::UnicodeSegmentation;
        for logical in [
            "مرحبا 👨\u{200D}👩\u{200D}👧 بكم",
            "علم 🇸🇦 وعلم 🇪🇬🇯🇴 هنا",
            "شكرا 👍🏽 لك ❤\u{FE0F} نعم",
            "من می\u{200C}خواهم بروم",
            "می\u{200C}خواهم",
        ] {
            let visual: String = logical.graphemes(true).rev().collect();
            assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
            let row = format!("ok: {visual} end");
            assert_eq!(restore_bidi_line(&row), Some(format!("ok: {logical} end")));
        }
    }

    #[test]
    fn copied_blocks_restore_line_by_line() {
        let block = "ابحرم\nplain english\nWhat are you working on ؟كتدعاسم";
        assert_eq!(
            restore_block(block),
            "مرحبا\nplain english\nWhat are you working on مساعدتك؟"
        );
    }

    /// `tests/fixtures/bidi_cases.json` is published as a language-agnostic
    /// corpus (shared with other terminals) and was generated FROM this
    /// module. Nothing re-checked it after that: a change here would leave
    /// the corpus quietly wrong. Every pair must still round-trip.
    #[test]
    fn the_published_fixture_corpus_still_round_trips() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/bidi_cases.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture corpus present");
        let v: serde_json::Value = serde_json::from_str(&text).expect("valid JSON");
        let cases = v["cases"].as_array().expect("cases array");
        assert!(cases.len() >= 6, "corpus shrank to {} cases", cases.len());
        for c in cases {
            let name = c["name"].as_str().unwrap_or("?");
            let logical = c["logical"].as_str().expect("logical");
            let visual = c["visual"].as_str().expect("visual");
            let got = restore_bidi_line(visual).unwrap_or_else(|| visual.to_string());
            assert_eq!(got, logical, "fixture {name}: visual -> logical drifted");
            let mapped = restore_bidi_map(visual)
                .map(|r| r.0)
                .unwrap_or_else(|| visual.to_string());
            assert_eq!(
                mapped, logical,
                "fixture {name}: mapped restoration drifted"
            );
            // the codepoint listings must describe the strings they sit beside
            let cps = |s: &str| {
                s.chars()
                    .map(|ch| format!("{:04X}", ch as u32))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            assert_eq!(
                cps(logical),
                c["logical_codepoints"].as_str().unwrap_or(""),
                "{name}"
            );
            assert_eq!(
                cps(visual),
                c["visual_codepoints"].as_str().unwrap_or(""),
                "{name}"
            );
        }
        let ml = &v["multiline_case"];
        assert_eq!(
            restore_block(ml["visual_block"].as_str().unwrap()),
            ml["logical_block"].as_str().unwrap()
        );
        let pg = &v["program_gating"];
        for m in pg["matches"].as_array().unwrap() {
            assert!(cmd_is_claude(m.as_str().unwrap()), "should match: {m}");
        }
        for m in pg["does_not_match"].as_array().unwrap() {
            assert!(!cmd_is_claude(m.as_str().unwrap()), "should not match: {m}");
        }
    }

    #[test]
    fn restore_map_points_each_output_char_at_its_source() {
        // visual "ابحرم" restores to logical "مرحبا"; every output char is
        // one of the input chars, not a new one, and the map round-trips.
        let visual = "ابحرم";
        let (out, idx) = restore_bidi_map(visual).unwrap();
        assert_eq!(out, "مرحبا");
        let src: Vec<char> = visual.chars().collect();
        let rebuilt: String = idx.iter().map(|&i| src[i]).collect();
        assert_eq!(rebuilt, out);
        // the displayed-left char after cosmic re-shapes this is ا, which
        // Claude stored at column 0
        assert_eq!(idx[idx.len() - 1], 0);
        // and م, stored at the last visual column, leads the logical line
        assert_eq!(idx[0], 4);

        // an LTR sentence with an Arabic tail: the English stays put
        let mixed = "What are you working on ؟كتدعاسم";
        let (out, idx) = restore_bidi_map(mixed).unwrap();
        assert_eq!(out, "What are you working on مساعدتك؟");
        let src: Vec<char> = mixed.chars().collect();
        let rebuilt: String = idx.iter().map(|&i| src[i]).collect();
        assert_eq!(rebuilt, out);
        assert!(idx.len() == src.len());
    }

    #[test]
    fn claude_detection_matches_easyter_spec() {
        assert!(cmd_is_claude("claude"));
        assert!(cmd_is_claude("claude --continue"));
        assert!(cmd_is_claude("npx claude"));
        assert!(cmd_is_claude(r#""C:\tools\claude.exe" chat"#));
        assert!(cmd_is_claude("& C:\\Users\\x\\claude.cmd"));
        assert!(!cmd_is_claude("vim claude.py"));
        assert!(!cmd_is_claude("less claude.txt"));
        assert!(!cmd_is_claude("git log claude"));
        assert!(!cmd_is_claude(""));
        assert!(!cmd_is_claude("htop"));
    }

    #[test]
    fn arabic_base_survives_a_long_latin_island() {
        let visual = "ملاع Windows Terminal 123 ابحرم";
        assert_eq!(
            restore_bidi_line(visual).as_deref(),
            Some("مرحبا Windows Terminal 123 عالم")
        );
        assert_eq!(
            restore_bidi_map(visual).unwrap().0,
            "مرحبا Windows Terminal 123 عالم"
        );
        assert!(!line_is_rtl_visual("Hello ابحرم Windows Terminal"));
    }

    fn rev(s: &str) -> String {
        s.chars().rev().collect()
    }

    /// A path whose folders are Arabic arrives as an LTR line with all of it
    /// after `D:\` reversed together, the folders' order included (Claude Code
    /// 2.1.358, in the input box and in a command's output). Counting letters
    /// (38 Arabic, 1 Latin) called it RTL and reversed the whole line. An LTR line's visual left edge is its logical
    /// start, so a line that starts Latin with Arabic glued straight onto
    /// it (`D:\` + word) is that LTR line.
    #[test]
    fn a_path_with_arabic_folders_keeps_its_ltr_base() {
        let logical = r"❯ D:\الكتابة\إلينتور_ملحقات\01_المكتبة_والمراجع\03_المكتبة";
        let visual = as_claude(logical).0;
        assert!(!line_is_rtl_visual(&visual));
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
        assert_eq!(restore_bidi_map(&visual).unwrap().0, logical);
    }

    #[test]
    fn a_command_line_with_an_arabic_path_keeps_its_ltr_base() {
        let logical = r"  └ $ $p = 'D:\الكتابة\إلينتور_ملحقات'; Test-Path -LiteralPat";
        let visual = as_claude(logical).0;
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
        // Latin at BOTH edges: an RTL line would end (visually) on its
        // Arabic logical start, so this cannot be one however Arabic it is
        let cd = format!(r"$ cd D:\{}\{} && ls", rev("الكتابة"), rev("الفصول"));
        assert!(!line_is_rtl_visual(&cd));
    }

    /// Glued by punctuation, not a path separator: an Arabic sentence whose
    /// logical end is `:config.json` is still RTL, so the colon is no glue.
    #[test]
    fn arabic_prose_glued_to_code_by_punctuation_stays_rtl() {
        let logical = "افتح ملف الإعدادات:config.json";
        let visual = format!(
            "config.json:{} {} {}",
            rev("الإعدادات"),
            rev("ملف"),
            rev("افتح")
        );
        assert!(line_is_rtl_visual(&visual));
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
    }

    /// The other side of the rule: an Arabic sentence that ENDS with code
    /// starts with that code on screen, separated by a space. Still RTL.
    #[test]
    fn arabic_prose_ending_in_code_stays_rtl() {
        let logical = "استخدم الأمر git status";
        let visual = format!("git status {} {}", rev("الأمر"), rev("استخدم"));
        assert!(line_is_rtl_visual(&visual));
        assert_eq!(restore_bidi_line(&visual).as_deref(), Some(logical));
    }
}
