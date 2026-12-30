//! Build issues captured from command output.
//!
//! Compilers and linters already speak a stable shape — `error:`/`warning:`
//! followed by a location. This module recognises the common Rust, GCC/Clang
//! and TypeScript forms, keeps the message and location, and bounds what one
//! pane remembers. It never executes or types anything: a captured issue is a
//! label that the palette can copy, not a command.
//!
//! Matching is deliberately conservative. A line that merely contains the
//! word "error" is not an issue unless the diagnostic prefix is where a
//! compiler puts it; otherwise ordinary program output would fill the list.

use memchr::memmem;
use std::borrow::Cow;
use std::collections::HashSet;
use std::sync::LazyLock;

/// Most issues one pane keeps. A compiler flood is still useful at the top;
/// the tail is dropped so a redraw and the palette stay bounded.
pub const CAP: usize = 64;

/// Longest stored message, in chars. A diagnostic is a line, not a document.
const MAX_MESSAGE: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

impl Severity {
    pub fn marker(self) -> &'static str {
        match self {
            Severity::Error => "error",
            Severity::Warning => "warning",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Issue {
    pub severity: Severity,
    /// `path:line[:col]` when the diagnostic carried one.
    pub location: Option<String>,
    pub message: String,
    /// The next output line when it is source context, not another
    /// diagnostic — the compiler's own snippet, captured with the issue so
    /// the palette can preview it without reading any file.
    pub preview: Option<String>,
}

impl Issue {
    /// Stable identity for de-duplicating a repeated compiler run. The
    /// location and message are what a user would compare by eye.
    pub fn key(&self) -> String {
        format!(
            "{}:{}:{}",
            self.severity.marker(),
            self.location.as_deref().unwrap_or(""),
            self.message
        )
    }

    /// A one-row label for the palette: `error: path:line: message`.
    pub fn label(&self) -> String {
        match &self.location {
            Some(location) => format!("{}: {location}: {}", self.severity.marker(), self.message),
            None => format!("{}: {}", self.severity.marker(), self.message),
        }
    }
}

/// Every form of a diagnostic has one of these in it.
const WORDS: [&str; 2] = ["error", "warning"];

/// Can `text` hold a diagnostic? Quick, for output that has none.
pub fn has_word(text: &[u8]) -> bool {
    static FIND: LazyLock<[memmem::Finder<'static>; 2]> =
        LazyLock::new(|| WORDS.map(memmem::Finder::new));
    FIND.iter().any(|word| word.find(text).is_some())
}

/// Scan `text` for diagnostic lines, newest-last in the order they appeared.
/// Control and bidi-control characters are removed from what is stored, so a
/// program cannot disguise an issue with an override or a terminal escape.
/// The line after a diagnostic rides along as its preview when it is source
/// context rather than another diagnostic.
pub fn capture(text: &str) -> Vec<Issue> {
    let lines: Vec<&str> = text.lines().collect();
    let mut out = Vec::new();
    for (i, raw) in lines.iter().enumerate() {
        let Some(mut issue) = parse_line(raw) else {
            continue;
        };
        issue.preview = lines
            .get(i + 1)
            .map(|next| clean(next.trim()))
            .filter(|next| !next.is_empty() && parse_line(next).is_none());
        out.push(issue);
    }
    out
}

/// Put `found` behind what a pane remembers, each issue once and the newest
/// [`CAP`] of them. `false` when all of them were there already.
///
/// One read of a long build log can bring tens of thousands, on the window's
/// thread, so the ones before are looked up by key and never walked.
pub fn remember(list: &mut Vec<Issue>, found: Vec<Issue>) -> bool {
    if found.is_empty() {
        return false;
    }
    let mut seen: HashSet<String> = list.iter().map(Issue::key).collect();
    let before = list.len();
    list.extend(found.into_iter().filter(|issue| seen.insert(issue.key())));
    let changed = list.len() > before;
    list.drain(..list.len().saturating_sub(CAP));
    changed
}

fn parse_line(raw: &str) -> Option<Issue> {
    if !has_word(raw.as_bytes()) {
        return None;
    }
    let line = clean_line(raw.trim());
    if !word_in_place(&line) {
        return None;
    }
    // Rust: `error[E0425]: cannot find value` / `warning: unused import`.
    if let Some(rest) = line.strip_prefix("error[") {
        if let Some((code, message)) = rest.split_once("]: ") {
            return Some(Issue {
                severity: Severity::Error,
                location: None,
                preview: None,
                message: cap(&format!("[{code}] {message}")),
            });
        }
    }
    if let Some(message) = line.strip_prefix("error: ") {
        return Some(Issue {
            severity: Severity::Error,
            location: None,
            preview: None,
            message: cap(message),
        });
    }
    if let Some(rest) = line.strip_prefix("warning[") {
        if let Some((code, message)) = rest.split_once("]: ") {
            return Some(Issue {
                severity: Severity::Warning,
                location: None,
                preview: None,
                message: cap(&format!("[{code}] {message}")),
            });
        }
    }
    if let Some(message) = line.strip_prefix("warning: ") {
        return Some(Issue {
            severity: Severity::Warning,
            location: None,
            preview: None,
            message: cap(message),
        });
    }
    if let Some(issue) = parse_tsc(&line) {
        return Some(issue);
    }
    // GCC/Clang: `path:line[:col]: error: message`. The location is the
    // part before the first `: error:` / `: warning:` marker.
    for (marker, severity) in [
        (": error: ", Severity::Error),
        (": warning: ", Severity::Warning),
        (": fatal error: ", Severity::Error),
    ] {
        if let Some((head, message)) = line.split_once(marker) {
            let location = head.trim();
            if location.is_empty() {
                continue;
            }
            return Some(Issue {
                severity,
                location: Some(cap(location)),
                preview: None,
                message: cap(message),
            });
        }
    }
    None
}

/// tsc: `path(12,5): error TS2322: message`, and on a terminal
/// `path:12:5 - error TS2322: message`. MSBuild writes the first one too.
fn parse_tsc(line: &str) -> Option<Issue> {
    for (word, severity) in [("error ", Severity::Error), ("warning ", Severity::Warning)] {
        for before in ["): ", " - "] {
            let ends = |at: usize| line[..at].ends_with(before);
            let Some((at, _)) = line.match_indices(word).find(|&(at, _)| ends(at)) else {
                continue;
            };
            let (head, rest) = (&line[..at - before.len()], &line[at + word.len()..]);
            let Some((code, message)) = rest.split_once(": ") else {
                continue;
            };
            let coded = code.starts_with(|c: char| c.is_ascii_alphabetic())
                && code.ends_with(|c: char| c.is_ascii_digit())
                && code.chars().all(|c| c.is_ascii_alphanumeric());
            let (path, place) = match before {
                "): " => head.rsplit_once('(')?,
                _ => {
                    let (rest, _) = head.rsplit_once(':')?;
                    let at = rest.rfind(':')?;
                    (&head[..at], &head[at + 1..])
                }
            };
            let place = place.replace(',', ":");
            let numbers = place.split(':').all(|n| n.parse::<u32>().is_ok());
            if coded && numbers && !path.is_empty() {
                return Some(Issue {
                    severity,
                    location: Some(cap(&format!("{path}:{place}"))),
                    preview: None,
                    message: cap(&format!("[{code}] {message}")),
                });
            }
        }
    }
    None
}

/// Every form below has the word at the start of the line and `:` or `[` after
/// it, or a space before it and `:` or a space after it. Most lines that only
/// mention an error end here.
fn word_in_place(line: &str) -> bool {
    WORDS.iter().any(|word| {
        line.match_indices(word).any(|(at, _)| {
            let after = line.as_bytes().get(at + word.len());
            match line.as_bytes()[..at].last() {
                None => matches!(after, Some(b':' | b'[')),
                Some(b' ') => matches!(after, Some(b':' | b' ')),
                Some(_) => false,
            }
        })
    })
}

/// [`clean`], without a copy of a line that has nothing to take out.
fn clean_line(raw: &str) -> Cow<'_, str> {
    if raw.len() <= MAX_MESSAGE && raw.bytes().all(|b| matches!(b, b' '..=b'~')) {
        return Cow::Borrowed(raw);
    }
    Cow::Owned(clean(raw))
}

pub(crate) fn clean(raw: &str) -> String {
    raw.chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
        })
        .take(MAX_MESSAGE)
        .collect()
}

