//! Packs the scrollback of quiet panes.
//!
//! The grid stores a cell of 24 bytes for every column of every line, so a
//! ten-letter line in a 200-column window costs as much as a full one: 100,000
//! lines are 464 MB. `Grid::pack_history` (vendored alacritty_terminal) keeps
//! one cell for the blank rest of a line, and then writes the line as text with a
//! style per run of cells, about a byte a letter. A line that is read again
//! (scrolling, search, copying) is decoded and remembered; the caller reports it
//! through `history_was_read` and the next pass here drops the copy. Packing
//! takes time, so it is not done while output arrives. One thread serves every pane, waits until a pane has
//! been [`quiet`] for a [`TICK`], and packs [`STEP`] lines at a time so the
//! terminal lock is never held for longer than a frame can spare. With nothing
//! to pack the thread sleeps with no timer.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::Term;

/// How long a pane's output is watched before its history is packed.
const TICK: Duration = Duration::from_secs(1);
/// Output in one tick that still counts as quiet: a log that prints a few
/// lines a second never stops, and its history has to be packed too.
const QUIET_BYTES: u64 = 64 * 1024;
/// Lines packed under one lock. 256 lines of 200 columns took 0.45 ms.
const STEP: usize = 256;

fn quiet(bytes_in_a_tick: u64) -> bool {
    bytes_in_a_tick <= QUIET_BYTES
}

/// A pane's side of the packer: what its reader thread reports to.
pub struct Backlog {
    /// Output since the packer last looked.
    bytes: AtomicU64,
    /// The packer has this pane on its list.
    listed: AtomicBool,
    pack: Box<dyn Fn() -> bool + Send + Sync>,
}

impl Backlog {
    /// For the grid behind `term`. The pane owns the result; the packer drops
    /// a pane whose `Backlog` is gone.
    pub fn new<T: Send + 'static>(term: &Arc<FairMutex<Term<T>>>) -> Arc<Self> {
        let term = Arc::downgrade(term);
        Self::with(move || {
            let Some(term) = term.upgrade() else {
                return false;
            };
            let mut t = term.lock();
            // a full-screen program has the other grid up, without a history
            let grid = t.primary_grid_mut();
            grid.pack_history(STEP);
            grid.unpacked_history() > 0
        })
    }

    /// `pack` does one step and says whether another is needed.
    fn with(pack: impl Fn() -> bool + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self {
            bytes: AtomicU64::new(0),
            listed: AtomicBool::new(false),
            pack: Box::new(pack),
        })
    }

    /// `bytes` of output reached the grid.
    pub fn output(self: &Arc<Self>, bytes: usize) {
        self.bytes.fetch_add(bytes as u64, SeqCst);
        if !self.listed.swap(true, SeqCst) {
            static PACKER: OnceLock<Option<Sender<Weak<Backlog>>>> = OnceLock::new();
            let packer = PACKER.get_or_init(|| {
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::Builder::new()
                    .name("bayan-pack".into())
                    .spawn(move || run(&rx, TICK))
                    .ok()
                    .map(|_| tx)
            });
            if let Some(tx) = packer {
                let _ = tx.send(Arc::downgrade(self));
            }
        }
    }

    /// The grid was resized, which gives every line its cells back. While an
    /// edge is dragged that happens again and again, so it counts as a flood.
    pub fn resized(self: &Arc<Self>) {
        self.output(QUIET_BYTES as usize + 1);
    }

    /// One look at the pane. `true`: look again after the next tick.
    fn tick(&self) -> bool {
        if !quiet(self.bytes.swap(0, SeqCst)) {
            return true;
        }
        while (self.pack)() {
            // The reader and the window take the lock between two steps.
            std::thread::yield_now();
            if !quiet(self.bytes.load(SeqCst)) {
                return true;
            }
        }
        // Output that arrived after the last step finds `listed` either still
        // set, and is seen here, or clear, and lists the pane itself.
        self.listed.store(false, SeqCst);
        self.bytes.load(SeqCst) != 0 && !self.listed.swap(true, SeqCst)
    }
}

