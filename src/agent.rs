//! Tabs for an agent: Claude Code opens tabs of its own in this window, runs
//! commands in them and reads what they print.
//!
//! Two ends of one pipe. The window serves `bayan-agent-<user>-<its process>`
//! while `agent_tabs` is on, never in an administrator window. The other end
//! is `bayan --mcp`, which Claude Code starts and talks MCP to
//! (`agent_mcp.rs`); it finds the window by walking up its own ancestors.
//!
//! What holds an agent in:
//! - The pipe admits only this Windows user, and nobody over the network
//!   (`ctl::serve_pipe`). Windows names the process at the other end, and it
//!   must descend from a shell of this window.
//! - The first thing an agent asks for raises a card, and nothing else is
//!   answered before the user says yes. The yes is for that one process.
//! - It reaches the panes it opened by their ids, and no others: not by a tab
//!   number, which moves, and not the panes a user splits off beside them.

use serde_json::Value;

/// Longest text written in one go.
pub const MAX_TEXT: usize = 4096;
/// Most lines and bytes of a pane given back in one answer. Written as JSON
/// the bytes may double, and an answer is one line of `ctl::MAX_LINE_BYTES`.
pub const MAX_LINES: usize = 2000;
pub const MAX_READ: usize = 24 * 1024;
/// Most tabs one agent holds open.
pub const MAX_TABS: usize = 8;
/// Most agents a window remembers.
const MAX_AGENTS: usize = 16;
/// A name longer than this is cut: the card has one row for it.
const MAX_NAME: usize = 40;

/// One request of `bayan --mcp` to the window.
#[derive(Debug, PartialEq)]
pub enum Ask {
    /// Who asks. Raises the card, and the answer carries the key.
    Hello {
        name: String,
    },
    /// Has the user answered the card?
    Allowed,
    Open {
        cwd: Option<String>,
    },
    Write {
        tab: u64,
        text: String,
        enter: bool,
        /// A command at the prompt, not an answer to a program.
        command: bool,
    },
    Key {
        tab: u64,
        key: String,
    },
    Read {
        tab: u64,
        lines: usize,
        /// What the last command printed, not what the screen shows.
        output: bool,
    },
    List,
    Close {
        tab: u64,
    },
}

/// The request and the key it came with (empty for the first one).
pub fn parse(line: &str) -> Result<(String, Ask), String> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("invalid JSON: {e}"))?;
    let text = |key: &str| v.get(key).and_then(Value::as_str).map(str::to_string);
    let tab = || {
        v.get("tab")
            .and_then(Value::as_u64)
            .ok_or("missing or invalid \"tab\"")
    };
    let yes = |key: &str| v.get(key).and_then(Value::as_bool) == Some(true);
    let ask = match text("op").ok_or("missing \"op\"")?.as_str() {
        "hello" => Ask::Hello {
            name: clean_name(&text("name").unwrap_or_default()),
        },
        "allowed" => Ask::Allowed,
        "open" => Ask::Open { cwd: text("cwd") },
        "write" => {
            let typed = text("text").ok_or("missing \"text\"")?;
            check_text(&typed)?;
            Ask::Write {
                tab: tab()?,
                text: typed,
                enter: yes("enter"),
                command: yes("command"),
            }
        }
        "key" => Ask::Key {
            tab: tab()?,
            key: text("key").ok_or("missing \"key\"")?,
        },
        "read" => Ask::Read {
            tab: tab()?,
            lines: v
                .get("lines")
                .and_then(Value::as_u64)
                .map_or(100, |n| n.clamp(1, MAX_LINES as u64) as usize),
            output: yes("output"),
        },
        "list" => Ask::List,
        "close" => Ask::Close { tab: tab()? },
        other => return Err(format!("unknown op \"{other}\"")),
    };
    Ok((text("token").unwrap_or_default(), ask))
}

/// One line and nothing but text: an Enter or an escape inside it would do
/// more than the request says.
fn check_text(text: &str) -> Result<(), String> {
    if text.len() > MAX_TEXT {
        return Err(format!("the text is longer than {MAX_TEXT} bytes"));
    }
    if text
        .chars()
        .any(|c| (c.is_control() && c != '\t') || "\u{2028}\u{2029}".contains(c))
    {
        return Err("the text has to be one line without control characters".into());
    }
    Ok(())
}

/// The name an agent gives itself goes on the card and on its tabs, so it
/// keeps only what cannot pass for something else.
fn clean_name(name: &str) -> String {
    let plain = |c: &char| c.is_alphanumeric() || " -_.()".contains(*c);
    let name: String = name.chars().filter(plain).take(MAX_NAME).collect();
    match name.trim() {
        "" => "MCP".into(),
        name => name.into(),
    }
}

