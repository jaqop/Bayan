//! Directory frecency: frequency weighted by recency.
//!
//! Every accepted OSC 7 / OSC 9;9 directory report is a visit. A directory
//! used often and recently scores above one used often long ago, and above
//! one used once yesterday. The palette offers the top directories, so
//! "open a tab where I was working" does not require remembering the path.
//!
//! Scoring is pure: callers pass `now` in seconds, which keeps the tests
//! deterministic. The file is bounded and pruned to [`CAP`] entries.

use std::collections::BTreeMap;

/// Half-life of a visit. After a week an old visit is worth half as much.
const HALF_LIFE_SECS: f64 = 7.0 * 24.0 * 60.0 * 60.0;

/// Most directories remembered. A terminal does not need a filesystem index;
/// the tail is the least useful by construction.
pub const CAP: usize = 64;

/// One directory's accumulated visits.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    pub visits: u32,
    /// Unix seconds of the most recent visit.
    pub last: u64,
}

/// A bounded frecency table keyed by the directory path as reported.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Frecency {
    #[serde(default)]
    entries: BTreeMap<String, Entry>,
}

impl Frecency {
    /// Fold one visit into the table. An empty or control-bearing path is
    /// ignored; paths were already accepted as local before they get here.
    pub fn visit(&mut self, cwd: &str, now: u64) {
        let Some(cwd) = normalize(cwd) else {
            return;
        };
        let key = self.key_for(&cwd);
        let entry = self.entries.entry(key).or_default();
        entry.visits = entry.visits.saturating_add(1);
        entry.last = now;
        self.prune(now);
    }

    /// The decaying score of `cwd` at `now`. Unknown paths score zero.
    #[cfg(test)]
    pub fn score(&self, cwd: &str, now: u64) -> f64 {
        let Some(cwd) = normalize(cwd) else {
            return 0.0;
        };
        let Some(entry) = self
            .entries
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(&cwd))
            .map(|(_, entry)| entry)
        else {
            return 0.0;
        };
        score(entry, now)
    }

    /// The highest-scoring directories at `now`, most useful first.
    pub fn top(&self, now: u64, limit: usize) -> Vec<String> {
        let mut rows: Vec<(&String, f64, u64)> = self
            .entries
            .iter()
            .map(|(path, entry)| (path, score(entry, now), entry.last))
            .collect();
        rows.sort_by(|a, b| {
            b.1.partial_cmp(&a.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| a.0.cmp(b.0))
        });
        rows.into_iter()
            .take(limit)
            .map(|(path, _, _)| path.clone())
            .collect()
    }

    /// What another window saved since this one read the file. Both began from
    /// the same counts, so the higher one is taken, never the sum.
    pub fn merge(&mut self, saved: Self, now: u64) {
        for (path, theirs) in saved.entries {
            let key = self.key_for(&path);
            let entry = self.entries.entry(key).or_default();
            entry.visits = entry.visits.max(theirs.visits);
            entry.last = entry.last.max(theirs.last);
        }
        self.prune(now);
    }

    /// Drop paths that no longer exist. Called once when the file is loaded,
    /// so a deleted project does not sit at the top of the palette forever.
    pub fn retain_existing(&mut self, exists: impl Fn(&str) -> bool) {
        self.entries.retain(|path, _| exists(path));
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// A case-insensitive Windows path already in the table wins over a
    /// differently-cased spelling, so `C:\Src` and `C:\src` are one entry.
    fn key_for(&self, cwd: &str) -> String {
        self.entries
            .keys()
            .find(|key| key.eq_ignore_ascii_case(cwd))
            .cloned()
            .unwrap_or_else(|| cwd.to_string())
    }

    fn prune(&mut self, now: u64) {
        while self.entries.len() > CAP {
            let Some(victim) = self
                .entries
                .iter()
                .min_by(|a, b| {
                    score(a.1, now)
                        .partial_cmp(&score(b.1, now))
                        .unwrap_or(std::cmp::Ordering::Equal)
                        .then_with(|| a.1.last.cmp(&b.1.last))
                })
                .map(|(path, _)| path.clone())
            else {
                return;
            };
            self.entries.remove(&victim);
        }
    }
}

