use super::*;
use alacritty_terminal::event::VoidListener;
use alacritty_terminal::term::Config;

fn corpus(kind: &str, bytes: usize) -> Vec<u8> {
    let line: String = match kind {
        "ascii" => format!("{}\r\n", "build: compiling crate v0.1.0 ".repeat(4)),
        "sgr" => (0..12)
            .map(|i| format!("\x1b[38;5;{}m word{i} \x1b[0m", 16 + i * 17))
            .chain(std::iter::once("\r\n".to_string()))
            .collect(),
        "arabic" => format!("{}\r\n", "مرحبا بالعالم هذا سطر عربي ".repeat(4)),
        // Source code: lines of very different lengths, most of them short.
        "code" => include_str!("../esc.rs").replace('\n', "\r\n"),
        // A screen repainted with two colours of its own in every cell.
        "cells" => (0..40)
            .flat_map(|y| {
                let cell = move |x: i32| {
                    let v = (x * 7 + y * 13) % 256;
                    let (a, b, c, d) = (255 - v, v * 3 % 256, v * 5 % 200, v / 2);
                    let letter = (33 + (x + y) % 90) as u8 as char;
                    format!("\x1b[38;2;{v};{a};{b}m\x1b[48;2;{c};{d};90m{letter}")
                };
                std::iter::once(format!("\x1b[{};1H", y + 1)).chain((0..120).map(cell))
            })
            .collect(),
        _ => unreachable!(),
    };
    line.as_bytes()
        .iter()
        .copied()
        .cycle()
        .take(bytes)
        .collect()
}

/// Memory held where there are no private bytes to ask for: what is resident.
#[cfg(not(windows))]
pub(crate) fn private_mb() -> f64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let line = status.lines().find_map(|l| l.strip_prefix("RssAnon:"));
    let kb = line.and_then(|l| l.trim().trim_end_matches(" kB").parse::<f64>().ok());
    kb.unwrap_or(0.0) / 1024.0
}

#[cfg(windows)]
pub(crate) fn private_mb() -> f64 {
    use windows_sys::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: a plain C struct of integers; all zeroes is a valid value.
    let mut c: PROCESS_MEMORY_COUNTERS_EX = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is a live, writable PROCESS_MEMORY_COUNTERS_EX whose
    // size is passed, and the pseudo-handle of this process needs no close.
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut c as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        )
    };
    assert_ne!(ok, 0, "GetProcessMemoryInfo failed");
    c.PrivateUsage as f64 / (1024.0 * 1024.0)
}

fn term(scrollback: usize) -> Term<VoidListener> {
    let config = Config {
        scrolling_history: scrollback,
        ..Config::default()
    };
    Term::new(
        config,
        &TermSize {
            cols: 120,
            rows: 40,
        },
        VoidListener,
    )
}

/// MB/s through `process_chunk` (Bayan's whole per-read path) and through
/// the bare vte parser, in PTY_READ-sized reads.
#[test]
#[ignore]
fn measure_reader_throughput() {
    const BYTES: usize = 64 * 1024 * 1024;
    for kind in ["ascii", "sgr", "arabic"] {
        let data = corpus(kind, BYTES);
        let mb = data.len() as f64 / (1024.0 * 1024.0);

        let mut t = term(10_000);
        let mut p: Processor = Processor::new();
        let started = Instant::now();
        for chunk in data.chunks(PTY_READ) {
            p.advance(&mut t, chunk);
        }
        let raw = mb / started.elapsed().as_secs_f64();

        let mut t = term(10_000);
        let (mut p, mut meta, mut carry) = (Processor::new(), SessionMeta::default(), Vec::new());
        let started = Instant::now();
        for chunk in data.chunks(PTY_READ) {
            let _ = process_chunk(&mut p, &mut t, &mut meta, &mut carry, chunk);
        }
        let full = mb / started.elapsed().as_secs_f64();
        eprintln!(
            "PROBE throughput {kind:6} {mb:.0} MB: process_chunk {full:7.1} MB/s, vte alone {raw:7.1} MB/s ({:.0}% of vte)",
            100.0 * full / raw
        );
        assert_eq!(t.grid().history_size(), 10_000, "{kind}: scrollback filled");
    }
}