/// The bytes a named key sends. `app`: the program asked for application
/// cursor keys.
pub fn key_bytes(name: &str, app: bool) -> Option<Vec<u8>> {
    let name = name.trim().to_ascii_lowercase();
    if let Some(letter) = name.strip_prefix("ctrl+") {
        return match letter.as_bytes() {
            [c @ b'a'..=b'z'] => Some(vec![c & 0x1f]),
            _ => None,
        };
    }
    let cursor = |c: char| format!("\x1b{}{c}", if app { 'O' } else { '[' }).into_bytes();
    Some(match name.as_str() {
        "enter" => b"\r".to_vec(),
        "tab" => b"\t".to_vec(),
        "shift+tab" => b"\x1b[Z".to_vec(),
        "escape" => b"\x1b".to_vec(),
        "space" => b" ".to_vec(),
        "backspace" => b"\x7f".to_vec(),
        "delete" => b"\x1b[3~".to_vec(),
        "up" => cursor('A'),
        "down" => cursor('B'),
        "right" => cursor('C'),
        "left" => cursor('D'),
        "home" => cursor('H'),
        "end" => cursor('F'),
        "pageup" => b"\x1b[5~".to_vec(),
        "pagedown" => b"\x1b[6~".to_vec(),
        _ => return None,
    })
}

/// The end of `text`, at most `max` bytes of whole lines where it can be.
/// The flag: something was left out.
pub fn tail(text: &str, max: usize) -> (&str, bool) {
    if text.len() <= max {
        return (text, false);
    }
    let mut from = text.len() - max;
    while !text.is_char_boundary(from) {
        from += 1;
    }
    let cut = &text[from..];
    (cut.find('\n').map_or(cut, |at| &cut[at + 1..]), true)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    Waiting,
    Yes,
    No,
}

/// One `bayan --mcp` process.
#[derive(Debug)]
pub struct Agent {
    pub token: String,
    /// The process Windows named at the other end of the pipe.
    pid: u32,
    pub name: String,
    /// The pane it was started from: its tabs open in that tab's group.
    pub home: u64,
    pub answer: Answer,
    /// The panes it opened, oldest first.
    pub panes: Vec<u64>,
}

/// The agents of this window. In memory only: a new window asks again.
#[derive(Debug, Default)]
pub struct Agents(Vec<Agent>);

impl Agents {
    /// A process that has not asked before. `alive` tells whether a process
    /// runs, so those that ended make room.
    pub fn arrive(
        &mut self,
        token: String,
        pid: u32,
        name: String,
        home: u64,
        alive: impl Fn(u32) -> bool,
    ) -> Result<(), String> {
        // the same process again: its old key ends here
        self.0.retain(|a| a.pid != pid && alive(a.pid));
        if self.0.len() >= MAX_AGENTS {
            return Err("too many agents are connected to this window".into());
        }
        self.0.push(Agent {
            token,
            pid,
            name,
            home,
            answer: Answer::Waiting,
            panes: Vec::new(),
        });
        Ok(())
    }

    /// The agent with this key, if it is the process that got the key.
    pub fn of(&mut self, token: &str, pid: u32) -> Option<&mut Agent> {
        (self.0.iter_mut()).find(|a| !token.is_empty() && a.token == token && a.pid == pid)
    }

    /// The user answered the card of this agent.
    pub fn answered(&mut self, token: &str, answer: Answer) {
        let agent = self.0.iter_mut().find(|a| a.token == token);
        if let Some(agent) = agent.filter(|a| a.answer == Answer::Waiting) {
            agent.answer = answer;
        }
    }

    /// The setting was turned off.
    pub fn forget(&mut self) {
        self.0.clear();
    }
}

impl Agent {
    /// The pane behind a tab number it gave, which has to be one it opened.
    pub fn own(&self, tab: u64) -> Result<u64, String> {
        (self.panes.iter().copied().find(|&p| p == tab))
            .ok_or_else(|| format!("tab {tab} is not one you opened"))
    }
}

/// The pipe of the window that runs as process `pid`.
#[cfg(windows)]
pub fn pipe_name(pid: u32) -> Result<String, String> {
    let sid = crate::mux::os::user_sid_string()?;
    Ok(format!(r"\\.\pipe\bayan-agent-{sid}-{pid}"))
}

/// Open this window's pipe.
#[cfg(windows)]
pub fn serve(proxy: winit::event_loop::EventLoopProxy<crate::UserEvent>) -> Result<(), String> {
    let name = pipe_name(std::process::id())?;
    crate::ctl::serve_pipe(&name, "bayan-agent", move |pid, line, write| {
        let mut response = line.and_then(|line| {
            let pid = pid.ok_or("Windows did not say which program asks")?;
            let (tx, rx) = std::sync::mpsc::channel();
            proxy
                .send_event(crate::UserEvent::Agent { pid, line, tx })
                .map_err(|_| "the window is gone")?;
            rx.recv_timeout(crate::ctl::REPLY_WAIT)
                .map_err(|_| "the window did not answer in time".to_string())
        });
        let response = response
            .as_mut()
            .map_or_else(|e| crate::ctl::error_response(e), std::mem::take);
        write(format!("{response}\n").as_bytes());
    })
}

