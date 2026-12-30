//! Telnet as a tab, inside this process: a socket feeds the pane where a
//! console would. No external telnet client (Windows' is an optional
//! feature), no new dependency, just `std::net` and a small option
//! negotiator.
//!
//! The server may echo (ECHO, SGA): then every key goes to it raw and
//! nothing is printed here, which is what hides a password and lets
//! full-screen programs work. Until a server asks for that, whole lines are
//! edited and echoed here, as a plain NVT wants. The window size (NAWS) and
//! the terminal type (TTYPE) are offered when asked for; every other option
//! is refused.

use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, Sender, SyncSender};
use std::sync::{Arc, Mutex};

use crate::term::LockExt;

/// The IAC byte and the option verbs the filter answers.
const IAC: u8 = 255;
const SE: u8 = 240;
const SB: u8 = 250;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const DONT: u8 = 254;

/// The options spoken. Everything else is refused.
const ECHO: u8 = 1;
const SGA: u8 = 3;
const TTYPE: u8 = 24;
const NAWS: u8 = 31;

/// TTYPE's subnegotiation verbs.
const TTYPE_IS: u8 = 0;
const TTYPE_SEND: u8 = 1;
const TERMINAL: &[u8] = b"XTERM-256COLOR";

/// Longest subnegotiation kept. The one we read is two bytes.
const MAX_SUB: usize = 64;

#[derive(Clone, Copy, Default, PartialEq)]
enum State {
    #[default]
    Data,
    /// The byte after a CR: a NUL there is padding, not text.
    Cr,
    Iac,
    Verb(u8),
    Sub,
    SubIac,
}

/// Server-stream filter: clean data out, answers back. Chunk boundaries
/// carry the state, so a negotiation split across reads still answers once.
/// An option already in the state asked for gets no answer, which is what
/// keeps two ends from acknowledging each other for ever (RFC 854).
#[derive(Default)]
pub struct Negotiator {
    state: State,
    sub: Vec<u8>,
    /// The server echoes what is typed.
    pub server_echo: bool,
    server_sga: bool,
    our_sga: bool,
    our_ttype: bool,
    /// The server wants to hear about window sizes.
    pub our_naws: bool,
}

impl Negotiator {
    pub fn push(&mut self, bytes: &[u8], size: (u16, u16), out: &mut Vec<u8>, reply: &mut Vec<u8>) {
        for &b in bytes {
            self.state = match self.state {
                State::Cr if b == 0 => State::Data,
                State::Data | State::Cr if b == IAC => State::Iac,
                State::Data | State::Cr => {
                    out.push(b);
                    if b == b'\r' {
                        State::Cr
                    } else {
                        State::Data
                    }
                }
                State::Iac => match b {
                    IAC => {
                        out.push(IAC);
                        State::Data
                    }
                    WILL | WONT | DO | DONT => State::Verb(b),
                    SB => {
                        self.sub.clear();
                        State::Sub
                    }
                    // a bare command (NOP, ARE YOU THERE, …): no payload
                    _ => State::Data,
                },
                State::Verb(verb) => {
                    self.negotiate(verb, b, size, reply);
                    State::Data
                }
                State::Sub if b == IAC => State::SubIac,
                State::Sub => {
                    if self.sub.len() < MAX_SUB {
                        self.sub.push(b);
                    }
                    State::Sub
                }
                State::SubIac if b == SE => {
                    if self.our_ttype && self.sub == [TTYPE, TTYPE_SEND] {
                        reply.extend_from_slice(&[IAC, SB, TTYPE, TTYPE_IS]);
                        reply.extend_from_slice(TERMINAL);
                        reply.extend_from_slice(&[IAC, SE]);
                    }
                    State::Data
                }
                State::SubIac => State::Sub,
            };
        }
    }

