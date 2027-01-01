//! Which way a row reads, and the sentences inside it that read the other way.
//!
//! UAX#9 takes the direction of a line from its first strong letter. That is
//! right for a paragraph and wrong for much of what a terminal shows: a prompt
//! in an Arabic folder, a CSV record, a comment in code, an English sentence
//! about an Arabic word. [`base`] knows those. And in a left-to-right row it
//! orders the parts of a sentence wrongly: after `error:`, a prompt or an
//! opening quote, `الملف README غير موجود` reads `الملف`, `README`, `غير موجود`
//! from the left. [`messages`] finds such sentences, and `technical::isolate`
//! gives each a direction of its own.
//!
//! Display only: nothing here changes the grid or what is copied.

use super::ParagraphDir;
use crate::bidi::is_rtl_script;
use std::ops::Range;

fn is_latin(c: char) -> bool {
    c.is_alphabetic() && !is_rtl_script(c) && !crate::bidi::is_combining(c)
}

fn has_rtl(text: &str) -> bool {
    text.chars().any(is_rtl_script)
}

/// Direction of the whole row. `Default` when it has no strong letter.
pub(super) fn base(text: &str) -> ParagraphDir {
    // The sign in a ticked box is no letter, or done and open tasks would
    // start at different edges.
    let item = text.trim_start();
    let item = item.strip_prefix(['-', '*', '+']).unwrap_or(item);
    if let Some(task) = ["[x] ", "[X] "]
        .iter()
        .find_map(|tick| item.trim_start().strip_prefix(tick))
    {
        return base(task);
    }
    match super::auto_paragraph_dir(text.chars()) {
        ParagraphDir::Rtl if anchored_left(text) || is_english(text) => ParagraphDir::Ltr,
        ParagraphDir::Ltr if opens_with_a_name(text) => ParagraphDir::Rtl,
        dir => dir,
    }
}

/// Direction the row ends in: what a soft wrap hands to the row under it.
pub(super) fn tail(text: &str, dir: ParagraphDir) -> ParagraphDir {
    let end = text.trim_end().len();
    let open = |m: &Range<usize>| m.end >= end;
    if dir == ParagraphDir::Ltr && !is_record(text) && messages(text).last().is_some_and(open) {
        ParagraphDir::Rtl
    } else {
        dir
    }
}

/// Whether the next letter typed at the end of a left-to-right row goes on
/// with a right-to-left sentence, though its last word may be Latin.
pub(super) fn ends_rtl(chars: impl Iterator<Item = char>) -> bool {
    tail(&chars.collect::<String>(), ParagraphDir::Ltr) == ParagraphDir::Rtl
}

/// A row whose left edge is structure: a prompt, a path, code, a log line, a
/// record. Its first letter is right to left and the row is not.
fn anchored_left(text: &str) -> bool {
    let body = text.trim_start();
    let indent = text.len() - body.len();
    let mut tokens = body.split_whitespace();
    let Some(first) = tokens.next() else {
        return false;
    };
    let sigil = |t: &str| t.chars().all(|c| "$%>❯➜›»".contains(c));
    // A diff of an indented line, or of a comment.
    let code = match body.strip_prefix(['+', '-']) {
        Some(rest) if indent == 0 && rest.starts_with("  ") => return true,
        Some(rest) if indent == 0 && !rest.starts_with(' ') => rest,
        _ => body,
    };
    let comment = ["//", "/*", "<!--", "-- "]
        .iter()
        .any(|p| code.starts_with(p))
        || (indent >= 2 && code.starts_with('#'));
    let numbered = first
        .split_once(':')
        .is_some_and(|(n, rest)| is_digits(n) && rest.chars().next().is_some_and(is_rtl_script));
    // `تقرير.pdf`, and vim's `"تقرير.pdf" 12L, 300B written`.
    let file =
        super::technical::is_mixed_name(first.trim_matches('"')) && !tokens.clone().any(has_rtl);
    sigil(first)
        || comment
        || numbered
        || super::technical::is_path(first)
        || file
        || std::iter::once(first).chain(tokens.next()).any(is_clock)
        || is_record(text)
}

fn is_digits(t: &str) -> bool {
    !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit())
}

/// `20:52:05`, `2026-12-28T20:52:05.123Z`: a time down to the second, as logs
/// write it. `10:30` is left to prose.
fn is_clock(t: &str) -> bool {
    let time = t.rsplit_once('T').map_or(t, |(_, time)| time).as_bytes();
    time.len() >= 8
        && time[..8].iter().enumerate().all(|(i, b)| match i {
            2 | 5 => *b == b':',
            _ => b.is_ascii_digit(),
        })
        && time[8..]
            .iter()
            .all(|b| b.is_ascii_digit() || b".,:+-Z]".contains(b))
}