fn cap(text: &str) -> String {
    text.chars()
        .take(MAX_MESSAGE)
        .collect::<String>()
        .trim()
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_errors_and_warnings_are_captured() {
        let rows = capture(
            "error[E0425]: cannot find value `x` in this scope\n\
             warning: unused import: `std::fmt`\n",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].severity, Severity::Error);
        assert_eq!(
            rows[0].message,
            "[E0425] cannot find value `x` in this scope"
        );
        assert_eq!(rows[0].location, None);
        assert_eq!(rows[1].severity, Severity::Warning);
        assert_eq!(rows[1].message, "unused import: `std::fmt`");
    }

    #[test]
    fn gcc_and_typescript_locations_are_kept() {
        let rows = capture(
            "src/main.c:10:5: error: expected ';' before '}' token\n\
             src/app.ts:22: warning: unused variable 'x'\n",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].location.as_deref(), Some("src/main.c:10:5"));
        assert_eq!(rows[0].message, "expected ';' before '}' token");
        assert_eq!(rows[1].location.as_deref(), Some("src/app.ts:22"));
        assert_eq!(rows[1].severity, Severity::Warning);
    }

    #[test]
    fn what_tsc_prints_is_captured() {
        for line in [
            "src/app.ts(22,7): error TS2322: Type 'string' is not assignable.",
            "src/app.ts:22:7 - error TS2322: Type 'string' is not assignable.",
        ] {
            let rows = capture(line);
            assert_eq!(rows.len(), 1, "{line}");
            assert_eq!(rows[0].location.as_deref(), Some("src/app.ts:22:7"));
            assert_eq!(rows[0].message, "[TS2322] Type 'string' is not assignable.");
        }
        assert!(capture("retry(s) - error rate: high").is_empty());
    }

    #[test]
    fn a_pane_remembers_the_newest_issues_once() {
        let log = |range: std::ops::Range<usize>| -> Vec<Issue> {
            capture(&range.map(|i| format!("error: {i}\n")).collect::<String>())
        };
        let numbers = |list: &[Issue]| -> Vec<usize> {
            list.iter().map(|i| i.message.parse().unwrap()).collect()
        };
        let mut list = Vec::new();
        assert!(!remember(&mut list, Vec::new()));
        assert!(remember(&mut list, log(0..3)));
        assert!(!remember(&mut list, log(1..3)), "nothing new");
        // twice in one read, and one that was there: its place stays
        let mut found = log(2..5);
        found.extend(log(4..6));
        assert!(remember(&mut list, found));
        assert_eq!(numbers(&list), [0, 1, 2, 3, 4, 5]);
        // comparing each with all before it took minutes for this many
        let started = std::time::Instant::now();
        assert!(remember(&mut list, log(0..50_000)));
        assert!(started.elapsed().as_secs() < 10);
        assert_eq!(numbers(&list), Vec::from_iter(50_000 - CAP..50_000));
    }

    /// The quick way past a line must not pass over any form.
    #[test]
    fn every_form_is_found_beside_words_that_are_not_one() {
        let forms = [
            "error[E1]: m",
            "error: m",
            "warning[W1]: m",
            "warning: m",
            "a.c:1: error: m",
            "a.c:1: warning: m",
            "a.c:1: fatal error: m",
            "a.ts(1,2): error TS1: m",
            "a.ts(1,2): warning TS1: m",
            "a.ts:1:2 - error TS1: m",
            "a.ts:1:2 - warning TS1: m",
        ];
        for form in forms {
            assert_eq!(capture(form).len(), 1, "{form}");
            assert_eq!(capture(&format!("  {form}  ")).len(), 1, "{form}");
            // an override inside the line is taken out before it is read
            let hidden = form.replacen("m", "\u{202E}m", 1);
            assert_eq!(capture(&hidden).len(), 1, "{form}");
        }
        let beside = "my error in warnings a.c:1: error: m";
        assert_eq!(capture(beside).len(), 1);
        assert!(capture("errors: 3 warnings: 4").is_empty());
    }

    #[test]
    fn ordinary_output_and_embedded_words_are_not_issues() {
        assert!(capture("server returned an error but retried\n").is_empty());
        assert!(capture("the error: was shown by the program\n").is_empty());
        assert!(capture("0 errors, 0 warnings\n").is_empty());
    }

    #[test]
    fn a_fatal_error_is_an_error() {
        let rows = capture("src/lib.rs:7: fatal error: could not open input\n");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].severity, Severity::Error);
        assert_eq!(rows[0].location.as_deref(), Some("src/lib.rs:7"));
    }

    #[test]
    fn controls_and_bidi_overrides_are_removed() {
        let rows = capture("error: bad \u{202e}name\u{7}\n");
        assert_eq!(rows.len(), 1);
        assert!(!rows[0].message.contains('\u{202e}'));
        assert!(!rows[0].message.contains('\u{7}'));
    }

    #[test]
    fn the_source_line_after_a_diagnostic_is_its_preview() {
        let rows = capture("src/a.rs:1:1: error: boom\n    let x = ;\n");
        assert_eq!(rows[0].preview.as_deref(), Some("let x = ;"));
        // another diagnostic is not a preview, and neither is a blank line
        let two = capture("error: one\nerror: two\n");
        assert_eq!(two[0].preview, None);
        assert_eq!(two[1].preview, None);
        assert_eq!(capture("error: one\n\n").len(), 1);
        // the preview is sanitized like everything else stored
        let ctrl = capture("error: bad\n  \u{202e}snippet\u{7}\n");
        assert_eq!(ctrl[0].preview.as_deref(), Some("snippet"));
    }

    #[test]
    fn a_repeated_diagnostic_has_the_same_key() {
        let a = &capture("src/a.rs:1:1: error: boom\n")[0];
        let b = &capture("src/a.rs:1:1: error: boom\n")[0];
        assert_eq!(a.key(), b.key());
        assert!(a.label().contains("src/a.rs:1:1"));
    }
}
