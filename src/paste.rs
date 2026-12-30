//! Paste history and explicit, reversible-by-inspection transformations.
//!
//! History is memory-only by default. The caller chooses whether to persist
//! it, and elevated windows neither load nor save it. Entries are bounded in
//! count and size: an oversized paste is still pasted normally, but is not
//! silently truncated into a different history entry.
//!
//! A transformation never writes to a pane itself. It returns text for the
//! ordinary confirmation card, so Base64, quoting, or an edit is visible
//! before Enter sends anything.

use std::collections::VecDeque;

/// Most clipboard entries remembered in one window.
pub const CAP: usize = 32;

/// Largest entry retained. Larger pastes are not truncated into a misleading
/// history item; they simply bypass history.
pub const MAX_ENTRY_CHARS: usize = 64 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct History {
    /// Newest first. Duplicate text moves to the front instead of repeating.
    entries: VecDeque<String>,
}

impl History {
    pub fn remember(&mut self, text: &str) {
        if text.is_empty() || text.chars().count() > MAX_ENTRY_CHARS {
            return;
        }
        self.entries.retain(|entry| entry != text);
        self.entries.push_front(text.to_string());
        self.entries.truncate(CAP);
    }

    pub fn iter(&self) -> impl Iterator<Item = &String> {
        self.entries.iter()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Deserialize defensively: a hand-edited file cannot bypass the same
    /// bounds and de-duplication as live clipboard input.
    pub fn from_entries(entries: Vec<String>) -> Self {
        let mut history = Self::default();
        for text in entries.into_iter().rev() {
            history.remember(&text);
        }
        history
    }

    /// Entries of another window's history, behind this one's.
    pub fn add_older(&mut self, entries: Vec<String>) {
        let mut all: Vec<String> = std::mem::take(&mut self.entries).into();
        all.extend(entries);
        // the first of two equal ones is the newer
        *self = Self::from_entries(all);
    }

    pub fn into_entries(self) -> Vec<String> {
        self.entries.into()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transform {
    Base64Encode,
    Base64Decode,
    PowerShellQuote,
    PosixQuote,
    JsonString,
}

impl Transform {
    pub const ALL: [Transform; 5] = [
        Transform::Base64Encode,
        Transform::Base64Decode,
        Transform::PowerShellQuote,
        Transform::PosixQuote,
        Transform::JsonString,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Transform::Base64Encode => crate::lang::tr("ترميز Base64", "Base64 encode"),
            Transform::Base64Decode => crate::lang::tr("فك ترميز Base64", "Base64 decode"),
            Transform::PowerShellQuote => {
                crate::lang::tr("اقتباس PowerShell", "PowerShell single-quote")
            }
            Transform::PosixQuote => crate::lang::tr("اقتباس POSIX", "POSIX single-quote"),
            Transform::JsonString => crate::lang::tr("سلسلة JSON", "JSON string escape"),
        }
    }

    pub fn apply(self, text: &str) -> Result<String, String> {
        match self {
            Transform::Base64Encode => {
                use base64::Engine as _;
                Ok(base64::engine::general_purpose::STANDARD.encode(text.as_bytes()))
            }
            Transform::Base64Decode => {
                use base64::Engine as _;
                let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(compact)
                    .map_err(|_| {
                        crate::lang::tr("نص Base64 غير صالح", "Invalid Base64 text").to_string()
                    })?;
                String::from_utf8(bytes).map_err(|_| {
                    crate::lang::tr(
                        "الناتج ليس نص UTF-8",
                        "The decoded bytes are not UTF-8 text",
                    )
                    .to_string()
                })
            }
            Transform::PowerShellQuote => Ok(format!("'{}'", text.replace('\'', "''"))),
            Transform::PosixQuote => Ok(format!("'{}'", text.replace('\'', "'\\''"))),
            Transform::JsonString => serde_json::to_string(text).map_err(|error| error.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn another_windows_history_goes_behind_this_ones() {
        let list = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let mut h = History::from_entries(list(&["new", "both"]));
        h.add_older(list(&["both", "theirs"]));
        assert_eq!(h.into_entries(), list(&["new", "both", "theirs"]));
    }

    fn nth(history: &History, index: usize) -> Option<&str> {
        history.iter().nth(index).map(String::as_str)
    }

    #[test]
    fn history_is_newest_first_deduplicated_and_bounded() {
        let mut history = History::default();
        history.remember("one");
        history.remember("two");
        history.remember("one");
        assert_eq!(nth(&history, 0), Some("one"));
        assert_eq!(nth(&history, 1), Some("two"));
        assert_eq!(nth(&history, 2), None);
        for i in 0..CAP + 4 {
            history.remember(&format!("entry {i}"));
        }
        assert_eq!(history.iter().count(), CAP);
        assert_eq!(
            nth(&history, 0),
            Some(format!("entry {}", CAP + 3).as_str())
        );
        assert!(nth(&history, CAP).is_none());
    }

    #[test]
    fn empty_and_oversized_entries_do_not_replace_history() {
        let mut history = History::default();
        history.remember("keep");
        history.remember("");
        history.remember(&"x".repeat(MAX_ENTRY_CHARS + 1));
        assert_eq!(nth(&history, 0), Some("keep"));
        assert_eq!(history.iter().count(), 1);
    }

    #[test]
    fn loading_enforces_the_same_bounds_and_order() {
        let history =
            History::from_entries(vec!["new".into(), "old".into(), "new".into(), "".into()]);
        assert_eq!(nth(&history, 0), Some("new"));
        assert_eq!(nth(&history, 1), Some("old"));
        assert_eq!(history.iter().count(), 2);
        let entries = history.into_entries();
        assert_eq!(
            History::from_entries(entries.clone()).into_entries(),
            entries
        );
    }

    #[test]
    fn base64_round_trips_unicode_and_multiline_text() {
        let source = "مرحبا\nsecond line\u{0}";
        let encoded = Transform::Base64Encode.apply(source).unwrap();
        assert_eq!(Transform::Base64Decode.apply(&encoded).unwrap(), source);
        let wrapped = format!("{}\n", encoded);
        assert_eq!(Transform::Base64Decode.apply(&wrapped).unwrap(), source);
    }

    #[test]
    fn invalid_base64_and_non_utf8_results_are_refused() {
        assert!(Transform::Base64Decode.apply("not base64!").is_err());
        // 0xff is valid Base64 data but not a UTF-8 string.
        assert!(Transform::Base64Decode.apply("/w==").is_err());
    }

    #[test]
    fn shell_and_json_quoting_escape_special_characters() {
        assert_eq!(
            Transform::PowerShellQuote.apply("it's $HOME").unwrap(),
            "'it''s $HOME'"
        );
        assert_eq!(
            Transform::PosixQuote.apply("it's $HOME").unwrap(),
            "'it'\\''s $HOME'"
        );
        assert_eq!(
            Transform::JsonString.apply("a\n\"b\"").unwrap(),
            "\"a\\n\\\"b\\\"\""
        );
    }
}