fn score(entry: &Entry, now: u64) -> f64 {
    let age = now.saturating_sub(entry.last) as f64;
    entry.visits as f64 * 0.5f64.powf(age / HALF_LIFE_SECS)
}

/// Trim, reject controls, and unify separators. A trailing separator is
/// removed so `C:\src\` and `C:\src` are one directory; a drive root keeps
/// its backslash (`C:\`).
pub fn normalize(cwd: &str) -> Option<String> {
    let cwd = cwd.trim();
    if cwd.is_empty() || cwd.chars().any(char::is_control) {
        return None;
    }
    let mut path = cwd.replace('/', "\\");
    while path.len() > 3 && path.ends_with('\\') {
        path.pop();
    }
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 60 * 60;

    #[test]
    fn a_folder_another_window_saved_is_kept() {
        let mut here = Frecency::default();
        here.visit("C:\\src", 10);
        let mut there = here.clone();
        here.visit("C:\\src", 20);
        there.visit("C:\\work", 30);
        here.merge(there, 40);
        assert_eq!(here.len(), 2);
        assert_eq!(here.entries["C:\\src"].visits, 2);
        assert_eq!(here.entries["C:\\work"].last, 30);
    }

    #[test]
    fn a_visit_increments_and_stamps_the_directory() {
        let mut f = Frecency::default();
        f.visit(r"C:\src", 100);
        f.visit(r"C:\src", 200);
        assert_eq!(f.len(), 1);
        assert_eq!(f.score(r"C:\src", 200), 2.0);
    }

    #[test]
    fn recent_visits_outrank_old_ones_with_the_same_count() {
        let mut f = Frecency::default();
        f.visit(r"C:\old", 0);
        f.visit(r"C:\new", DAY * 30);
        let top = f.top(DAY * 30, 2);
        assert_eq!(top, [r"C:\new", r"C:\old"]);
    }

    #[test]
    fn a_week_halves_the_score() {
        let mut f = Frecency::default();
        f.visit(r"C:\src", 0);
        let week = 7 * DAY;
        assert!((f.score(r"C:\src", week) - 0.5).abs() < 1e-9);
        assert!((f.score(r"C:\src", 2 * week) - 0.25).abs() < 1e-9);
    }

    #[test]
    fn separators_and_trailing_slashes_are_one_directory() {
        let mut f = Frecency::default();
        f.visit(r"C:/src/", 10);
        f.visit(r"C:\src", 11);
        assert_eq!(f.len(), 1);
        assert_eq!(f.top(11, 1), [r"C:\src"]);
        assert_eq!(f.score(r"C:\src\", 11), 2.0);
    }

    #[test]
    fn a_drive_root_keeps_its_backslash() {
        assert_eq!(normalize("C:/"), Some(r"C:\".to_string()));
        assert_eq!(normalize(r"C:\src\\"), Some(r"C:\src".to_string()));
    }

    #[test]
    fn empty_and_control_paths_are_ignored() {
        let mut f = Frecency::default();
        f.visit("", 1);
        f.visit("  ", 1);
        f.visit("C:\u{7}src", 1);
        assert!(f.is_empty());
        assert_eq!(normalize(""), None);
    }

    #[test]
    fn the_table_is_pruned_to_the_cap_by_weight() {
        let mut f = Frecency::default();
        f.visit(r"C:\keep", 0);
        for i in 0..CAP {
            f.visit(&format!(r"C:\dir{i}"), 1);
        }
        assert_eq!(f.len(), CAP);
        // The single old visit is the cheapest entry and falls off first.
        assert!(!f.top(1, CAP).iter().any(|p| p == r"C:\keep"));
    }

    #[test]
    fn retain_existing_drops_paths_that_are_gone() {
        let mut f = Frecency::default();
        f.visit(r"C:\keep", 1);
        f.visit(r"C:\gone", 1);
        f.retain_existing(|p| p == r"C:\keep");
        assert_eq!(f.top(1, 4), [r"C:\keep"]);
    }

    #[test]
    fn serialization_round_trips() {
        let mut f = Frecency::default();
        f.visit(r"C:\src", 42);
        let json = serde_json::to_string(&f).unwrap();
        let back: Frecency = serde_json::from_str(&json).unwrap();
        assert_eq!(back, f);
    }
}
