//! Presentation-only direction isolation for technical tokens in prose.

use super::Seg;
use std::collections::BTreeSet;

/// Add controls only to the shaped view, never to the terminal grid. This
/// preserves copy/export bytes and keeps every real character's cell map.
pub(super) fn isolate(segs: &mut Vec<Seg>) -> Option<ByteMap> {
    let text: String = segs.iter().map(|s| s.text.as_str()).collect();
    // Applications supplying explicit direction controls own their policy.
    if text
        .chars()
        .any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
    {
        return None;
    }
    let mut starts = BTreeSet::new();
    let mut ends = BTreeSet::new();
    let mut marks = BTreeSet::new();
    for span in spans(&text) {
        starts.insert(span.start);
        ends.insert(span.end);
        if span.path {
            // Two folders in a right-to-left script would swap places around
            // the separator between them: a mark after it keeps them apart.
            let inside = &text[span.start..span.end];
            marks.extend(
                inside
                    .match_indices(['/', '\\'])
                    .map(|(at, _)| span.start + at + 1)
                    .filter(|&at| at < span.end && inside.chars().any(crate::bidi::is_rtl_script)),
            );
        }
    }
    if starts.is_empty() {
        return None;
    }
    fn push(out: &mut Vec<Seg>, template: &Seg, c: char) {
        if let Some(last) = out
            .last_mut()
            .filter(|s| s.fg == template.fg && s.style == template.style)
        {
            last.text.push(c);
        } else {
            out.push(Seg {
                text: c.to_string(),
                fg: template.fg,
                style: template.style,
            });
        }
    }
    let mut out = Vec::new();
    let mut mapped = Vec::new();
    let (mut old, mut new) = (0, 0);
    for seg in segs.iter() {
        for c in seg.text.chars() {
            if ends.contains(&old) {
                push(&mut out, seg, '\u{2069}');
                new += 3;
            }
            if starts.contains(&old) {
                push(&mut out, seg, '\u{2066}');
                new += 3;
            }
            if marks.contains(&old) {
                push(&mut out, seg, '\u{200e}');
                new += 3;
            }
            push(&mut out, seg, c);
            mapped.push((old, new, new + c.len_utf8()));
            old += c.len_utf8();
            new += c.len_utf8();
        }
    }
    if ends.contains(&old) {
        if let Some(seg) = segs.last() {
            push(&mut out, seg, '\u{2069}');
        }
    }
    *segs = out;
    Some(ByteMap(mapped))
}

/// A path or a number that reads left to right whatever surrounds it.
struct Span {
    start: usize,
    end: usize,
    path: bool,
}

fn is_drive(value: &str) -> bool {
    matches!(value.as_bytes(), [d, b':', b'/' | b'\\', ..] if d.is_ascii_alphabetic())
}

fn is_path(value: &str) -> bool {
    is_drive(value)
        || ["/", "\\", "./", "../", "~/"]
            .iter()
            .any(|p| value.starts_with(p))
        || value.contains("://")
}

/// Drop the punctuation of the sentence around a token.
fn trim_end(value: &str) -> &str {
    value.trim_end_matches(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '"' | '\'' | ')' | '}' | '.' | ',' | '،' | '؛' | '!' | '?'
            )
    })
}

fn spans(text: &str) -> Vec<Span> {
    let mut out: Vec<Span> = Vec::new();
    let mut offset = 0;
    for token in text.split_inclusive(char::is_whitespace) {
        let leading = token.trim_start_matches(['"', '\'', '(', '{', '<', '|']);
        let start = offset + token.len() - leading.len();
        offset += token.len();
        if out.last().is_some_and(|s| start < s.end) {
            continue; // a later word of a path with spaces
        }
        let value = trim_end(leading);
        if is_path(value) {
            let end = start + path_len(text, start, value);
            // An empty isolate would close before it opens.
            if end > start {
                out.push(Span {
                    start,
                    end,
                    path: true,
                });
            }
            continue;
        }
        let number = value.bytes().any(|b| b.is_ascii_digit())
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || b"+-#$%.,:[]".contains(&b))
            && value.bytes().any(|b| !b.is_ascii_digit());
        if number {
            out.push(Span {
                start,
                end: start + value.len(),
                path: false,
            });
        }
    }
    out
}

