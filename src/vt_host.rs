//! Runs a real program on a pty against Bayan's reader path, with no window:
//! the bytes go through [`super::process_chunk`] and the replies go back, so
//! the public conformance suites can be run (see `docs/CONFORMANCE.md`).
//! Unix only, because the suites are. Two requests that Bayan refuses in the
//! product are answered here, for the suite alone: `DECRQCRA`, which reads
//! the screen, and nothing else.

use super::*;
use alacritty_terminal::index::Line;
use alacritty_terminal::term::cell::Flags;
use std::io::{BufRead, Read, Write};

const PANE: u64 = u64::MAX;

#[derive(Clone, Default)]
struct Replies(Arc<Mutex<String>>);

impl EventListener for Replies {
    fn send_event(&self, event: Event) {
        if let Some(Event::PtyWrite(text)) = prepare_event(PANE, event) {
            let text = map_pty_reply(text, true);
            self.0.lock_or_recover().push_str(&text);
        }
    }

    fn reply(&self, text: String) -> Option<String> {
        self.0.lock_or_recover().push_str(&text);
        None
    }
}

/// `CSI Pid ; Pp ; top ; left ; bottom ; right * y`: its parameters and end.
fn checksum_request(bytes: &[u8]) -> Option<(usize, usize, Vec<usize>)> {
    let mut from = 0;
    while let Some(at) = bytes[from..].windows(2).position(|w| w == b"\x1b[") {
        let start = from + at;
        let body = &bytes[start + 2..];
        let len = body
            .iter()
            .take_while(|b| b.is_ascii_digit() || **b == b';')
            .count();
        if body[len..].starts_with(b"*y") {
            let params = std::str::from_utf8(&body[..len]).unwrap_or("");
            let params = params.split(';').map(|n| n.parse().unwrap_or(0)).collect();
            return Some((start, start + 2 + len + 2, params));
        }
        from = start + 2;
    }
    None
}

fn checksum<T: EventListener>(t: &Term<T>, params: &[usize]) -> String {
    let get = |i: usize, default: usize| match params.get(i) {
        Some(&n) if n > 0 => n,
        _ => default,
    };
    let (rows, cols) = (t.screen_lines(), t.columns());
    let (top, left) = (get(2, 1), get(3, 1));
    let (bottom, right) = (get(4, rows).min(rows), get(5, cols).min(cols));
    let mut sum = 0u32;
    for row in top..=bottom {
        for col in left..=right {
            let cell = &t.grid()[Line(row as i32 - 1)][Column(col - 1)];
            sum = sum.wrapping_add(cell.c as u32);
        }
    }
    format!("\x1bP{}!~{:04X}\x1b\\", get(0, 0), sum & 0xffff)
}

