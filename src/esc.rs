//! The byte search every scanner in front of the VT parser starts from.
//!
//! Each pass over a PTY read looks for a few escape sequences, and nearly
//! every ESC in real output is something else: a colour change, a cursor
//! move. [`next_live`] steps over text and those sequences together, so a
//! scanner only stops where it may have something to do.

/// Position of the first ESC at or after `from`.
pub fn find_esc(data: &[u8], from: usize) -> Option<usize> {
    memchr::memchr(0x1b, data.get(from..)?).map(|p| from + p)
}

/// Longest parameter run treated as inert. Well under `bidi_ctl::CSI_CAP`,
/// so the stream filter would never have cut one of these in two.
const MAX_PARAMS: usize = 48;

/// Position of the first ESC at or after `from` that some scanner could care
/// about, or `data.len()`.
///
/// What is skipped is a complete `CSI <params> <final>` with no
/// intermediates, no C0 and no high bytes inside, whose final byte no
/// scanner acts on: not `h`/`l` (alt screen, BDSM, synchronized updates),
/// `J`/`K` (erase, which clears images), `k` (SCP), or `u` (kitty keyboard).
/// Anything else stops here, including a sequence cut by the end of the
/// read. A new scanner for another final byte must add it to
/// [`is_inert_final`].
pub fn next_live(data: &[u8], from: usize) -> usize {
    let mut i = from;
    while let Some(at) = find_esc(data, i) {
        match inert_csi_end(data, at) {
            Some(end) => i = end,
            None => return at,
        }
    }
    data.len()
}

/// End of the inert CSI that starts at `at`, or `None` when the bytes there
/// are anything else.
fn inert_csi_end(data: &[u8], at: usize) -> Option<usize> {
    let body = data.get(at..)?.strip_prefix(b"\x1b[")?;
    let params = body
        .iter()
        .take(MAX_PARAMS + 1)
        .position(|b| !(0x30..=0x3f).contains(b))?;
    // XTVERSION, `CSI > q`; without the `>` it is a cursor shape
    let version = body[params] == b'q' && body[0] == b'>';
    (is_inert_final(body[params]) && !version).then_some(at + 2 + params + 1)
}

fn is_inert_final(b: u8) -> bool {
    matches!(b, 0x40..=0x7e) && !matches!(b, b'h' | b'l' | b'J' | b'K' | b'k' | b'u')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inert_sequences_are_stepped_over() {
        for s in [
            &b"plain"[..],
            "مرحبا".as_bytes(),
            b"\x1b[31mred\x1b[0m",
            b"\x1b[38;2;1;2;3m\x1b[4:3m",
            b"\x1b[H\x1b[10;20Hx\x1b[2A",
            b"\x1b[>4;1m",
        ] {
            assert_eq!(next_live(s, 0), s.len(), "{s:?}");
        }
    }

    #[test]
    fn live_and_unfinished_sequences_stop_the_scan() {
        let long = [b"\x1b[".as_slice(), &[b'1'; 80], b"m"].concat();
        for s in [
            &b"\x1b[?1049h"[..],
            b"\x1b[8l",
            b"\x1b[2J",
            b"\x1b[K",
            b"\x1b[2 k",
            b"\x1b[1k",
            b"\x1b[?u",
            b"\x1bc",
            b"\x1b]0;t\x07",
            b"\x1b\x1b[31m",
            b"\x1b[3\x001m",
            b"\x1b[3\x1b[31m",
            b"\x1b[31",
            b"\x1b[",
            b"\x1b",
            &long,
        ] {
            let mut data = b"ab\x1b[1m".to_vec();
            let at = data.len();
            data.extend_from_slice(s);
            assert_eq!(next_live(&data, 0), at, "{s:?}");
        }
    }

    #[test]
    fn a_start_past_the_end_finds_nothing() {
        assert_eq!(find_esc(b"\x1b", 5), None);
        assert_eq!(next_live(b"\x1b[m", 3), 3);
    }
}
