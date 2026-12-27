//! Frame pacing for terminal output, from what a frame costs on this machine.
//!
//! Output asks for a frame on every wakeup. Where a frame takes a millisecond
//! that is free, and the display's own refresh is the limit. Where it takes a
//! tenth of a second (a CPU-drawn window, an old laptop) the same rule spends
//! every core on frames nobody can follow, and the program printing the text
//! waits for them. So an expensive frame is followed by a rest as long as the
//! frame was: drawing gets at most half the time, and the text the other half.
//!
//! There is no list of slow machines. The last few frames are the
//! measurement, so a fast PC never rests, and one that slows down under load
//! starts to. A frame the user asked for (a key, the wheel, a drag) is never
//! held back.

use std::time::{Duration, Instant};

/// Two refreshes at 60 Hz. Below this a frame may be waiting for the display
/// rather than working, and nobody would see a rest anyway.
const CHEAP: Duration = Duration::from_millis(33);
/// The longest rest, so one stalled frame cannot freeze the output.
const LONGEST_REST: Duration = Duration::from_millis(200);
/// Output this soon after a key is probably its echo: draw it at once.
const ECHO: Duration = Duration::from_millis(250);

#[derive(Debug, Default)]
pub struct Pacer {
    /// Smoothed cost of a frame, `None` until one was drawn.
    cost: Option<Duration>,
    ended: Option<Instant>,
    /// A frame that output asked for during a rest.
    due: Option<Instant>,
}

impl Pacer {
    /// A frame was drawn. It shows everything up to now, so a frame that was
    /// waiting for its turn is no longer needed.
    pub fn drew(&mut self, started: Instant, ended: Instant) {
        let took = ended.saturating_duration_since(started);
        self.cost = Some(self.cost.map_or(took, |before| (before + took) / 2));
        self.ended = Some(ended);
        self.due = None;
    }

    /// Output arrived. `true`: draw now. `false`: [`Self::due`] says when.
    pub fn output(&mut self, now: Instant, last_key: Instant) -> bool {
        let rested = self.ended.map(|ended| ended + self.rest());
        match rested {
            Some(at) if at > now && now.saturating_duration_since(last_key) >= ECHO => {
                self.due = Some(at);
                false
            }
            _ => true,
        }
    }

    /// When the held-back frame is drawn, if there is one.
    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    fn rest(&self) -> Duration {
        match self.cost {
            Some(cost) if cost > CHEAP => cost.min(LONGEST_REST),
            _ => Duration::ZERO,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);

    /// Output every millisecond for a second, each frame costing `cost`.
    /// Returns how many frames were drawn and the time spent drawing.
    fn flood(cost: Duration) -> (u32, Duration) {
        let t0 = Instant::now();
        let end = t0 + Duration::from_secs(1);
        let long_ago = t0.checked_sub(Duration::from_secs(5)).unwrap();
        let mut pacer = Pacer::default();
        let (mut now, mut frames, mut drawing) = (t0, 0, Duration::ZERO);
        while now < end {
            if pacer.output(now, long_ago) || pacer.due().is_some_and(|at| now >= at) {
                pacer.drew(now, now + cost);
                now += cost;
                frames += 1;
                drawing += cost;
            }
            now += MS;
        }
        (frames, drawing)
    }

    #[test]
    fn a_fast_machine_never_rests() {
        // one frame per millisecond of output, plus the millisecond it took
        assert_eq!(flood(MS).0, 500);
        // a frame that only waited for a 60 Hz display is not a slow one
        assert!(flood(17 * MS).1 > Duration::from_millis(900));
    }

    #[test]
    fn a_slow_machine_gives_half_its_time_to_the_output() {
        for cost in [40, 80, 120] {
            let (frames, drawing) = flood(cost * MS);
            assert!(
                drawing <= Duration::from_millis(500 + u64::from(cost)),
                "{cost} ms frames took {drawing:?} of a second"
            );
            assert!(frames >= 3, "{cost} ms: the screen still moves");
        }
    }

    #[test]
    fn a_keys_echo_is_drawn_at_once_on_a_slow_machine() {
        let t0 = Instant::now();
        let mut pacer = Pacer::default();
        pacer.drew(t0, t0 + 120 * MS);
        let now = t0 + 130 * MS;
        assert!(pacer.output(now, t0 + 125 * MS));
        assert_eq!(pacer.due(), None);
    }

    #[test]
    fn the_last_output_of_a_burst_still_gets_its_frame() {
        let t0 = Instant::now();
        let long_ago = t0.checked_sub(Duration::from_secs(5)).unwrap();
        let mut pacer = Pacer::default();
        pacer.drew(t0, t0 + 100 * MS);
        assert!(!pacer.output(t0 + 110 * MS, long_ago));
        assert_eq!(pacer.due(), Some(t0 + 200 * MS));
        // later output in the same rest does not push the frame back
        assert!(!pacer.output(t0 + 190 * MS, long_ago));
        assert_eq!(pacer.due(), Some(t0 + 200 * MS));
        // any frame drawn meanwhile (a scroll, a click) already shows it
        pacer.drew(t0 + 191 * MS, t0 + 195 * MS);
        assert_eq!(pacer.due(), None);
    }

    #[test]
    fn one_stalled_frame_cannot_freeze_the_output() {
        let t0 = Instant::now();
        let long_ago = t0.checked_sub(Duration::from_secs(5)).unwrap();
        let mut pacer = Pacer::default();
        pacer.drew(t0, t0 + Duration::from_secs(4));
        assert!(!pacer.output(t0 + Duration::from_secs(4), long_ago));
        assert_eq!(
            pacer.due(),
            Some(t0 + Duration::from_secs(4) + LONGEST_REST)
        );
    }
}