fn dump<T: EventListener>(t: &Term<T>) -> String {
    let mut rows = Vec::new();
    for row in 0..t.screen_lines() {
        let line = &t.grid()[Line(row as i32)];
        let (mut text, mut styles) = (String::new(), Vec::new());
        let mut last = String::new();
        for col in 0..t.columns() {
            let cell = &line[Column(col)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            text.push(cell.c);
            text.extend(cell.zerowidth().into_iter().flatten());
            let style = format!("{:?}/{:?}/{:?}", cell.fg, cell.bg, cell.flags);
            if style != last {
                styles.push(serde_json::json!([col, style]));
                last = style;
            }
        }
        rows.push(serde_json::json!([text, styles]));
    }
    let at = t.grid().cursor.point;
    serde_json::json!({
        "cursor": [at.line.0, at.column.0],
        "mode": format!("{:?}", t.mode()),
        "history": t.grid().history_size(),
        "rows": rows,
    })
    .to_string()
}

/// `BAYAN_VT_HOST` names the program, for `sh -c`. Lines on stdin drive it:
/// `k <hex>` presses keys, `r <cols> <rows>` resizes, `d` prints the screen.
#[test]
#[ignore = "a host for the conformance suites, see docs/CONFORMANCE.md"]
fn host_a_program() {
    let Ok(program) = std::env::var("BAYAN_VT_HOST") else {
        return;
    };
    let num = |name: &str, default: u16| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let (cols, rows) = (num("BAYAN_VT_COLS", 80), num("BAYAN_VT_ROWS", 25));
    set_text_area_cell(10.0, 20.0);
    set_text_area_grid(PANE, cols.into(), rows.into());

    let size = portable_pty::PtySize {
        rows,
        cols,
        pixel_width: cols * 10,
        pixel_height: rows * 20,
    };
    let pair = portable_pty::native_pty_system().openpty(size).unwrap();
    let mut cmd = portable_pty::CommandBuilder::new("sh");
    cmd.args(["-c", &program]);
    cmd.env("TERM", "xterm-256color");
    let mut child = pair.slave.spawn_command(cmd).unwrap();
    drop(pair.slave);
    let mut reader = pair.master.try_clone_reader().unwrap();
    let mut writer = pair.master.take_writer().unwrap();
    let master = pair.master;

    enum Input {
        Output(Vec<u8>),
        Ended,
        Command(String),
    }
    let (tx, rx) = std::sync::mpsc::channel();
    let from_pty = tx.clone();
    std::thread::spawn(move || {
        let mut buf = vec![0; PTY_READ];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || from_pty.send(Input::Output(buf[..n].to_vec())).is_err() {
                break;
            }
        }
        let _ = from_pty.send(Input::Ended);
    });
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if tx.send(Input::Command(line)).is_err() {
                break;
            }
        }
    });

    let replies = Replies::default();
    let config = Config {
        scrolling_history: 1000,
        kitty_keyboard: true,
        osc52: Osc52::OnlyPaste,
        ..Config::default()
    };
    let term_size = TermSize {
        cols: cols.into(),
        rows: rows.into(),
    };
    let mut t = Term::new(config, &term_size, replies.clone());
    let mut parser = Processor::new();
    let mut meta = SessionMeta {
        kitty_protocol: true,
        ..SessionMeta::default()
    };
    let mut carry = Vec::new();
    for input in rx {
        match input {
            Input::Output(mut bytes) => {
                while !bytes.is_empty() {
                    let request = checksum_request(&bytes);
                    let (end, next) = request
                        .as_ref()
                        .map_or((bytes.len(), bytes.len()), |r| (r.0, r.1));
                    let ev =
                        process_chunk(&mut parser, &mut t, &mut meta, &mut carry, &bytes[..end]);
                    let mut out = std::mem::take(&mut *replies.0.lock_or_recover());
                    out.extend(ev.pty_replies);
                    if let Some((_, _, params)) = request {
                        out.push_str(&checksum(&t, &params));
                    }
                    let _ = writer.write_all(out.as_bytes());
                    bytes.drain(..next);
                }
            }
            Input::Command(line) => {
                let mut words = line.split_whitespace();
                match words.next() {
                    Some("k") => {
                        let hex = words.next().unwrap_or("");
                        let keys: Vec<u8> = (0..hex.len() / 2)
                            .filter_map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok())
                            .collect();
                        let _ = writer.write_all(&keys);
                    }
                    Some("r") => {
                        let mut n = || words.next().and_then(|w| w.parse().ok()).unwrap_or(80u16);
                        let (cols, rows) = (n(), n());
                        t.resize(TermSize {
                            cols: cols.into(),
                            rows: rows.into(),
                        });
                        set_text_area_grid(PANE, cols.into(), rows.into());
                        let _ = master.resize(portable_pty::PtySize {
                            rows,
                            cols,
                            pixel_width: cols * 10,
                            pixel_height: rows * 20,
                        });
                    }
                    _ => println!("\nSCREEN {}", dump(&t)),
                }
            }
            Input::Ended => break,
        }
    }
    println!("\nSCREEN {}", dump(&t));
    let _ = child.wait();
}