    fn negotiate(&mut self, verb: u8, option: u8, size: (u16, u16), reply: &mut Vec<u8>) {
        let on = matches!(verb, WILL | DO);
        let ours = matches!(verb, DO | DONT);
        let (yes, no) = if ours { (WILL, WONT) } else { (DO, DONT) };
        let flag = match (ours, option) {
            (false, ECHO) => &mut self.server_echo,
            (false, SGA) => &mut self.server_sga,
            (true, SGA) => &mut self.our_sga,
            (true, TTYPE) => &mut self.our_ttype,
            (true, NAWS) => &mut self.our_naws,
            _ => {
                if on {
                    reply.extend_from_slice(&[IAC, no, option]);
                }
                return;
            }
        };
        if *flag == on {
            return;
        }
        *flag = on;
        reply.extend_from_slice(&[IAC, if on { yes } else { no }, option]);
        if on && ours && option == NAWS {
            reply.extend_from_slice(&naws(size));
        }
    }
}

/// The window-size report. A size byte of 255 is doubled like any other.
fn naws((cols, rows): (u16, u16)) -> Vec<u8> {
    let mut out = vec![IAC, SB, NAWS];
    for b in cols.to_be_bytes().into_iter().chain(rows.to_be_bytes()) {
        out.push(b);
        if b == IAC {
            out.push(IAC);
        }
    }
    out.extend_from_slice(&[IAC, SE]);
    out
}

/// Client-stream escaping: a literal 255 in typed data goes as IAC IAC, and
/// a bare CR (the Enter key in raw mode) as CR NUL, or a strict server waits
/// for the byte that has to follow it.
pub fn escape_client(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 1);
    for (i, &b) in bytes.iter().enumerate() {
        out.push(b);
        if b == IAC {
            out.push(IAC);
        } else if b == b'\r' && bytes.get(i + 1) != Some(&b'\n') {
            out.push(0);
        }
    }
    out
}

/// A typed `host` or `host:port` target. The host piece follows the SSH
/// destination rules (one argv slot, no options, no globs); the port is a
/// nonzero u16. IPv6 literals are out of scope for this form.
pub fn target(query: &str) -> Option<(String, u16)> {
    let query = query.trim();
    let (host, port) = match query.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok()?),
        None => (query, 23),
    };
    (port != 0 && crate::ssh::is_host_name(host)).then(|| (host.to_string(), port))
}

/// The host and port of a stored tab command that is this program's own
/// `--telnet`. Such a tab is not a child process: see [`connect`].
pub fn pane_target(command: &str) -> Option<(String, u16)> {
    let (program, args) = crate::term::split_command(command);
    let ours = std::path::Path::new(&program.replace('\\', "/"))
        .file_stem()
        .is_some_and(|s| s.eq_ignore_ascii_case("bayan"));
    match args.as_slice() {
        [flag, host] if ours && flag == "--telnet" => target(host),
        [flag, host, port] if ours && flag == "--telnet" => target(&format!("{host}:{port}")),
        _ => None,
    }
}

/// The command line a telnet tab keeps, whatever this program's file is called:
/// [`pane_target`] knows it by this name.
pub fn command(host: &str, port: u16) -> String {
    format!("bayan.exe --telnet {host} {port}")
}

/// What the typing side and the socket side both look at. Held for a few
/// instructions, never across a write.
struct Shared {
    /// The server echoes: keys go out as they are pressed.
    raw: bool,
    /// The line being typed while it does not.
    line: String,
    /// The connection is over and its last words wait for a key.
    over: bool,
    typed: bool,
    wants_size: bool,
    size: (u16, u16),
}

type Bytes = Vec<u8>;

/// Chunks on their way to the pane; `None` ends it. Bounded, so a server
/// that floods waits for the reader like a program in a console does.
struct Screen {
    rx: Receiver<Option<Bytes>>,
    rest: Bytes,
    at: usize,
}

