//! When each scrollback line arrived, for the timestamped history export.
//!
//! Every line that lands in one PTY read gets the same time, so one entry per
//! read covers all of them. The first version kept a map with an entry per
//! line and walked the whole map on every read to drop evicted lines. With a
//! full 10,000-line scrollback that walk ran for each 64 KiB of output.

use std::collections::VecDeque;
use std::time::SystemTime;

/// A malformed stream must not grow this without bound when the grid's own
/// scrollback cap is unusually large.
const MAX_LINES: u64 = 20_000;
/// Lines kept below the cursor once [`MAX_LINES`] is passed.
const KEEP_LINES: u64 = 10_000;

#[derive(Clone, Debug, Default)]
pub struct LineTimes {
    /// `(first absolute line, arrival)` in ascending line order. A run ends
    /// where the next one starts; the newest ends at `last`.
    runs: VecDeque<(u64, SystemTime)>,
    /// Newest line that has a time. Editing an older row does not move it.
    last: Option<u64>,
    /// Lines below this were evicted, or dropped by the cap.
    floor: u64,
}

impl LineTimes {
    /// The cursor is on absolute line `current` after a read. Lines not seen
    /// before get `now()`; a line that already has a time keeps it.
    pub fn note(&mut self, current: u64, evicted: u64, now: impl FnOnce() -> SystemTime) {
        let first = self.last.map_or(current, |last| last.saturating_add(1));
        if first <= current {
            self.runs.push_back((first, now()));
            self.last = Some(current);
        }
        self.floor = self.floor.max(evicted);
        if self.len() > MAX_LINES {
            self.floor = self.floor.max(current.saturating_sub(KEEP_LINES));
        }
        // A run is finished once the next one starts at or below the floor.
        while self
            .runs
            .get(1)
            .is_some_and(|&(line, _)| line <= self.floor)
        {
            self.runs.pop_front();
        }
    }

    /// A resize gave the lines other numbers: `to` has the new one, or none
    /// for a line that was dropped. `oldest` is the first line left.
    pub fn follow(&mut self, oldest: u64, mut to: impl FnMut(u64) -> Option<u64>) {
        let mut moved = |line| to(line).map_or(oldest, |line| line.max(oldest));
        for (first, _) in &mut self.runs {
            *first = moved(*first);
        }
        self.floor = moved(self.floor);
        self.last = self.last.and_then(to);
    }

    pub fn get(&self, line: u64) -> Option<SystemTime> {
        if line < self.floor || self.last.is_none_or(|last| line > last) {
            return None;
        }
        let i = self.runs.partition_point(|&(first, _)| first <= line);
        i.checked_sub(1).map(|i| self.runs[i].1)
    }

    /// Lines that have a time.
    pub fn len(&self) -> u64 {
        let Some((&(first, _), last)) = self.runs.front().zip(self.last) else {
            return 0;
        };
        (last + 1).saturating_sub(first.max(self.floor))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::time::Duration;

    /// The per-line map this replaced, kept as the reference.
    #[derive(Default)]
    struct PerLine {
        times: BTreeMap<u64, SystemTime>,
        last: Option<u64>,
    }

    impl PerLine {
        fn note(&mut self, current: u64, evicted: u64, now: SystemTime) {
            let first = self.last.map_or(current, |last| last.saturating_add(1));
            if first <= current {
                for line in first..=current {
                    self.times.insert(line, now);
                }
                self.last = Some(current);
            }
            self.times.retain(|line, _| *line >= evicted);
            if self.times.len() > 20_000 {
                let floor = current.saturating_sub(10_000);
                self.times.retain(|line, _| *line >= floor);
            }
        }
    }

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    #[test]
    fn runs_answer_like_one_entry_per_line() {
        // (cursor line, evicted): growth, a cursor that moves up, eviction,
        // a clear that evicts past the newest line, and a jump over the cap.
        let steps = [
            (3, 0),
            (3, 0),
            (10, 0),
            (5, 0),
            (12, 4),
            (40, 11),
            (41, 60),
            (55, 60),
            (70, 60),
            (15_000, 60),
            (25_000, 60),
            (25_001, 60),
            (24_000, 60),
            (60_000, 45_000),
        ];
        let (mut new, mut old) = (LineTimes::default(), PerLine::default());
        for (i, (current, evicted)) in steps.into_iter().enumerate() {
            let now = at(i as u64);
            new.note(current, evicted, || now);
            old.note(current, evicted, now);
            assert_eq!(new.len(), old.times.len() as u64, "step {i}");
            for line in 0..=current + 100 {
                assert_eq!(
                    new.get(line),
                    old.times.get(&line).copied(),
                    "step {i} line {line}"
                );
            }
        }
    }

    #[test]
    fn a_full_scrollback_keeps_entries_per_read_not_per_line() {
        let mut times = LineTimes::default();
        for read in 0..1_000u64 {
            let current = read * 500;
            times.note(current, current.saturating_sub(10_000), || at(read));
        }
        assert_eq!(times.len(), 10_001);
        assert!(times.runs.len() <= 21, "{} runs", times.runs.len());
    }
}
