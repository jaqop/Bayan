//! Phase 3: one hover-tooltip system for the whole chrome.
//!
//! The pure parts live here so the delay/visibility decision and the
//! placement are unit-testable without a window: a hover retargets the
//! tip (same anchor+text keeps the clock, anything else restarts it),
//! the tip shows after [`DELAY`], and the card places below its anchor
//! (above when there is no room), clamped to the frame, aligned to the
//! reading direction. The renderer draws it on an opaque surface.

use std::time::{Duration, Instant};

/// Pixel rect: x, y, width, height — the renderer's tuple.
pub type Rect = (i32, i32, i32, i32);

/// How long the pointer must rest before the tip shows.
pub const DELAY: Duration = Duration::from_millis(500);

/// A pending or showing tooltip: what it points at, what it says, and
/// when the hover started.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tip {
    pub anchor: Rect,
    pub text: String,
    pub since: Instant,
}

/// Retarget the hover. The same anchor and text keep the running clock
/// (the pointer may jitter inside one button); anything else restarts it.
pub fn retarget(current: Option<Tip>, anchor: Rect, text: &str, now: Instant) -> Option<Tip> {
    match current {
        Some(t) if t.anchor == anchor && t.text == text => Some(t),
        _ => Some(Tip {
            anchor,
            text: text.to_string(),
            since: now,
        }),
    }
}

/// The delay has elapsed: the tip may draw.
pub fn visible(tip: &Tip, now: Instant) -> bool {
    now.duration_since(tip.since) >= DELAY
}

/// The tip came due and no frame was asked for it yet. `asked` is the `since`
/// of the last tip a frame was asked for. Once per tip: asking on every turn of
/// the loop makes each frame ask for the next, for as long as the tip shows.
pub fn wants_frame(tip: &Tip, asked: Option<Instant>, now: Instant) -> bool {
    visible(tip, now) && asked != Some(tip.since)
}

/// Something is drawn over what the tip points at, so it must not show. The
/// tip paints last: left alone, the shell menu's own button named itself on
/// top of the menu's first rows. The settings panel has tips of its own,
/// until one of its dropdowns opens over it.
pub fn covered(overlay: bool, settings: bool, dropdown: bool) -> bool {
    dropdown || (overlay && !settings)
}

/// Place the tip card below its anchor, flipped above when there is no
/// room, clamped inside the frame. The reading edge aligns: left in LTR,
/// right in RTL. A frame smaller than the card still yields an on-screen
/// origin (the draw truncates the text to the frame).
pub fn place(anchor: Rect, size: (i32, i32), frame: (i32, i32), rtl: bool) -> (i32, i32) {
    let (tw, th) = size;
    let (fw, fh) = frame;
    let mut y = anchor.1 + anchor.3 + 4;
    if y + th > fh - 4 {
        y = (anchor.1 - th - 4).max(4);
    }
    let x = if rtl {
        anchor.0 + anchor.2 - tw
    } else {
        anchor.0
    };
    (
        x.clamp(4, (fw - tw - 4).max(4)),
        y.clamp(4, (fh - th - 4).max(4)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_covers_the_tip_of_the_button_that_opened_it() {
        assert!(!covered(false, false, false), "a bare tab bar");
        assert!(covered(true, false, false), "a menu or a palette");
        assert!(!covered(true, true, false), "tips inside the settings");
        assert!(covered(true, true, true), "a dropdown over the settings");
    }

    #[test]
    fn a_retarget_keeps_the_clock_only_for_the_same_target() {
        let t0 = Instant::now();
        let a = (10, 10, 40, 20);
        let first = retarget(None, a, "Settings", t0);
        let kept = retarget(
            first.clone(),
            a,
            "Settings",
            t0 + Duration::from_millis(300),
        );
        assert_eq!(
            kept.as_ref().unwrap().since,
            t0,
            "same target keeps the clock"
        );
        let moved = retarget(
            first.clone(),
            (60, 10, 40, 20),
            "Settings",
            t0 + Duration::from_millis(300),
        );
        assert_eq!(
            moved.as_ref().unwrap().since,
            t0 + Duration::from_millis(300)
        );
        let renamed = retarget(first, a, "Tab list", t0 + Duration::from_millis(300));
        assert_eq!(
            renamed.as_ref().unwrap().since,
            t0 + Duration::from_millis(300)
        );
    }

    #[test]
    fn the_tip_shows_only_after_the_delay() {
        let t0 = Instant::now();
        let tip = Tip {
            anchor: (0, 0, 10, 10),
            text: "x".into(),
            since: t0,
        };
        assert!(!visible(&tip, t0 + Duration::from_millis(499)));
        assert!(visible(&tip, t0 + DELAY));
        assert!(visible(&tip, t0 + Duration::from_secs(2)));
    }

    #[test]
    fn a_showing_tip_asks_for_one_frame() {
        let t0 = Instant::now();
        let tip = retarget(None, (0, 0, 10, 10), "x", t0).unwrap();
        assert!(!wants_frame(&tip, None, t0), "still resting");
        assert!(wants_frame(&tip, None, t0 + DELAY));
        assert!(!wants_frame(&tip, Some(t0), t0 + DELAY * 4));
        let t1 = t0 + DELAY * 4;
        let next = retarget(Some(tip), (20, 0, 10, 10), "y", t1).unwrap();
        assert!(wants_frame(&next, Some(t0), t1 + DELAY), "the next tip");
    }

    #[test]
    fn placement_sits_below_the_anchor_and_clamps_to_the_frame() {
        // room below: just under the anchor, reading-edge aligned
        assert_eq!(
            place((100, 50, 40, 20), (80, 24), (1000, 800), false),
            (100, 74)
        );
        // RTL: the tip's right edge meets the anchor's right edge
        assert_eq!(
            place((100, 50, 40, 20), (80, 24), (1000, 800), true),
            (60, 74)
        );
        // no room below: flip above the anchor
        assert_eq!(
            place((100, 770, 40, 20), (80, 24), (1000, 800), false),
            (100, 742)
        );
        // clamped at the right edge (LTR) and the left edge (RTL)
        assert_eq!(
            place((960, 50, 40, 20), (80, 24), (1000, 800), false).0,
            916
        );
        assert_eq!(place((0, 50, 40, 20), (80, 24), (1000, 800), true).0, 4);
        // a frame smaller than the tip still yields an on-screen origin
        let (x, y) = place((0, 0, 10, 10), (80, 24), (60, 20), false);
        assert!(x >= 4 && y >= 4);
    }
}