#[cfg(not(windows))]
pub fn serve(_proxy: winit::event_loop::EventLoopProxy<crate::UserEvent>) -> Result<(), String> {
    Err("this needs a Windows named pipe".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_one_line_of_text_for_one_tab() {
        let ask = |s: &str| parse(s).map(|(_, ask)| ask);
        assert_eq!(
            parse(r#"{"op":"write","token":"k","tab":3,"text":"dir","enter":true}"#).unwrap(),
            (
                "k".into(),
                Ask::Write {
                    tab: 3,
                    text: "dir".into(),
                    enter: true,
                    command: false
                }
            )
        );
        for text in ["a\\rb", "a\\nb", "\\u001b[A", "a\\u2028b", "\\u0003"] {
            let line = format!(r#"{{"op":"write","tab":3,"text":"{text}"}}"#);
            assert!(ask(&line).is_err(), "{text}");
        }
        let long = "x".repeat(MAX_TEXT + 1);
        assert!(ask(&format!(r#"{{"op":"write","tab":3,"text":"{long}"}}"#)).is_err());
        assert!(ask(r#"{"op":"write","text":"dir"}"#).is_err());
        assert!(ask(r#"{"op":"read","tab":-1}"#).is_err());
        assert!(ask(r#"{"op":"focus","tab":1}"#).is_err());
        assert_eq!(
            ask(r#"{"op":"read","tab":1,"lines":999999}"#).unwrap(),
            Ask::Read {
                tab: 1,
                lines: MAX_LINES,
                output: false
            }
        );
    }

    #[test]
    fn an_agents_name_cannot_dress_up() {
        assert_eq!(clean_name("claude-code"), "claude-code");
        assert_eq!(clean_name("a\u{202e}b\x1b]0;x\x07\nc"), "ab0xc");
        assert_eq!(clean_name("\u{200b} "), "MCP");
        assert_eq!(clean_name(&"ن".repeat(100)).chars().count(), MAX_NAME);
    }

    #[test]
    fn a_key_belongs_to_the_process_that_got_it() {
        let mut agents = Agents::default();
        let all = |_| true;
        agents.arrive("k1".into(), 10, "a".into(), 1, all).unwrap();
        agents.arrive("k2".into(), 20, "b".into(), 1, all).unwrap();
        assert!(agents.of("k1", 20).is_none(), "another program's key");
        assert!(agents.of("", 10).is_none());
        assert_eq!(agents.of("k1", 10).unwrap().answer, Answer::Waiting);
        agents.answered("k1", Answer::No);
        agents.answered("k1", Answer::Yes);
        assert_eq!(agents.of("k1", 10).unwrap().answer, Answer::No);
        assert_eq!(agents.of("k2", 20).unwrap().answer, Answer::Waiting);

        // it opened pane 7; every other one is the user's or another agent's
        let agent = agents.of("k2", 20).unwrap();
        agent.panes.push(7);
        assert_eq!(agent.own(7), Ok(7));
        assert!(agent.own(1).is_err());
        assert!(agents.of("k1", 10).unwrap().own(7).is_err());

        // the same process asks again, and one that ended is gone
        agents
            .arrive("k3".into(), 20, "b".into(), 1, |pid| pid != 10)
            .unwrap();
        assert!(agents.of("k2", 20).is_none() && agents.of("k1", 10).is_none());
        for n in 0..MAX_AGENTS as u32 - 1 {
            let key = format!("x{n}");
            agents.arrive(key, 100 + n, "c".into(), 1, all).unwrap();
        }
        assert!(agents.arrive("y".into(), 9, "c".into(), 1, all).is_err());
        agents.forget();
        assert!(agents.of("k3", 20).is_none());
    }

    #[test]
    fn keys_go_by_name() {
        assert_eq!(key_bytes("Ctrl+C", false), Some(vec![3]));
        assert_eq!(key_bytes("up", false), Some(b"\x1b[A".to_vec()));
        assert_eq!(key_bytes("up", true), Some(b"\x1bOA".to_vec()));
        for bad in ["", "ctrl+", "ctrl+shift+c", "ctrl+1", "\x1b[A", "f1"] {
            assert_eq!(key_bytes(bad, false), None, "{bad:?}");
        }
    }

    #[test]
    fn a_long_answer_keeps_its_end() {
        assert_eq!(tail("a\nb", 10), ("a\nb", false));
        assert_eq!(tail("first\nsecond\nthird", 9), ("third", true));
        assert_eq!(tail("مرحبا", 3), ("ا", true));
    }
}