/// Time of each pass `process_chunk` makes over a read, alone, so a slow
/// one shows up by name. Same corpora and read size as the throughput probe.
#[test]
#[ignore]
fn measure_reader_stages() {
    const BYTES: usize = 64 * 1024 * 1024;
    fn kitty_scan(bytes: &[u8]) -> usize {
        let (mut i, mut segments) = (0, 0);
        while i < bytes.len() {
            if let Some(seq) = kitty_seq_at(bytes, i) {
                i = seq.end;
                continue;
            }
            segments += 1;
            i = next_kitty_seq(bytes, i + 1);
        }
        segments
    }
    for kind in ["ascii", "sgr", "arabic", "cells"] {
        let data = corpus(kind, BYTES);
        let mb = data.len() as f64 / (1024.0 * 1024.0);
        let time = |name: &str, f: &mut dyn FnMut(&[u8])| {
            let started = Instant::now();
            for chunk in data.chunks(PTY_READ) {
                f(chunk);
            }
            let secs = started.elapsed().as_secs_f64();
            eprintln!(
                "PROBE stage {kind:6} {name:22} {:8.1} ms ({:7.0} MB/s)",
                secs * 1000.0,
                mb / secs
            );
        };
        let mut images = crate::images::ImageFilter::default();
        time("image filter", &mut |c| {
            std::hint::black_box(images.pull(c));
        });
        time("next_grid_op", &mut |c| {
            let mut pos = 0;
            while let Some((_, end, _)) = next_grid_op(&c[pos..]) {
                pos += end;
            }
        });
        let mut filter = SessionMeta::default().esc_filter;
        time("bidi_ctl filter", &mut |c| {
            std::hint::black_box(filter.pull(c));
        });
        time("incomplete_tail_start", &mut |c| {
            std::hint::black_box(incomplete_tail_start(c));
        });
        time("contains_ris", &mut |c| {
            std::hint::black_box(contains_ris(c));
        });
        time("scan_osc52", &mut |c| {
            std::hint::black_box(scan_osc52(c));
        });
        time("trusted_cwd", &mut |c| {
            std::hint::black_box(trusted_cwd(c, false, false, "n0nce"));
        });
        time("scan_notify", &mut |c| {
            std::hint::black_box(scan_notify(c));
        });
        time("scan_progress", &mut |c| {
            std::hint::black_box(scan_progress(c));
        });
        time("find_osc133", &mut |c| {
            std::hint::black_box(find_osc133(c, "n0nce"));
        });
        time("contains_alt_screen_csi", &mut |c| {
            std::hint::black_box(contains_alt_screen_csi(c));
        });
        time("kitty scan", &mut |c| {
            std::hint::black_box(kitty_scan(c));
        });
        let mut t = term(10_000);
        let mut p: Processor = Processor::new();
        time("vte advance", &mut |c| p.advance(&mut t, c));
        let mut t = term(10_000);
        let (mut p, mut meta) = (Processor::new(), SessionMeta::default());
        let mut replies = Vec::new();
        time("feed_counted", &mut |c| {
            feed_counted(&mut p, &mut t, &mut meta, c, &mut replies);
        });
    }
}

/// Private bytes after filling the scrollback, and again after the same
/// amount once more: a bounded grid stops growing once it is full.
#[cfg(windows)]
#[test]
#[ignore]
fn measure_scrollback_memory() {
    let data = corpus("ascii", 32 * 1024 * 1024); // ~260k lines of 122 bytes
    for scrollback in [10_000, 100_000] {
        let before = private_mb();
        let mut t = term(scrollback);
        let (mut p, mut meta, mut carry) = (Processor::new(), SessionMeta::default(), Vec::new());
        let mut feed = |t: &mut Term<VoidListener>| {
            for chunk in data.chunks(PTY_READ) {
                let _ = process_chunk(&mut p, t, &mut meta, &mut carry, chunk);
            }
        };
        feed(&mut t);
        let full = private_mb() - before;
        feed(&mut t);
        let again = private_mb() - before;
        eprintln!(
            "PROBE scrollback {scrollback:6} lines x 120 cols: +{full:6.1} MB once full, +{again:6.1} MB after as much again (history {})",
            t.grid().history_size()
        );
        assert_eq!(t.grid().history_size(), scrollback);
        assert!(
            again < full * 1.1 + 8.0,
            "{scrollback}: memory kept growing after the scrollback was full ({full:.1} -> {again:.1} MB)"
        );
    }
    // What a quiet pane keeps once `pack.rs` has been over its history.
    // Source code is the common case; `sgr` changes colour every few letters.
    for (kind, mb, scrollback, most) in [
        ("code", 8, 10_000, 0.3),
        ("code", 8, 100_000, 0.3),
        ("arabic", 32, 100_000, 0.65),
        ("sgr", 64, 100_000, 0.65),
    ] {
        let data = corpus(kind, mb * 1024 * 1024);
        let before = private_mb();
        let mut t = term(scrollback);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, &data);
        let full = private_mb() - before;
        let start = std::time::Instant::now();
        t.grid_mut().pack_history(usize::MAX);
        let took = start.elapsed();
        let packed = private_mb() - before;
        eprintln!(
            "PROBE packed {scrollback:6} lines x 120 cols of {kind}: +{full:6.1} MB once full, +{packed:6.1} MB packed in {took:.1?}"
        );
        assert_eq!(t.grid().history_size(), scrollback);
        assert!(
            packed < full * most,
            "{kind} {scrollback}: packing gave too little back ({full:.1} -> {packed:.1} MB)"
        );
    }
}