/// Values parted by a comma or a semicolon with no blank beside it, as in a
/// CSV file. The columns keep their order from one row to the next, whatever
/// script the first one is in. A thousands separator parts nothing.
pub(super) fn is_record(text: &str) -> bool {
    delimiter(text).is_some()
}

fn delimiter(text: &str) -> Option<char> {
    [',', ';'].into_iter().find(|&d| {
        let mut parts = 0;
        let mut before = ' ';
        let mut chars = text.trim_end().chars().peekable();
        while let Some(c) = chars.next() {
            if c == d {
                let after = chars.peek().copied().unwrap_or(d);
                if before.is_whitespace() || after.is_whitespace() {
                    return false;
                }
                parts += usize::from(!(before.is_ascii_digit() && after.is_ascii_digit()));
            }
            before = c;
        }
        parts >= 2
    })
}

/// A word without the punctuation around it.
fn bare(word: &str) -> &str {
    word.trim_matches(|c: char| !c.is_alphanumeric())
}

/// Small words an English sentence can hardly do without. `and` and `or` are
/// left out: they also join two names in an Arabic one.
const ENGLISH: [&str; 24] = [
    "the", "a", "an", "of", "is", "are", "was", "were", "be", "means", "in", "on", "to", "for",
    "with", "from", "by", "as", "at", "that", "this", "which", "it", "not",
];

/// An English sentence that has Arabic words in it, maybe at its start:
/// `طرس (Tirs): a written page or parchment`. A count alone is not enough:
/// `افتح Visual Studio Code` is Arabic.
fn is_english(text: &str) -> bool {
    let (mut latin, mut rtl, mut small) = (0usize, 0usize, false);
    for word in text.split_whitespace() {
        if has_rtl(word) {
            rtl += 1;
            continue;
        }
        let word = bare(word);
        if word.chars().all(|c| is_latin(c) || "-'’".contains(c))
            && word.chars().next().is_some_and(char::is_lowercase)
        {
            latin += 1;
            small |= ENGLISH.contains(&word);
        }
    }
    small && latin >= 3 && latin >= 2 * rtl
}

/// What follows the subject in an Arabic sentence that opens with a name.
const COPULA: [&str; 17] = [
    "هو", "هي", "هما", "هم", "في", "من", "على", "عن", "مع", "إلى", "ليس", "ليست", "كان", "كانت",
    "يكون", "تكون", "هنا",
];

/// `README هو الملف الذي يشرح المشروع`: one or two names and then Arabic that
/// says something about them. `echo مرحبا بالعالم` does not.
fn opens_with_a_name(text: &str) -> bool {
    let words: Vec<&str> = text.split_whitespace().collect();
    let Some(at) = words.iter().position(|w| has_rtl(w)) else {
        return false;
    };
    let name = |w: &&str| {
        w.starts_with(|c: char| c.is_ascii_alphanumeric())
            && w.ends_with(|c: char| c.is_alphanumeric())
    };
    let rtl = words.iter().filter(|w| has_rtl(w)).count();
    (1..=2).contains(&at)
        && words[..at].iter().all(name)
        && COPULA.contains(&words[at])
        && rtl >= 3
        && rtl > words.len() - rtl
        && !is_record(text)
}

/// The sentences of a left-to-right row that read right to left, as byte
/// ranges in order. Each starts where structure ends: after a prompt, a
/// label, a log tag, a commit id, a comment sign, an opening quote, a gap.
/// After an ordinary word (`Read مرحبا in README`, `cp ملف backup`) the row
/// goes on as it is.
pub(super) fn messages(text: &str) -> Vec<Range<usize>> {
    if !has_rtl(text) {
        return Vec::new();
    }
    let end_of_row = text.trim_end().len();
    if let Some(d) = delimiter(text) {
        let mut at = 0;
        let fields = text[..end_of_row].split(d).map(|field| {
            let start = at;
            at += field.len() + d.len_utf8();
            start..start + field.len()
        });
        return fields.filter(|r| has_rtl(&text[r.clone()])).collect();
    }
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(rel) = text[from..end_of_row].find(is_rtl_script) {
        let letter = from + rel;
        let (start, mut end, found) = scope(text, from, letter, end_of_row);
        if found && !is_english(&text[start..end]) {
            out.push(start..end);
        } else {
            end = text[letter..end]
                .find(|c: char| c.is_whitespace() || c == '>')
                .map_or(end, |at| letter + at);
        }
        // A letter was passed, so this always moves on.
        from = end;
    }
    out
}

