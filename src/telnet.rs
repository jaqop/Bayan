//! Telnet as a tab: `bayan --telnet <host> [port]` is a stdio↔TCP bridge
//! started in a ConPTY like any other command. No external telnet client
//! (Windows' is an optional feature), no new dependency — `std::net` and
//! a small IAC filter.
//!
//! The client refuses every option (WONT/DONT), so the server falls back
//! to a plain NVT stream; subnegotiations are stripped, IAC is escaped
//! both ways. That is the whole protocol surface a terminal pane needs.

use std::io::{Read, Write};

/// The IAC byte and the option verbs the filter answers.
const IAC: u8 = 255;
const SE: u8 = 240;
const SB: u8 = 250;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const DONT: u8 = 254;

#[derive(Clone, Copy, PartialEq)]
enum State {
    Data,
    Iac,
    Will,
    Wont,
    Do,
    Dont,
    Sub,
    SubIac,
}

/// Server-stream filter: clean data out, refusals back. Chunk boundaries
/// carry the state, so a negotiation split across reads still answers once.
#[derive(Default)]
pub struct IacFilter {
    state: Option<State>,
}

impl IacFilter {
    pub fn push(&mut self, bytes: &[u8], out: &mut Vec<u8>, reply: &mut Vec<u8>) {
        let mut state = self.state.unwrap_or(State::Data);
        for &b in bytes {
            state = match state {
                State::Data if b == IAC => State::Iac,
                State::Data => {
                    out.push(b);
                    State::Data
                }
                State::Iac => match b {
                    IAC => {
                        out.push(IAC);
                        State::Data
                    }
                    WILL => State::Will,
                    WONT => State::Wont,
                    DO => State::Do,
                    DONT => State::Dont,
                    SB => State::Sub,
                    // a bare command (NOP, ARE YOU THERE, …): no payload
                    _ => State::Data,
                },
                State::Will => {
                    reply.extend_from_slice(&[IAC, DONT, b]);
                    State::Data
                }
                State::Wont | State::Dont => State::Data,
                State::Do => {
                    reply.extend_from_slice(&[IAC, WONT, b]);
                    State::Data
                }
                State::Sub if b == IAC => State::SubIac,
                State::Sub => State::Sub,
                State::SubIac if b == SE => State::Data,
                State::SubIac => State::Sub,
            };
        }
        self.state = Some(state);
    }
}

/// Client-stream escaping: a literal 255 in typed data goes as IAC IAC.
pub fn escape_client(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for &b in bytes {
        out.push(b);
        if b == IAC {
            out.push(IAC);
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
    if port == 0 || host.contains('@') {
        return None;
    }
    crate::ssh::target_from_token(host).ok()?;
    Some((host.to_string(), port))
}

/// The bridge. Returns when the server closes or stdin ends; the pane's
/// ordinary exit path then closes the tab.
pub fn run(host: &str, port: u16) -> Result<(), String> {
    let stream = std::net::TcpStream::connect((host, port))
        .map_err(|e| format!("telnet {host}:{port}: {e}"))?;
    stream.set_nodelay(true).map_err(|e| e.to_string())?;
    let mut to_server = stream.try_clone().map_err(|e| e.to_string())?;
    let mut for_reply = stream.try_clone().map_err(|e| e.to_string())?;
    // stdin → server, escaped. A read error ends the bridge like EOF.
    let input = std::thread::Builder::new()
        .name("bayan-telnet-in".into())
        .spawn(move || -> std::io::Result<()> {
            let mut stdin = std::io::stdin().lock();
            let mut buf = [0u8; 4096];
            loop {
                let n = stdin.read(&mut buf)?;
                if n == 0 {
                    return Ok(());
                }
                to_server.write_all(&escape_client(&buf[..n]))?;
            }
        })
        .map_err(|e| e.to_string())?;
    // server → stdout, filtered; refusals go back on their own clone.
    let mut reader = stream;
    let mut filter = IacFilter::default();
    let mut buf = [0u8; 4096];
    let mut out = Vec::new();
    let mut reply = Vec::new();
    let mut stdout = std::io::stdout().lock();
    loop {
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        out.clear();
        reply.clear();
        filter.push(&buf[..n], &mut out, &mut reply);
        if !reply.is_empty() {
            for_reply.write_all(&reply).map_err(|e| e.to_string())?;
        }
        if !out.is_empty() {
            stdout.write_all(&out).map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
        }
    }
    let _ = input.join();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push(filter: &mut IacFilter, bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut out = Vec::new();
        let mut reply = Vec::new();
        filter.push(bytes, &mut out, &mut reply);
        (out, reply)
    }

    #[test]
    fn options_are_refused_and_data_passes_through() {
        let mut f = IacFilter::default();
        // DO ECHO → WONT ECHO; WILL SGA → DONT SGA
        let (out, reply) = push(&mut f, &[IAC, DO, 1, b'h', b'i', IAC, WILL, 3]);
        assert_eq!(out, b"hi");
        assert_eq!(reply, vec![IAC, WONT, 1, IAC, DONT, 3]);
        // WONT/DONT are acknowledged by silence
        let (out, reply) = push(&mut f, &[IAC, WONT, 1, IAC, DONT, 3, b'!']);
        assert_eq!(out, b"!");
        assert!(reply.is_empty());
    }

    #[test]
    fn escaped_iac_is_data_and_subnegotiations_are_stripped() {
        let mut f = IacFilter::default();
        let (out, reply) = push(&mut f, &[IAC, IAC, b'x']);
        assert_eq!(out, vec![IAC, b'x']);
        assert!(reply.is_empty());
        // SB NEW-ENVIRON … IAC SE, with an escaped IAC inside
        let (out, reply) = push(&mut f, &[IAC, SB, 39, 1, 2, IAC, IAC, 3, IAC, SE, b'y']);
        assert_eq!(out, b"y");
        assert!(reply.is_empty());
    }

    #[test]
    fn a_negotiation_split_across_reads_answers_once() {
        let mut f = IacFilter::default();
        let (out, reply) = push(&mut f, &[b'a', IAC]);
        assert_eq!(out, b"a");
        assert!(reply.is_empty());
        let (out, reply) = push(&mut f, &[DO]);
        assert!(out.is_empty());
        assert!(reply.is_empty());
        let (out, reply) = push(&mut f, &[1, b'b']);
        assert_eq!(out, b"b");
        assert_eq!(reply, vec![IAC, WONT, 1]);
    }

    #[test]
    fn client_data_escapes_every_255() {
        assert_eq!(escape_client(b"abc"), b"abc");
        assert_eq!(escape_client(&[IAC]), vec![IAC, IAC]);
        assert_eq!(escape_client(&[1, IAC, 2]), vec![1, IAC, IAC, 2]);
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