/// How far the path that begins with `first` runs. A folder name may hold
/// spaces, so the end is looked for where something on the row settles it: the
/// closing quote, the `>` of a prompt, or a `\` in one of the next words.
fn path_len(text: &str, start: usize, first: &str) -> usize {
    let rest = &text[start..];
    let before = &text[..start];
    if let Some(quote) = before.chars().last().filter(|c| matches!(c, '"' | '\'')) {
        if let Some(end) = rest.find(quote) {
            return end;
        }
    }
    // `<>|` are never in a path or a bare URL; a path stops there, so cmd's
    // `D:\folder>` prompt does not pull the typed command into the isolate.
    if let Some(end) = first.find(['<', '>', '|']) {
        return end;
    }
    if first.contains("://") {
        return first.len();
    }
    let illegal = |c: char| matches!(c, '<' | '>' | '|' | '"' | '*' | '?' | ':');
    let drive = if is_drive(first) { 2 } else { 0 };
    let reach = rest[drive..]
        .find(illegal)
        .map_or(rest.len(), |at| drive + at);
    // Only cmd and PowerShell prompts end in `>`, right after the folder.
    if (drive > 0 || first.starts_with("\\\\"))
        && matches!(before.trim(), "" | "PS")
        && rest[reach..].starts_with('>')
        && !rest[..reach].ends_with(char::is_whitespace)
    {
        return reach;
    }
    // In a left-to-right row (`Directory of C:\\...`) the words of a name in a
    // right-to-left script read as one piece, and cutting between them would
    // swap them. In a right-to-left row the next word is prose.
    let ltr = super::auto_paragraph_dir(text.chars()) != super::ParagraphDir::Rtl;
    let rtl = |c: Option<char>| c.is_some_and(crate::bidi::is_rtl_script);
    let mut end = first.len();
    let (mut at, mut gap) = (0, 0);
    for word in rest.split_inclusive(char::is_whitespace) {
        let value = trim_end(&word[..word.len().min(reach.saturating_sub(at))]);
        let next = at + value.len();
        if at > 0 {
            if value.is_empty() || is_path(value) || gap == 3 {
                break;
            }
            gap += 1;
            let same_name = ltr
                && rtl(value.chars().next())
                && rest[..end].trim_end().len() == rest[..at].trim_end().len()
                && rtl(rest[..end].chars().last());
            if ltr && drive > 0 && value.contains('\\') || same_name {
                (end, gap) = (next, 0);
            }
        }
        // `a.txt` and a word before a comma are where a path ends.
        let name = value.rsplit('\\').next().unwrap_or(value);
        if value.len() < word.trim_end().len() || name.contains('.') {
            break;
        }
        at += word.len();
    }
    end
}

/// Original character boundaries -> shaped boundaries, including multi-scalar
/// terminal cells and decoration ranges spanning more than one character.
pub(super) struct ByteMap(Vec<(usize, usize, usize)>);