/// Where the sentence around the letter at `letter` starts and ends, and
/// whether what stands before it is structure. Nothing before `from` counts
/// as part of its word.
fn scope(text: &str, from: usize, letter: usize, end_of_row: usize) -> (usize, usize, bool) {
    let word = text[from..letter]
        .rfind(char::is_whitespace)
        .map_or(from, |at| {
            from + at + text[from + at..].chars().next().map_or(1, char::len_utf8)
        });
    let lead = &text[word..letter];
    let end = sentence_end(text, letter, end_of_row);
    if let Some((at, open)) = lead.char_indices().next_back() {
        let close = match open {
            '"' | '\'' | '`' => Some(open),
            '“' => Some('”'),
            '(' => Some(')'),
            '[' => Some(']'),
            '{' => Some('}'),
            _ => None,
        };
        if let Some(close) = close {
            let inside = text[letter..end_of_row].find(close).map(|n| letter + n);
            let alone = inside.is_none_or(|stop| !has_rtl(&text[stop..end.max(stop)]));
            // Not `الملف (القديم)` and the like, where the sentence goes on.
            if alone {
                return (letter, inside.unwrap_or(end_of_row), true);
            }
            if at == 0 && ends_structure(text, word) {
                return (word, end, true);
            }
            return (letter, inside.unwrap_or(end), true);
        }
        if open == '>' {
            let tag = text[letter..end].find('<').map(|n| letter + n);
            return (letter, tag.unwrap_or(end), true);
        }
        if matches!(open, ':' | '=') {
            return (letter, end, true);
        }
        if lead.contains(|c: char| c.is_alphanumeric()) {
            return (word, end, false);
        }
        // `//تعليق`, `#تعليق`: the sign stays where it is.
        if "/#*+-;%$".contains(open) {
            return (letter, end, true);
        }
    }
    (word, end, ends_structure(text, word))
}

/// A gap of two blanks, a bar between blanks or a shell operator ends a
/// sentence; otherwise it runs to the end of the row.
fn sentence_end(text: &str, letter: usize, end_of_row: usize) -> usize {
    ["  ", " | ", " │ ", " && ", " || "]
        .iter()
        .filter_map(|stop| text[letter..end_of_row].find(stop))
        .min()
        .map_or(end_of_row, |n| letter + n)
}

/// What stands before the word at `word` is structure and not a word of the
/// same sentence or an argument of a command.
fn ends_structure(text: &str, word: usize) -> bool {
    let before = &text[..word];
    let shown = before.trim_end();
    if shown.is_empty() || before.len() - shown.len() >= 2 {
        return true;
    }
    let token = shown.rsplit(char::is_whitespace).next().unwrap_or_default();
    let Some(last) = token.chars().next_back() else {
        return true;
    };
    if !token.contains(|c: char| c.is_alphanumeric()) {
        return !matches!(token, "&&" | "||" | "<" | ">>" | "\\");
    }
    let hash = token.len() >= 7
        && token.bytes().all(|b| b.is_ascii_hexdigit())
        && token.bytes().any(|b| b.is_ascii_digit());
    ":$#%>❯➜)]".contains(last)
        || hash
        || is_clock(token)
        || token.strip_suffix('.').is_some_and(is_digits)
}

/// Whether the order on screen can change: a sentence in one script with no
/// number or punctuation looks the same in a row of either direction.
pub(super) fn is_mixed(text: &str) -> bool {
    !text
        .chars()
        .all(|c| is_rtl_script(c) || c.is_whitespace() || crate::bidi::is_combining(c))
}

/// Text in columns, told by the blanks between them: `ls`, a table with no
/// borders. Each column then keeps its place, as in a full-screen program.
/// One gap of two blanks can be a habit of typing between two sentences.
pub(super) fn in_columns(n: usize, at: impl Fn(usize) -> char) -> bool {
    let strong = |c: char| is_rtl_script(c);
    let Some(end) = (0..n).rev().find(|&i| at(i) != ' ') else {
        return false;
    };
    let mut i = (0..end).find(|&i| at(i) != ' ').unwrap_or(end);
    let (mut gaps, mut rtl) = (0, false);
    while i < end {
        if at(i) != ' ' {
            rtl |= strong(at(i));
            i += 1;
            continue;
        }
        let next = (i..end).find(|&k| at(k) != ' ').unwrap_or(end);
        if next - i >= 2 {
            gaps += 1;
            let after = (next..=end)
                .take_while(|&k| at(k) != ' ' || (k < end && at(k + 1) != ' '))
                .any(|k| strong(at(k)));
            if next - i >= 3 || gaps >= 2 || !rtl || !after {
                return true;
            }
            rtl = false;
        }
        i = next;
    }
    false
}

/// A box character named in a sentence, `(│)`, and not a border.
pub(super) fn is_quoted(before: Option<char>, after: Option<char>) -> bool {
    matches!(
        (before, after),
        (Some('('), Some(')'))
            | (Some('['), Some(']'))
            | (Some('{'), Some('}'))
            | (Some('«'), Some('»'))
            | (Some('“'), Some('”'))
            | (Some('`'), Some('`'))
            | (Some('\''), Some('\''))
            | (Some('"'), Some('"'))
    )
}
