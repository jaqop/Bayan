//! How often output may wake the window, and how often it may draw it.
//!
//! **Drawing** ([`Pacer`]) follows what a frame costs on this machine. Output
//! asks for a frame on every wakeup. Where a frame takes a millisecond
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
//!
//! **Waking** ([`Wake`], [`Gate`]) is limited separately. The console host
//! hands over a flood one line at a time, 200,000 reads for a 16 MB file, and
//! the window has no use for being woken by each. So once a pane floods, the
//! window looks at it on a timer instead: every 8 ms, and every millisecond
//! for a moment after a key, whose echo comes in with the flood
//! ([`look_every`]).
//!
//! **Reading** ([`Reads`]) lets the same flood pile up for two milliseconds
//! between reads. Measured on two four-core machines with no GPU, that took 12
//! to 20% off a 16 MB file; slowing the wakeups alone changed nothing there.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::time::{Duration, Instant};

/// Half a refresh at 60 Hz. A frame that works less than this leaves the
/// machine alone anyway.
const CHEAP: Duration = Duration::from_millis(8);
/// Two refreshes at 60 Hz. A wait for a buffer up to this long is the display
/// keeping time; a longer one is the machine still busy showing the last
/// frames, and counts as work.
const VSYNC: Duration = Duration::from_millis(33);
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
    /// `waited` is the part of it spent waiting for a buffer to draw into.
    pub fn drew(&mut self, started: Instant, ended: Instant, waited: Duration) {
        let mut took = ended.saturating_duration_since(started);
        if waited <= VSYNC {
            took = took.saturating_sub(waited);
        }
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

/// Wakeups inside one [`BURST`] that are still delivered one by one. A key's
/// echo is one to three reads.
const PROMPT_WAKES: u32 = 4;
const BURST: Duration = Duration::from_millis(16);

/// How often a flooding pane is read. `seen`: it is on the tab the window
/// shows; another one needs no more than its dot does. `since_key`: how long
/// ago the user last typed into it, `None` when the keys go to another pane.
pub fn look_every(seen: bool, since_key: Option<Duration>) -> Duration {
    Duration::from_millis(match (seen, since_key.is_some_and(|ago| ago < ECHO)) {
        (true, true) => 1,
        (true, false) => 8,
        (false, _) => 50,
    })
}

/// Shared by a pane's reader thread and the window.
#[derive(Debug, Default)]
pub struct Wake {
    /// The window knows to look: an event is queued, or [`Gate`] has a timer.
    told: AtomicBool,
    /// Output reached the grid since the window last looked.
    fresh: AtomicBool,
}

impl Wake {
    /// Output is on the grid. `true`: post the event that tells the window.
    pub fn announce(&self) -> bool {
        self.fresh.store(true, SeqCst);
        !self.told.swap(true, SeqCst)
    }
}

/// The window's side of [`Wake`]: when a flooding pane is looked at next.
#[derive(Debug, Default)]
pub struct Gate {
    burst: Option<(Instant, u32)>,
    until: Option<Instant>,
}

impl Gate {
    /// Call before reading the grid for a queued event. While the pane floods
    /// the reader stays quiet for `every`, and [`Self::reopen`] looks instead.
    /// Output that lands after this call is announced again either way.
    pub fn look(&mut self, wake: &Wake, now: Instant, every: Duration) {
        let count = match self.burst {
            Some((since, n)) if now.saturating_duration_since(since) < BURST => {
                self.burst = Some((since, n + 1));
                n + 1
            }
            _ => {
                self.burst = Some((now, 1));
                1
            }
        };
        if count > PROMPT_WAKES {
            self.until = Some(now + every);
        } else if self.until.is_none() {
            wake.told.store(false, SeqCst);
        }
        wake.fresh.store(false, SeqCst);
    }

    /// When to call [`Self::reopen`]. `None` while the pane is not flooding.
    pub fn until(&self) -> Option<Instant> {
        self.until
    }

    /// A key was typed: a look that is further away than `every` moves up to
    /// it. One that is nearer stays, and a quiet pane needs none.
    pub fn hurry(&mut self, now: Instant, every: Duration) {
        self.until = self.until.map(|at| at.min(now + every));
    }

    /// The timer ran out. `true`: there is output to read now, and the flood
    /// goes on. `false`: the pane is quiet, and its next read is an event.
    pub fn reopen(&mut self, wake: &Wake, now: Instant, every: Duration) -> bool {
        if wake.fresh.swap(false, SeqCst) {
            self.until = Some(now + every);
            return true;
        }
        self.until = None;
        self.burst = None;
        wake.told.store(false, SeqCst);
        // a read between the two stores saw `told` and posted nothing
        wake.fresh.load(SeqCst) && {
            wake.told.store(true, SeqCst);
            wake.fresh.store(false, SeqCst);
            self.until = Some(now + every);
            true
        }
    }
}

/// Small reads inside one [`BURST`] before the reader starts to batch.
const PROMPT_READS: u32 = 8;
/// A read this large is already a batch; the source is fast, keep going.
const BATCH: usize = 16 * 1024;
/// How long a flood of small reads is left to pile up in the pipe.
const PILE_UP: Duration = Duration::from_millis(2);

/// The reader thread's pace. The console host writes a flood line by line, and
/// a reader that is asleep in `read` has to be woken for every one of them, at
/// the host's expense. One that pauses between reads takes many lines at once.
#[derive(Debug, Default)]
pub struct Reads {
    burst: Option<(Instant, u32)>,
}

impl Reads {
    /// After a read of `bytes`: how long to wait before the next one.
    pub fn pause(&mut self, now: Instant, bytes: usize) -> Option<Duration> {
        if bytes >= BATCH {
            // The source keeps the pipe full. The short rest of a screen that
            // follows is not the start of a flood of lines.
            self.burst = None;
            return None;
        }
        match &mut self.burst {
            Some((since, n)) if now.saturating_duration_since(*since) < BURST => {
                *n += 1;
                if *n <= PROMPT_READS {
                    return None;
                }
                // stay in the flood: the next window starts already counted
                *since = now;
                Some(PILE_UP)
            }
            _ => {
                self.burst = Some((now, 1));
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: Duration = Duration::from_millis(1);
    const NO_WAIT: Duration = Duration::ZERO;

    /// Output every millisecond for a second, each frame costing `cost`.
    /// Returns how many frames were drawn and the time spent drawing.
    fn flood(cost: Duration, waited: Duration) -> (u32, Duration) {
        let t0 = Instant::now();
        let end = t0 + Duration::from_secs(1);
        let long_ago = t0.checked_sub(Duration::from_secs(5)).unwrap();
        let mut pacer = Pacer::default();
        let (mut now, mut frames, mut drawing) = (t0, 0, Duration::ZERO);
        while now < end {
            if pacer.output(now, long_ago) || pacer.due().is_some_and(|at| now >= at) {
                pacer.drew(now, now + cost, waited);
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
        assert_eq!(flood(MS, NO_WAIT).0, 500);
        // a frame that only waited for a 60 Hz display is not a slow one
        assert!(flood(17 * MS, 16 * MS).1 > Duration::from_millis(900));
    }

    #[test]
    fn a_long_wait_for_a_buffer_is_work_the_machine_has_not_finished() {
        let (_, drawing) = flood(140 * MS, 138 * MS);
        assert!(drawing <= Duration::from_millis(640), "{drawing:?}");
    }

    #[test]
    fn a_slow_machine_gives_half_its_time_to_the_output() {
        for cost in [12, 40, 80, 120] {
            let (frames, drawing) = flood(cost * MS, NO_WAIT);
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
        pacer.drew(t0, t0 + 120 * MS, NO_WAIT);
        let now = t0 + 130 * MS;
        assert!(pacer.output(now, t0 + 125 * MS));
        assert_eq!(pacer.due(), None);
    }

    #[test]
    fn the_last_output_of_a_burst_still_gets_its_frame() {
        let t0 = Instant::now();
        let long_ago = t0.checked_sub(Duration::from_secs(5)).unwrap();
        let mut pacer = Pacer::default();
        pacer.drew(t0, t0 + 100 * MS, NO_WAIT);
        assert!(!pacer.output(t0 + 110 * MS, long_ago));
        assert_eq!(pacer.due(), Some(t0 + 200 * MS));
        // later output in the same rest does not push the frame back
        assert!(!pacer.output(t0 + 190 * MS, long_ago));
        assert_eq!(pacer.due(), Some(t0 + 200 * MS));
        // any frame drawn meanwhile (a scroll, a click) already shows it
        pacer.drew(t0 + 191 * MS, t0 + 195 * MS, NO_WAIT);
        assert_eq!(pacer.due(), None);
    }

    #[test]
    fn one_stalled_frame_cannot_freeze_the_output() {
        let t0 = Instant::now();
        let long_ago = t0.checked_sub(Duration::from_secs(5)).unwrap();
        let mut pacer = Pacer::default();
        pacer.drew(t0, t0 + Duration::from_secs(4), NO_WAIT);
        assert!(!pacer.output(t0 + Duration::from_secs(4), long_ago));
        assert_eq!(
            pacer.due(),
            Some(t0 + Duration::from_secs(4) + LONGEST_REST)
        );
    }

    const EVERY: Duration = Duration::from_millis(8);

    #[test]
    fn whole_screens_are_read_without_a_pause() {
        let mut reads = Reads::default();
        let mut now = Instant::now();
        for _ in 0..1000 {
            // a screen of colours: two full reads, then what is left of it
            for bytes in [64 * 1024, 64 * 1024, 9 * 1024] {
                assert_eq!(reads.pause(now, bytes), None);
                now += Duration::from_micros(500);
            }
        }
    }

    #[test]
    fn a_flood_of_lines_is_read_in_batches_and_typing_is_not() {
        let mut reads = Reads::default();
        let mut now = Instant::now();
        // 40 keys a second, three reads each
        for _ in 0..40 {
            for _ in 0..3 {
                assert_eq!(reads.pause(now, 80), None);
            }
            now += 25 * MS;
        }
        let paused = (0..100)
            .filter(|_| {
                now += Duration::from_micros(100);
                reads.pause(now, 80).is_some()
            })
            .count();
        assert_eq!(paused, 100 - PROMPT_READS as usize);
        // batching goes on while the batches keep coming
        assert_eq!(reads.pause(now + 3 * MS, 4000), Some(PILE_UP));
        // a source that fills the buffer is never slowed
        assert_eq!(reads.pause(now + 4 * MS, BATCH), None);
        // and a quiet moment ends it
        assert_eq!(reads.pause(now + 100 * MS, 80), None);
    }

    #[test]
    fn a_keys_echo_wakes_the_window_for_every_read() {
        let (wake, mut gate, now) = (Wake::default(), Gate::default(), Instant::now());
        for read in 0..PROMPT_WAKES {
            assert!(wake.announce(), "read {read}");
            gate.look(&wake, now + read * MS, EVERY);
            assert_eq!(gate.until(), None);
        }
    }

    #[test]
    fn reads_while_an_event_is_queued_post_no_other() {
        let (wake, mut gate) = (Wake::default(), Gate::default());
        assert!(wake.announce());
        assert!(!wake.announce());
        gate.look(&wake, Instant::now(), EVERY);
        assert!(wake.announce(), "output after the look is announced");
    }

    #[test]
    fn a_key_moves_the_next_look_at_a_flood_up() {
        let long_ago = Some(Duration::from_secs(5));
        assert_eq!(look_every(true, long_ago), EVERY);
        assert!(look_every(true, Some(100 * MS)) < EVERY);
        // a pane beside the one typed into has no echo to show
        assert_eq!(look_every(true, None), EVERY);
        // and nobody waits for one on a tab that is not shown
        assert_eq!(look_every(false, Some(MS)), look_every(false, long_ago));

        let (wake, mut gate, now) = (Wake::default(), Gate::default(), Instant::now());
        gate.hurry(now, MS);
        assert_eq!(gate.until(), None, "a quiet pane has no timer");
        for _ in 0..=PROMPT_WAKES {
            wake.announce();
            gate.look(&wake, now, EVERY);
        }
        assert_eq!(gate.until(), Some(now + EVERY));
        gate.hurry(now + 2 * MS, MS);
        assert_eq!(gate.until(), Some(now + 3 * MS));
        // asked again before that, it is not put off
        gate.hurry(now + 2 * MS + MS / 2, MS);
        assert_eq!(gate.until(), Some(now + 3 * MS));
    }

    #[test]
    fn a_flood_wakes_the_window_on_a_timer_and_its_end_is_not_lost() {
        let (wake, mut gate, t0) = (Wake::default(), Gate::default(), Instant::now());
        let (mut now, mut events, mut looks) = (t0, 0, 0);
        // a read every 0.1 ms for a second, the window keeping up with each
        for _ in 0..10_000 {
            now += Duration::from_micros(100);
            if wake.announce() {
                events += 1;
                gate.look(&wake, now, EVERY);
            }
            if gate.until().is_some_and(|at| now >= at) && gate.reopen(&wake, now, EVERY) {
                looks += 1;
            }
        }
        assert_eq!(events, PROMPT_WAKES + 1, "then the reader is quiet");
        assert!((120..=125).contains(&looks), "{looks}");
        // the last read came after the last look
        assert!(!wake.announce());
        assert!(gate.reopen(&wake, now + EVERY, EVERY));
        // and once nothing is left, the next read is an event again
        assert!(!gate.reopen(&wake, now + 2 * EVERY, EVERY));
        assert_eq!(gate.until(), None);
        assert!(wake.announce());
    }
}