impl ByteMap {
    pub(super) fn range(&self, start: &mut usize, end: &mut usize) {
        let first = self
            .0
            .binary_search_by_key(start, |&(old, _, _)| old)
            .expect("original range begins at a character");
        let last = self.0.partition_point(|&(old, _, _)| old < *end) - 1;
        (*start, *end) = (self.0[first].1, self.0[last].2);
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    fn cells(text: &str) -> Vec<CellInfo> {
        text.chars()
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
            .collect()
    }

    fn position(text: &str, needle: &str, r: &mut Renderer) -> f32 {
        position_in(text, needle, r, ParagraphDir::Rtl)
    }

    fn position_in(text: &str, needle: &str, r: &mut Renderer, dir: ParagraphDir) -> f32 {
        let source_byte = text.find(needle).unwrap();
        let col = text[..source_byte].chars().count();
        let plan = bidi_plan(
            &cells(text),
            false,
            FG,
            Some(col),
            dir,
            crate::config::DigitShaping::None,
        )
        .unwrap();
        let pane = (0, 0, 4000, 100);
        r.draw_line_bidi(
            &mut Vec::new(),
            pane,
            0,
            0,
            pane.2,
            &cells(text),
            false,
            Some(col),
            dir,
            None,
            true,
        );
        // Use only the run that the real drawing function cached. Calling
        // ensure_shaped here would hide a missing live-path integration.
        let run = r
            .cache_hot
            .iter()
            .find(|(key, _)| key.0 == plan.segs)
            .map(|(_, run)| run)
            .expect("drawing must use the same mapped text as hit-testing");
        // The last one: a direction mark ahead of the row shares column 0.
        let byte = plan
            .byte_cols
            .iter()
            .rfind(|&&(_, _, c)| c == col)
            .unwrap()
            .0;
        run.buffer
            .layout_runs()
            .flat_map(|line| line.glyphs.iter())
            .find(|g| g.start <= byte && byte < g.end)
            .unwrap()
            .x
    }

    #[test]
    fn realistic_corpus_preserves_every_cell_and_cursor_mapping() {
        let corpus = include_str!("../tests/fixtures/mixed-arabic-english.txt");
        assert!(corpus.split_whitespace().count() >= 100);
        for line in corpus.lines().filter(|line| !line.is_empty()) {
            let cells = cells(line);
            for cursor in [0, cells.len() / 2, cells.len() - 1] {
                let plan = bidi_plan(
                    &cells,
                    false,
                    FG,
                    Some(cursor),
                    ParagraphDir::Rtl,
                    crate::config::DigitShaping::None,
                )
                .unwrap();
                let view: String = plan.segs.iter().map(|s| s.text.as_str()).collect();
                assert_eq!(
                    view.chars()
                        .filter(|c| !matches!(c, '\u{2066}' | '\u{2069}' | '\u{200e}' | '\u{200f}'))
                        .collect::<String>(),
                    line
                );
                assert_eq!(
                    plan.byte_cols
                        .iter()
                        .filter(|&&(a, b, _)| &view[a..b] != "\u{200f}")
                        .count(),
                    cells.len()
                );
                for &(start, end, col) in &plan.byte_cols {
                    if &view[start..end] == "\u{200f}" {
                        continue;
                    }
                    assert_eq!(&view[start..end], cells[col].c.to_string());
                }
                let (start, end) = plan.cursor_bytes.unwrap();
                assert_eq!(&view[start..end], cells[cursor].c.to_string());
            }
        }
    }

    #[test]
    fn application_direction_controls_and_styles_are_preserved() {
        let text = "افتح \u{2066}/home/أحمد/a.txt\u{2069} الآن";
        let plan = bidi_plan(
            &cells(text),
            false,
            FG,
            None,
            ParagraphDir::Default,
            crate::config::DigitShaping::None,
        )
        .unwrap();
        assert_eq!(
            plan.segs
                .iter()
                .map(|s| s.text.as_str())
                .collect::<String>(),
            text
        );
        let mut source = cells("افتح /home/أحمد/a.txt الآن");
        for cell in &mut source {
            cell.style = if cell.col % 2 == 0 { ST_BOLD } else { 0 };
        }
        let plan = bidi_plan(
            &source,
            false,
            FG,
            None,
            ParagraphDir::Default,
            crate::config::DigitShaping::None,
        )
        .unwrap();
        let mut offset = 0;
        for seg in plan.segs {
            for c in seg
                .text
                .chars()
                .filter(|c| !matches!(c, '\u{2066}' | '\u{2069}' | '\u{200e}' | '\u{200f}'))
            {
                assert_eq!(c, source[offset].c);
                assert_eq!(seg.style, source[offset].style);
                offset += 1;
            }
        }
        assert_eq!(offset, source.len());
    }

    #[test]
    fn rtl_prose_keeps_path_components_dates_and_numeric_signs_in_reading_order() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for (text, first, last) in [
            (
                "افتح /home/أحمد/project-7/README.md الآن.",
                "/home",
                "project-7",
            ),
            (
                r"افتح C:\Users\أحمد\Documents\Bayan الآن.",
                "C:",
                "Documents",
            ),
            ("التاريخ 2026-11-13 والساعة 15:42:07.", "2026", "13"),
            ("القيمة -17 والخصم 15% والمرجع #80.", "-", "17"),
            ("القيمة -17 والخصم 15% والمرجع #80.", "#", "80"),
            ("السعر $49.95 للحزمة.", "$", "49"),
        ] {
            let left = position(text, first, &mut r);
            let right = position(text, last, &mut r);
            assert!(
                left < right,
                "{text}: {first} at {left} must precede {last} at {right}"
            );
        }
    }