fn run(rx: &Receiver<Weak<Backlog>>, tick: Duration) {
    let mut panes: Vec<Weak<Backlog>> = Vec::new();
    loop {
        if panes.is_empty() {
            match rx.recv() {
                Ok(pane) => panes.push(pane),
                Err(_) => return,
            }
        }
        // The tick is a full one also for a pane that is listed during it: it
        // is looked at early once, which costs one look.
        std::thread::sleep(tick);
        panes.extend(rx.try_iter());
        panes.retain(|pane| pane.upgrade().is_some_and(|pane| pane.tick()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn counting(steps: usize) -> (Arc<Backlog>, Arc<AtomicUsize>) {
        let left = Arc::new(AtomicUsize::new(steps));
        let shared = Arc::clone(&left);
        let backlog = Backlog::with(move || shared.fetch_sub(1, SeqCst) > 1);
        (backlog, left)
    }

    #[test]
    fn a_flood_is_left_alone_and_a_trickle_is_packed() {
        let (pane, left) = counting(3);
        pane.listed.store(true, SeqCst);
        pane.bytes.store(QUIET_BYTES + 1, SeqCst);
        assert!(pane.tick(), "looked at again");
        assert_eq!(left.load(SeqCst), 3, "nothing packed during a flood");

        pane.bytes.store(QUIET_BYTES, SeqCst);
        assert!(!pane.tick(), "finished");
        assert_eq!(left.load(SeqCst), 0);
        assert!(!pane.listed.load(SeqCst), "the next output lists it again");
    }

    #[test]
    fn a_flood_that_starts_meanwhile_stops_the_packing() {
        let slot: Arc<OnceLock<Weak<Backlog>>> = Arc::default();
        let inner = Arc::clone(&slot);
        let steps = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&steps);
        let pane = Backlog::with(move || {
            counted.fetch_add(1, SeqCst);
            let pane = inner.get().and_then(Weak::upgrade).unwrap();
            pane.bytes.store(QUIET_BYTES + 1, SeqCst);
            true
        });
        slot.set(Arc::downgrade(&pane)).ok().unwrap();
        assert!(pane.tick());
        assert_eq!(steps.load(SeqCst), 1);
    }

    /// Output between the last step and the check must not be forgotten.
    #[test]
    fn output_during_the_last_step_is_looked_at_again() {
        let slot: Arc<OnceLock<Weak<Backlog>>> = Arc::default();
        let inner = Arc::clone(&slot);
        let pane = Backlog::with(move || {
            let pane = inner.get().and_then(Weak::upgrade).unwrap();
            pane.bytes.store(10, SeqCst);
            false
        });
        slot.set(Arc::downgrade(&pane)).ok().unwrap();
        pane.listed.store(true, SeqCst);
        assert!(pane.tick());
        assert!(pane.listed.load(SeqCst));
    }

    #[test]
    fn a_real_grid_is_packed_and_a_closed_pane_is_dropped() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::grid::Dimensions;
        use alacritty_terminal::term::{test::TermSize, Config};
        use alacritty_terminal::vte::ansi::Processor;
        let mut t = Term::new(Config::default(), &TermSize::new(80, 5), VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut t, "line\r\n".repeat(2000).as_bytes());
        let term = Arc::new(FairMutex::new(t));
        let pane = Backlog::new(&term);

        let (tx, rx) = std::sync::mpsc::channel();
        tx.send(Arc::downgrade(&pane)).unwrap();
        let packer = std::thread::spawn(move || run(&rx, Duration::from_millis(1)));
        let start = std::time::Instant::now();
        while term.lock().grid().unpacked_history() > 0 {
            assert!(start.elapsed() < Duration::from_secs(20), "never packed");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(term.lock().grid().history_size() > STEP);

        drop(pane);
        drop(tx);
        packer.join().unwrap();
    }
}
