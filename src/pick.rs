//! What a row holds that is worth copying without a mouse: commit ids, paths,
//! addresses, numbers. Hint labels (`main.rs`) show a letter over each one.
//!
//! The kinds are those of WezTerm's quick select. Links keep their own spans
//! (`link.rs`); these are only for the rest of the row.

use std::ops::Range;
use std::sync::OnceLock;

/// Kinds in the order they are tried at one position, the most specific
/// first: a UUID is not to come out as its first eight hex digits.
const KINDS: &[&str] = &[
    // UUID
    r"\b[0-9a-fA-F]{8}(?:-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}\b",
    // container digest
    r"\bsha256:[0-9a-f]{12,64}\b",
    // IPv4, with the prefix length or the port
    r"\b(?:\d{1,3}\.){3}\d{1,3}(?:/\d{1,2}|:\d{1,5})?\b",
    // MAC, and IPv6 with at least three groups
    r"\b(?:[0-9a-fA-F]{2}[:-]){5}[0-9a-fA-F]{2}\b",
    r"\b(?:[0-9a-fA-F]{1,4}:){2,7}(?::?[0-9a-fA-F]{1,4}){1,2}\b",
    // a path from a root, a drive, home or the current folder
    r"(?:\b[A-Za-z]:|\.{1,2}|~)?[\\/][\w.@+-]+(?:[\\/][\w.@+-]+)*[\\/]?",
    // a path with no root
    r"\b[\w.@+-]+(?:[\\/][\w.@+-]+)+[\\/]?",
    // a file name
    r"\b[\w+-]+(?:\.[\w+-]+)*\.[A-Za-z][A-Za-z0-9]{0,9}\b",
    // address, color
    r"\b0x[0-9a-fA-F]+\b",
    r"#[0-9a-fA-F]{6}\b",
    // commit id, or a long number
    r"\b(?:[0-9a-f]{7,40}|\d{4,})\b",
];

fn kinds() -> &'static regex::Regex {
    static ALL: OnceLock<regex::Regex> = OnceLock::new();
    ALL.get_or_init(|| regex::Regex::new(&KINDS.join("|")).expect("the kinds are valid patterns"))
}

/// Byte ranges of `row` that can be picked, left to right, never overlapping.
pub fn tokens(row: &str) -> Vec<Range<usize>> {
    kinds()
        .find_iter(row)
        .filter_map(|m| {
            // The end of a sentence is not part of a path.
            let text = m.as_str().trim_end_matches('.');
            worth_it(text).then(|| m.start()..m.start() + text.len())
        })
        .collect()
}

/// Whether a match is more than a word that happens to fit a kind.
fn worth_it(text: &str) -> bool {
    if text.chars().count() < 3 {
        return false;
    }
    let digits = text.bytes().any(|b| b.is_ascii_digit());
    if text.bytes().all(|b| b.is_ascii_hexdigit()) {
        // `defaced` and `effaced` are English.
        return digits;
    }
    // `and/or`, `TCP/IP`, `1/2`: one separator between two bare words, at
    // least one of them too short for a folder.
    let rooted = text.starts_with(['/', '\\', '.', '~']) || text.contains([':', '.']);
    match text.split(['/', '\\']).collect::<Vec<_>>()[..] {
        [a, b] if !rooted => a.chars().count() > 2 && (b.is_empty() || b.chars().count() > 2),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn picked(row: &str) -> Vec<&str> {
        tokens(row).into_iter().map(|r| &row[r]).collect()
    }

    #[test]
    fn developer_output_gives_what_one_would_copy() {
        for (row, want) in [
            ("2a2d6a6 Merge pull request #145", vec!["2a2d6a6"]),
            (" M src/main.rs", vec!["src/main.rs"]),
            (
                "?? docs/new folder/a_b-c.md",
                vec!["docs/new", "folder/a_b-c.md"],
            ),
            ("modified:   README.md", vec!["README.md"]),
            (r"cd C:\Users\Admin\Bayan>", vec![r"C:\Users\Admin\Bayan"]),
            (
                "cp ~/.ssh/config ./x ../y/",
                vec!["~/.ssh/config", "./x", "../y/"],
            ),
            ("inet 192.168.1.20/24 brd", vec!["192.168.1.20/24"]),
            ("listening on 127.0.0.1:8080", vec!["127.0.0.1:8080"]),
            ("fe80:0:0:1::5e2 up", vec!["fe80:0:0:1::5e2"]),
            ("ether 0a:1b:2c:3d:4e:5f", vec!["0a:1b:2c:3d:4e:5f"]),
            (
                "id 3f2504e0-4f89-11d3-9a0c-0305e82c3301.",
                vec!["3f2504e0-4f89-11d3-9a0c-0305e82c3301"],
            ),
            ("panic at 0x7ff6deadbeef", vec!["0x7ff6deadbeef"]),
            ("color #fb1153; pid 48213", vec!["#fb1153", "48213"]),
            ("see src/lib.rs.", vec!["src/lib.rs"]),
        ] {
            assert_eq!(picked(row), want, "{row}");
        }
    }

    #[test]
    fn prose_gives_nothing() {
        for row in [
            "",
            "and/or TCP/IP 1/2 yes",
            "the facade was defaced",
            "at 12 of 100, 3.5 times",
            "std::fs::read",
            "مرحبا بالعالم / كيف الحال",
        ] {
            assert_eq!(picked(row), Vec::<&str>::new(), "{row}");
        }
    }

    #[test]
    fn a_path_between_arabic_words_is_cut_at_the_spaces() {
        assert_eq!(picked("الملف src/مشروع/a.rs جاهز"), vec!["src/مشروع/a.rs"]);
    }
}