impl Read for Screen {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.at == self.rest.len() {
            match self.rx.recv() {
                Ok(Some(bytes)) => (self.rest, self.at) = (bytes, 0),
                Ok(None) | Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.rest.len() - self.at);
        buf[..n].copy_from_slice(&self.rest[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}

/// The pane's keyboard.
struct Keys {
    shared: Arc<Mutex<Shared>>,
    screen: SyncSender<Option<Bytes>>,
    server: Sender<Bytes>,
    done: Sender<()>,
}

impl Write for Keys {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let mut echo = Vec::new();
        let mut send = Vec::new();
        {
            let mut s = self.shared.lock_or_recover();
            if s.over {
                if is_key(bytes) {
                    let _ = self.done.send(());
                }
                return Ok(bytes.len());
            }
            if s.raw {
                s.typed |= is_key(bytes);
                send = escape_client(bytes);
            } else {
                edit_line(&mut s, bytes, &mut echo, &mut send);
            }
        }
        if !echo.is_empty() {
            let _ = self.screen.send(Some(echo));
        }
        if !send.is_empty() {
            let _ = self.server.send(send);
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The terminal answers questions through the same writer. Such an answer is
/// not a key; an arrow looks like one and counts as none.
fn is_key(bytes: &[u8]) -> bool {
    bytes.len() == 1 || bytes.first().is_some_and(|&b| b != 0x1b)
}

/// Line editing for a server that does not echo: what is typed shows here,
/// Backspace takes a letter back, and Enter sends the whole line.
fn edit_line(s: &mut Shared, bytes: &[u8], echo: &mut Bytes, send: &mut Bytes) {
    // Arrows, function keys and the terminal's own replies are not text.
    if bytes.first() == Some(&0x1b) {
        return;
    }
    s.typed = true;
    let text = String::from_utf8_lossy(bytes);
    let mut last = '\0';
    for c in text.chars() {
        match c {
            '\n' if last == '\r' => {}
            '\r' | '\n' => {
                echo.extend_from_slice(b"\r\n");
                send.extend_from_slice(&escape_client(s.line.as_bytes()));
                send.extend_from_slice(b"\r\n");
                s.line.clear();
            }
            '\x08' | '\x7f' => {
                // what shares a cell on the screen goes at once
                let (start, cells) = alacritty_terminal::term::cluster::last(&s.line);
                s.line.truncate(start);
                for _ in 0..cells {
                    echo.extend_from_slice(b"\x08 \x08");
                }
            }
            // part of the line, shown one cell wide so Backspace can take it back
            '\t' => {
                s.line.push(c);
                echo.push(b' ');
            }
            // Ctrl+C and the like mean something to the server, not here.
            c if c.is_control() => send.push(c as u8),
            c => {
                s.line.push(c);
                echo.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            }
        }
        last = c;
    }
}

/// Open a pane onto `host:port`. Returns at once: the name lookup and the
/// connection run on a thread, and a refusal is text in the pane, which then
/// stays until a key is pressed.
///
/// It runs inside the window because a program without a console of its own,
/// which this one is, gets none from ConPTY either: as a child it could not
/// show a thing.
pub fn connect(host: String, port: u16, size: (u16, u16)) -> crate::term::SessionIo {
    let (screen, rx) = sync_channel(16);
    let (server, outgoing) = channel::<Bytes>();
    let (done, key) = channel();
    let shared = Arc::new(Mutex::new(Shared {
        raw: false,
        line: String::new(),
        over: false,
        typed: false,
        wants_size: false,
        size,
    }));
    let socket: Arc<Mutex<Option<TcpStream>>> = Arc::default();
    let killed = Arc::new(AtomicBool::new(false));

    let keys = Keys {
        shared: Arc::clone(&shared),
        screen: screen.clone(),
        server: server.clone(),
        done: done.clone(),
    };
    let on_resize = {
        let (shared, server) = (Arc::clone(&shared), Mutex::new(server.clone()));
        move |cols, rows| {
            let mut s = shared.lock_or_recover();
            s.size = (cols, rows);
            if s.wants_size && !s.over {
                let _ = server.lock_or_recover().send(naws(s.size));
            }
        }
    };
    let on_kill = {
        let (socket, killed) = (Arc::clone(&socket), Arc::clone(&killed));
        move || {
            killed.store(true, Ordering::Release);
            if let Some(stream) = socket.lock_or_recover().as_ref() {
                let _ = stream.shutdown(Shutdown::Both);
            }
            let _ = done.send(());
        }
    };
    let failed = screen.clone();
    let started = std::thread::Builder::new()
        .name("bayan-telnet".into())
        .spawn(move || {
            let result = TcpStream::connect((host.as_str(), port)).and_then(|stream| {
                stream.set_nodelay(true)?;
                urgent_in_line(&stream);
                *socket.lock_or_recover() = Some(stream.try_clone()?);
                if killed.load(Ordering::Acquire) {
                    return Ok(());
                }
                let to_server = stream.try_clone()?;
                std::thread::Builder::new()
                    .name("bayan-telnet-out".into())
                    .spawn(move || pump_out(to_server, outgoing))?;
                pump_in(stream, &shared, &screen, &server)
            });
            // What the server said last, or why there was no connection, is
            // still to be read unless the user was in a conversation.
            let why = match result {
                Ok(()) if shared.lock_or_recover().typed => None,
                Ok(()) => Some(String::new()),
                Err(e) => Some(format!("telnet {host}:{port}: {e}\r\n")),
            };
            if let Some(why) = why.filter(|_| !killed.load(Ordering::Acquire)) {
                shared.lock_or_recover().over = true;
                let close = crate::lang::tr("Enter أو Esc للإغلاق", "Enter or Esc closes");
                let note = format!("\r\n{why}\x1b[2m{close}\x1b[0m");
                if screen.send(Some(note.into_bytes())).is_ok() {
                    let _ = key.recv();
                }
            }
            let _ = screen.send(None);
        });
    if started.is_err() {
        let _ = failed.try_send(None);
    }
    crate::term::SessionIo {
        reader: Box::new(Screen {
            rx,
            rest: Vec::new(),
            at: 0,
        }),
        writer: Box::new(keys),
        master: None,
        child: None,
        on_resize: Some(Box::new(on_resize)),
        on_kill: Some(Box::new(on_kill)),
    }
}

/// A server marks a flush (after Ctrl+C) with an urgent byte, the first half
/// of IAC DM. By default it is taken out of the stream, and the half that
/// stays shows up as a stray character.
#[cfg(windows)]
fn urgent_in_line(stream: &TcpStream) {
    use std::os::windows::io::AsRawSocket;
    use windows_sys::Win32::Networking::WinSock::{setsockopt, SOL_SOCKET, SO_OOBINLINE};
    let on = 1i32.to_ne_bytes();
    // SAFETY: the socket is open for the whole call and `on` is the 4-byte
    // BOOL this option takes.
    unsafe {
        setsockopt(
            stream.as_raw_socket() as usize,
            SOL_SOCKET,
            SO_OOBINLINE,
            on.as_ptr(),
            on.len() as i32,
        );
    }
}

#[cfg(not(windows))]
fn urgent_in_line(_: &TcpStream) {}

/// Keys, option answers and size reports come from three threads. They meet
/// in one queue, so none lands inside another one's bytes.
fn pump_out(mut stream: TcpStream, outgoing: Receiver<Bytes>) {
    for bytes in outgoing {
        if stream.write_all(&bytes).is_err() {
            return; // the reading side reports it
        }
    }
}

fn pump_in(
    mut stream: TcpStream,
    shared: &Mutex<Shared>,
    screen: &SyncSender<Option<Bytes>>,
    server: &Sender<Bytes>,
) -> std::io::Result<()> {
    let mut options = Negotiator::default();
    let mut buf = [0u8; 4096];
    loop {
        let n = match stream.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let (mut out, mut reply) = (Vec::new(), Vec::new());
        {
            let mut s = shared.lock_or_recover();
            options.push(&buf[..n], s.size, &mut out, &mut reply);
            s.wants_size = options.our_naws;
            // Before the answer goes out: what the server prints next may
            // already be a password prompt.
            s.raw = options.server_echo;
            if s.raw && !s.line.is_empty() {
                reply.extend_from_slice(&escape_client(s.line.as_bytes()));
                s.line.clear();
            }
        }
        if !reply.is_empty() {
            let _ = server.send(reply);
        }
        if !out.is_empty() && screen.send(Some(out)).is_err() {
            return Ok(()); // the pane is gone
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push(n: &mut Negotiator, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut out = Vec::new();
        let mut reply = Vec::new();
        n.push(bytes, (120, 30), &mut out, &mut reply);
        (out, reply)
    }

    #[test]
    fn unknown_options_are_refused_and_data_passes_through() {
        let mut n = Negotiator::default();
        // DO LINEMODE → WONT; WILL STATUS → DONT
        let (out, reply) = push(&mut n, &[IAC, DO, 34, b'h', b'i', IAC, WILL, 5]);
        assert_eq!(out, b"hi");
        assert_eq!(reply, vec![IAC, WONT, 34, IAC, DONT, 5]);
        // the client never echoes for the server
        assert_eq!(push(&mut n, &[IAC, DO, ECHO]).1, [IAC, WONT, ECHO]);
        // WONT/DONT of something never agreed are acknowledged by silence
        let (out, reply) = push(&mut n, &[IAC, WONT, 5, IAC, DONT, 34, b'!']);
        assert_eq!(out, b"!");
        assert!(reply.is_empty());
    }

    #[test]
    fn a_server_that_echoes_takes_the_echo_over_and_gives_it_back() {
        let mut n = Negotiator::default();
        assert!(!n.server_echo);
        let (_, reply) = push(&mut n, &[IAC, WILL, ECHO, IAC, WILL, SGA]);
        assert_eq!(reply, [IAC, DO, ECHO, IAC, DO, SGA]);
        assert!(n.server_echo);
        // said twice, answered once: no acknowledgement loop
        assert!(push(&mut n, &[IAC, WILL, ECHO]).1.is_empty());
        assert_eq!(push(&mut n, &[IAC, WONT, ECHO]).1, [IAC, DONT, ECHO]);
        assert!(!n.server_echo);
    }

    #[test]
    fn the_size_and_the_terminal_type_go_out_when_asked_for() {
        let mut n = Negotiator::default();
        let (_, reply) = push(&mut n, &[IAC, DO, NAWS]);
        assert_eq!(
            reply,
            [IAC, WILL, NAWS, IAC, SB, NAWS, 0, 120, 0, 30, IAC, SE]
        );
        assert!(n.our_naws);
        assert_eq!(
            naws((255, 24)),
            [IAC, SB, NAWS, 0, IAC, IAC, 0, 24, IAC, SE]
        );
        // a SEND before TTYPE was agreed is stripped, not answered
        let send = [IAC, SB, TTYPE, TTYPE_SEND, IAC, SE];
        assert!(push(&mut n, &send).1.is_empty());
        assert_eq!(push(&mut n, &[IAC, DO, TTYPE]).1, [IAC, WILL, TTYPE]);
        let (out, reply) = push(&mut n, &send);
        assert!(out.is_empty());
        assert_eq!(reply[..4], [IAC, SB, TTYPE, TTYPE_IS]);
        assert_eq!(&reply[4..reply.len() - 2], TERMINAL);
    }

    #[test]
    fn escaped_iac_is_data_and_subnegotiations_are_stripped() {
        let mut n = Negotiator::default();
        let (out, reply) = push(&mut n, &[IAC, IAC, b'x']);
        assert_eq!(out, vec![IAC, b'x']);
        assert!(reply.is_empty());
        // SB NEW-ENVIRON … IAC SE, with an escaped IAC inside
        let (out, reply) = push(&mut n, &[IAC, SB, 39, 1, 2, IAC, IAC, 3, IAC, SE, b'y']);
        assert_eq!(out, b"y");
        assert!(reply.is_empty());
        // CR NUL is a bare CR, also when the read ends between the two
        assert_eq!(push(&mut n, b"a\r").0, b"a\r");
        assert_eq!(push(&mut n, b"\0b\r\n\0").0, b"b\r\n\0");
    }

    #[test]
    fn a_negotiation_split_across_reads_answers_once() {
        let mut n = Negotiator::default();
        let (out, reply) = push(&mut n, &[b'a', IAC]);
        assert_eq!(out, b"a");
        assert!(reply.is_empty());
        let (out, reply) = push(&mut n, &[DO]);
        assert!(out.is_empty());
        assert!(reply.is_empty());
        let (out, reply) = push(&mut n, &[1, b'b']);
        assert_eq!(out, b"b");
        assert_eq!(reply, vec![IAC, WONT, 1]);
    }

    #[test]
    fn client_data_escapes_every_255_and_completes_a_bare_return() {
        assert_eq!(escape_client(b"abc"), b"abc");
        assert_eq!(escape_client(&[1, IAC, 2]), vec![1, IAC, IAC, 2]);
        assert_eq!(escape_client(b"\r"), b"\r\0");
        assert_eq!(escape_client(b"ls\r\n"), b"ls\r\n");
    }

    #[test]
    fn only_our_own_telnet_command_opens_inside_the_window() {
        let ours = r#""C:\Program Files\Bayan\bayan.exe" --telnet h.example 2323"#;
        assert_eq!(pane_target(ours), Some(("h.example".into(), 2323)));
        assert_eq!(pane_target("bayan --telnet h"), Some(("h".into(), 23)));
        assert_eq!(pane_target(&command("h", 7)), Some(("h".into(), 7)));
        assert!(pane_target("other.exe --telnet h 23").is_none());
        assert!(pane_target("bayan.exe -d C:\\").is_none());
        assert!(pane_target("cmd.exe").is_none());
    }

    /// Read the pane's side until `want` shows up in it.
    fn read_until(reader: &mut Box<dyn Read + Send>, want: &str) -> String {
        let mut seen = Vec::new();
        let mut buf = [0u8; 256];
        loop {
            let text = String::from_utf8_lossy(&seen).into_owned();
            if text.contains(want) {
                return text;
            }
            let n = reader.read(&mut buf).unwrap();
            assert!(n > 0, "the pane ended after {text:?}");
            seen.extend_from_slice(&buf[..n]);
        }
    }

    #[test]
    fn a_line_is_edited_here_until_the_server_echoes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut io = connect("127.0.0.1".into(), port, (80, 24));
        let (mut server, _) = listener.accept().unwrap();
        server.write_all(b"login: ").unwrap();
        read_until(&mut io.reader, "login: ");
        io.writer.write_all("سلx\x7fام".as_bytes()).unwrap();
        io.writer.write_all(b"\x1b[A").unwrap(); // no line history here
        io.writer.write_all(b"\r").unwrap();
        assert!(read_until(&mut io.reader, "\r\n").contains("سلx\x08 \x08ام"));
        let mut line = vec![0u8; "سلام\r\n".len()];
        server.read_exact(&mut line).unwrap();
        assert_eq!(line, "سلام\r\n".as_bytes());
        // the server takes the echo over: keys go out one by one, unseen here
        server.write_all(&[IAC, WILL, ECHO, b'?']).unwrap();
        read_until(&mut io.reader, "?");
        let mut answer = [0u8; 3];
        server.read_exact(&mut answer).unwrap();
        assert_eq!(answer, [IAC, DO, ECHO]);
        io.writer.write_all(b"s").unwrap();
        let mut key = [0u8; 1];
        server.read_exact(&mut key).unwrap();
        assert_eq!(&key, b"s");
        // it hangs up after a conversation: the pane ends
        drop(server);
        let mut rest = Vec::new();
        io.reader.read_to_end(&mut rest).unwrap();
        assert_eq!(rest, b"");
    }

    #[test]
    fn a_tab_stays_where_it_was_typed_in_the_line() {
        let mut s = Shared {
            raw: false,
            line: String::new(),
            over: false,
            typed: false,
            wants_size: false,
            size: (80, 24),
        };
        let (mut echo, mut send) = (Vec::new(), Vec::new());
        edit_line(&mut s, b"key\tval\t\x7f\r", &mut echo, &mut send);
        assert_eq!(send, b"key\tval\r\n");
        assert_eq!(echo, b"key val \x08 \x08\r\n");
    }

    /// Whatever is typed, as many Backspaces as it takes to empty the line
    /// leave nothing of it on the screen.
    #[test]
    fn backspace_leaves_no_letter_behind() {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        for typed in [
            "ab",
            "কাকা",
            "مَرْحَبًا",
            "漢字한",
            "ｶﾞ",
            "👨\u{200d}👩\u{200d}👧❤️👍\u{1f3fd}",
            "ក្ក",
            "e\u{301}",
        ] {
            let mut s = Shared {
                raw: false,
                line: String::new(),
                over: false,
                typed: false,
                wants_size: false,
                size: (80, 24),
            };
            let (mut echo, mut send) = (b"> ".to_vec(), Vec::new());
            edit_line(&mut s, typed.as_bytes(), &mut echo, &mut send);
            while !s.line.is_empty() {
                edit_line(&mut s, b"\x7f", &mut echo, &mut send);
            }
            let size = crate::term::TermSize { cols: 80, rows: 2 };
            let mut t = Term::new(Config::default(), &size, VoidListener);
            Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new()
                .advance(&mut t, &echo);
            assert_eq!(t.grid().cursor.point.column.0, 2, "{typed}");
            let row = &t.grid()[alacritty_terminal::index::Line(0)];
            for col in 2..80 {
                let cell = &row[alacritty_terminal::index::Column(col)];
                assert!(cell.c == ' ' && cell.zerowidth().is_none(), "{typed}");
            }
        }
    }

    /// The terminal answered the server's question, the user typed nothing:
    /// what the server said before it hung up is still to be read.
    #[test]
    fn a_reply_of_the_terminal_is_not_a_conversation() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut io = connect("127.0.0.1".into(), port, (80, 24));
        let (mut server, _) = listener.accept().unwrap();
        server.write_all(&[IAC, WILL, ECHO, b'?']).unwrap();
        read_until(&mut io.reader, "?");
        io.writer.write_all(b"\x1b[1;1R").unwrap();
        let mut got = [0u8; 9];
        server.read_exact(&mut got).unwrap();
        server.write_all(b"busy, try later").unwrap();
        drop(server);
        read_until(&mut io.reader, "busy, try later");
        read_until(&mut io.reader, "Esc");
        io.writer.write_all(b"\r").unwrap();
        let mut rest = Vec::new();
        io.reader.read_to_end(&mut rest).unwrap();
    }

    /// The two ends as a server sees them, with its half of IAC DM urgent.
    #[cfg(windows)]
    #[test]
    fn an_urgent_mark_leaves_no_stray_character() {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{send, MSG_OOB};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let mut io = connect("127.0.0.1".into(), port, (80, 24));
        let (mut server, _) = listener.accept().unwrap();
        server.write_all(b"login: ").unwrap();
        read_until(&mut io.reader, "login: ");
        // SAFETY: one byte from a live constant, on a socket that is open.
        let sent = unsafe { send(server.as_raw_socket() as usize, &IAC, 1, MSG_OOB) };
        assert_eq!(sent, 1);
        server.write_all(&[242, b'o', b'k']).unwrap();
        assert_eq!(read_until(&mut io.reader, "ok"), "ok");
    }

    #[test]
    fn a_refused_connection_says_so_and_waits_for_a_key() {
        let port = {
            let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            free.local_addr().unwrap().port()
        };
        let mut io = connect("127.0.0.1".into(), port, (80, 24));
        read_until(&mut io.reader, &format!("telnet 127.0.0.1:{port}: "));
        io.writer.write_all(b"\x1b[?62c").unwrap(); // a reply, not a key
        io.writer.write_all(b"\r").unwrap();
        let mut rest = Vec::new();
        io.reader.read_to_end(&mut rest).unwrap();
        // closing the pane instead of pressing a key ends it as well
        let mut io = connect("127.0.0.1".into(), port, (80, 24));
        read_until(&mut io.reader, "telnet 127.0.0.1");
        io.on_kill.take().unwrap()();
        io.reader.read_to_end(&mut rest).unwrap();
    }

    #[test]
    fn targets_parse_host_and_port_and_refuse_unsafe_pieces() {
        assert_eq!(target("example.com"), Some(("example.com".into(), 23)));
        assert_eq!(
            target("example.com:2323"),
            Some(("example.com".into(), 2323))
        );
        assert_eq!(target("  host  "), Some(("host".into(), 23)));
        assert!(target("").is_none());
        assert!(target("-oProxyCommand=evil").is_none());
        assert!(target("a b").is_none());
        assert!(target("host:0").is_none());
        assert!(target("host:99999").is_none());
        assert!(target("host:abc").is_none());
        assert!(target("user@host").is_none());
    }
}