    #[test]
    fn cmd_prompt_keeps_typed_arabic_after_the_arabic_folder() {
        // cmd prints `D:\الكتابة>` with no space, then the typed command.
        // `>` ends the path: inside its isolate it sat between two Arabic
        // runs and flipped the typed text to the left of the folder.
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        let text = r"D:\الكتابة>وي";
        let folder = position_in(text, "الكتابة", &mut r, ParagraphDir::Ltr);
        let prompt = position_in(text, ">", &mut r, ParagraphDir::Ltr);
        let typed = position_in(text, "وي", &mut r, ParagraphDir::Ltr);
        assert!(
            folder < prompt && prompt < typed,
            "{folder} {prompt} {typed}"
        );
    }

    #[test]
    fn a_path_ends_where_the_row_says_it_does() {
        for (text, path) in [
            (r"C:\مجلدي الجديد\ملف.txt", r"C:\مجلدي الجديد\ملف.txt"),
            (r"C:\התיקייה שלי\קובץ.txt", r"C:\התיקייה שלי\קובץ.txt"),
            (
                r"C:\Users\bt\مجلدي الجديد>dir ملف",
                r"C:\Users\bt\مجلدي الجديد",
            ),
            (r"PS C:\התיקייה שלי> echo שלום", r"C:\התיקייה שלי"),
            (r#"cd "C:\مجلدي الجديد" ثم اكتب"#, r"C:\مجلدي الجديد"),
            (r#"cat "/home/أحمد/ملف جديد" الآن"#, "/home/أحمد/ملف جديد"),
            (
                r"C:\Program Files (x86)\ملف مهم",
                r"C:\Program Files (x86)\ملف مهم",
            ),
            (r" Directory of C:\bt\מה זה שם", r"C:\bt\מה זה שם"),
            ("ls /home/أحمد/ملف جديد", "/home/أحمد/ملف جديد"),
            // Prose after a path stays outside it.
            (r"افتح C:\أحمد\ملف.txt ثم الجديد\آخر", r"C:\أحمد\ملف.txt"),
            (r"افتح C:\أحمد الآن > بعدها", r"C:\أحمد"),
            (r"من C:\أحمد إلى D:\سارة", r"C:\أحمد"),
            (r"في C:\أحمد، ثم الجديد\آخر", r"C:\أحمد"),
            (r"C:\שלום", r"C:\שלום"),
            (r"C:\שלום is here", r"C:\שלום"),
            ("السعر https://a.b/ج د", "https://a.b/ج"),
            ("راجع <https://a.b> للمزيد", "https://a.b"),
            ("راجع |https://a.b| للمزيد", "https://a.b"),
            (r"انقل C:\أحمد إلى مجلد\جديد", r"C:\أحمد"),
            ("/home/أحمد then اختر > الخطوط", "/home/أحمد"),
            (r"\\srv\مجلد جديد>dir", r"\\srv\مجلد جديد"),
        ] {
            let found = super::spans(text);
            let first = found.first().expect(text);
            assert_eq!(&text[first.start..first.end], path, "{text}");
        }
    }

    #[test]
    fn a_span_is_never_empty() {
        for text in [
            "مرحبا >https://a.b ثم",
            "<<|/ ثم",
            "| < >",
            "/>ملف",
            "مرحبا /| ثم",
        ] {
            assert!(super::spans(text).iter().all(|s| s.start < s.end), "{text}");
        }
    }

    #[test]
    fn folders_of_a_path_stay_in_order_in_every_script() {
        let mut r = Renderer::new(1.0, &crate::config::UserConfig::default(), 0.0);
        for (text, order) in [
            (
                r"C:\مجلدي الجديد\ملف.txt",
                ["C:", "الجديد", "مجلدي", "ملف", "txt"],
            ),
            (
                r"C:\התיקייה שלי\קובץ.txt",
                ["C:", "שלי", "התיקייה", "קובץ", "txt"],
            ),
            (
                r"C:\צבע ירוק>echo שלום",
                ["C:", "ירוק", "צבע", "echo", "שלום"],
            ),
            (
                r"Directory of C:\bt\שם חדש>",
                ["Dir", "C:", "bt", "חדש", "שם"],
            ),
        ] {
            for dir in [ParagraphDir::Ltr, ParagraphDir::Rtl] {
                if dir == ParagraphDir::Rtl && text.contains('>') {
                    continue; // what follows a prompt goes to its left there
                }
                let at: Vec<f32> = order
                    .iter()
                    .map(|word| position_in(text, word, &mut r, dir))
                    .collect();
                assert!(at.windows(2).all(|w| w[0] < w[1]), "{text}: {at:?}");
            }
        }
    }
}
