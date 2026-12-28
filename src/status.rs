//! What a program says it is doing: OSC 7501, the Program Status Protocol
//! (revision 0.4). Claude Code reports `working`, `blocked` when it needs an
//! answer, `done` and `error`, so the tab and the agent cockpit can say which
//! of ten agents is waiting, instead of guessing from a bell.
//!
//! A report is `ESC ] 7501 ; key=value : key=value ... ST` and fully replaces
//! the record its `id` names. The reader thread keeps the records of a pane in
//! a [`Board`]; the window only ever sees the one-line [`Summary`]. All of it
//! is program text: it is checked here, shown inside Bayan's own chrome, and
//! never put in a toast, whose words stay Bayan's.
//!
//! The spec leaves two things to the terminal. When records disagree, the one
//! that needs the user most is shown (the order of [`State`]). A result
//! (`done`, `error`) stays through the prompt that follows its program and
//! goes away at the prompt after that, when the user has moved on.

use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
use base64::Engine;
use std::collections::BTreeMap;

/// The answer to `OSC 7501 ; ?`. Fixed text: a reply that repeated anything a
/// program reported would let output type into the shell.
pub const QUERY_REPLY: &str =
    "\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

const PREFIX: &[u8] = b"\x1b]7501;";
/// Longest sequence, with its opener and terminator.
const MAX_SEQUENCE: usize = 4096;
const MAX_KEY: usize = 16;
const MAX_APP: usize = 32;
const MAX_MSG: usize = 2048;
const MAX_TITLE: usize = 192;
const MAX_ID: usize = 128;
const MAX_ID_SEGMENT: usize = 32;
const MAX_ID_DEPTH: usize = 8;
/// Records one pane keeps. A report for a new one past this is dropped.
const MAX_RECORDS: usize = 256;

/// In the order of what the user should hear about first, least first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum State {
    Idle,
    Done,
    Working,
    Error,
    Blocked,
}

/// What the window shows for a pane.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    pub state: State,
    /// The program's own words, made safe to draw. May be empty.
    pub text: String,
    pub percent: Option<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Record {
    state: State,
    app: Option<String>,
    title: Option<String>,
    msg: Option<String>,
    percent: Option<u8>,
    /// A prompt has started since this result was reported.
    prompt_seen: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Request {
    Query,
    /// Remove the record and everything below it; all of them for the root.
    Clear(String),
    /// The empty id is the root record.
    Set(String, Record),
}

/// The records of one pane.
#[derive(Debug, Default)]
pub struct Board {
    records: BTreeMap<String, Record>,
}

impl Board {
    /// Follow one read, in stream order. `queried` counts the support queries
    /// in it. `Some` when the summary changed.
    pub fn scan(&mut self, data: &[u8], queried: &mut usize) -> Option<Option<Summary>> {
        // Nothing to forget and nothing reported: most reads.
        if self.records.is_empty() && memchr::memmem::find(data, PREFIX).is_none() {
            return None;
        }
        let before = self.summary();
        let mut i = 0;
        while let Some(at) = crate::esc::find_esc(data, i) {
            i = at + 1;
            match data.get(i) {
                // RIS forgets everything
                Some(b'c') => self.records.clear(),
                Some(b']') => {
                    let Some((end, next)) = crate::term::osc_terminated_end(data, at + 2) else {
                        continue;
                    };
                    i = next;
                    let payload = &data[at + 2..end];
                    if payload.starts_with(b"133;A") {
                        self.prompt_started();
                    } else if data[at..].starts_with(PREFIX) && next - at <= MAX_SEQUENCE {
                        match parse(&data[at + PREFIX.len()..end]) {
                            Some(Request::Query) => *queried += 1,
                            Some(request) => self.apply(request),
                            None => {}
                        }
                    }
                }
                _ => {}
            }
        }
        let after = self.summary();
        (after != before).then_some(after)
    }

    fn apply(&mut self, request: Request) {
        match request {
            Request::Query => {}
            Request::Clear(id) if id.is_empty() => self.records.clear(),
            Request::Clear(id) => self.records.retain(|other, _| {
                other
                    .strip_prefix(&id)
                    .is_none_or(|rest| !rest.is_empty() && !rest.starts_with('/'))
            }),
            Request::Set(id, record) => {
                if self.records.len() < MAX_RECORDS || self.records.contains_key(&id) {
                    self.records.insert(id, record);
                }
            }
        }
    }

    /// The program is gone. One that crashed never said it stopped working.
    fn prompt_started(&mut self) {
        self.records.retain(|_, r| {
            let result = matches!(r.state, State::Done | State::Error);
            result && !std::mem::replace(&mut r.prompt_seen, true)
        });
    }

    fn summary(&self) -> Option<Summary> {
        // `max_by_key` keeps the last of equals; reversed, that is the root
        // record, then the first id.
        let (id, record) = self.records.iter().rev().max_by_key(|(_, r)| r.state)?;
        let app = record.app.as_deref().or_else(|| self.inherited_app(id));
        let parts = [app, record.title.as_deref(), record.msg.as_deref()];
        Some(Summary {
            state: record.state,
            text: parts.into_iter().flatten().collect::<Vec<_>>().join(" · "),
            percent: record.percent,
        })
    }

    /// `app` of the nearest record above `id`.
    fn inherited_app(&self, id: &str) -> Option<&str> {
        let mut id = id;
        while !id.is_empty() {
            id = id.rsplit_once('/').map_or("", |(parent, _)| parent);
            if let Some(app) = self.records.get(id).and_then(|r| r.app.as_deref()) {
                return Some(app);
            }
        }
        None
    }
}

/// The cockpit's words for a pane: Bayan's sign and, when the user is needed,
/// Bayan's sentence, then the program's text or else `fallback`. `None` for an
/// idle program, which says no more than its command line does.
pub fn line(summary: &Summary, fallback: &str) -> Option<String> {
    let text = match summary.text.as_str() {
        "" => fallback,
        text => text,
    };
    let said = match summary.state {
        State::Idle => return None,
        State::Working => format!("▶ {text}"),
        State::Done => format!("✓ {text}"),
        State::Error => format!("✗ {text}"),
        State::Blocked => format!("{} · {text}", waiting()),
    };
    Some(said.trim_end_matches([' ', '·']).to_string())
}

/// Also the title of the toast.
pub fn waiting() -> &'static str {
    crate::lang::tr("بانتظارك", "Waiting for you")
}

/// `key=value` pairs joined by `:`. A malformed pair or an unknown key is
/// skipped and the last of a repeated key counts. A report over a limit, with
/// text that does not decode, or with no usable `state` or `id` is dropped.
fn parse(body: &[u8]) -> Option<Request> {
    let body = std::str::from_utf8(body).ok()?;
    if body.trim() == "?" {
        return Some(Request::Query);
    }
    let (mut state, mut id) = (None, Some(""));
    let (mut app, mut title, mut msg, mut percent) = (None, None, None, None);
    for pair in body.split(':') {
        let Some((key, value)) = pair.split_once('=') else {
            continue;
        };
        if key.len() > MAX_KEY {
            return None;
        }
        let well_formed = !value.is_empty()
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.,+/=-".contains(&b));
        match key {
            // Kept as invalid, not skipped: a report for a bad id must not
            // land on the root record.
            "id" if value.len() > MAX_ID => return None,
            "id" => id = (well_formed && valid_id(value)).then_some(value),
            _ if !well_formed => {}
            "state" => state = Some(value),
            "app" if value.len() > MAX_APP => return None,
            "app" => app = Some(value.to_string()),
            "title" => title = Some(decode(value, MAX_TITLE)?),
            "msg" => msg = Some(decode(value, MAX_MSG)?),
            "progress" => percent = value.parse().ok().filter(|p| *p <= 100).or(percent),
            _ => {}
        }
    }
    let id = id?.to_string();
    let state = match state? {
        "idle" => State::Idle,
        "working" => State::Working,
        "blocked" => State::Blocked,
        "done" => State::Done,
        "error" => State::Error,
        "clear" => return Some(Request::Clear(id)),
        _ => return None,
    };
    Some(Request::Set(
        id,
        Record {
            state,
            app,
            title,
            msg,
            percent: percent.filter(|_| matches!(state, State::Working | State::Blocked)),
            prompt_seen: false,
        },
    ))
}

fn valid_id(id: &str) -> bool {
    id.split('/').count() <= MAX_ID_DEPTH
        && id.split('/').all(|segment| {
            (1..=MAX_ID_SEGMENT).contains(&segment.len())
                && segment
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.+-".contains(&b))
        })
}

/// Longest text kept from a `title` or `msg`, in chars: one line of chrome.
const SHOWN_CHARS: usize = 120;

/// Base64 of UTF-8, at most `max` bytes. Control characters refuse the report,
/// as the spec asks; the bidi and invisible ones, which could make the line
/// read as something else, are replaced.
fn decode(value: &str, max: usize) -> Option<String> {
    const BASE64: GeneralPurpose = GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        GeneralPurposeConfig::new().with_decode_padding_mode(DecodePaddingMode::Indifferent),
    );
    let bytes = BASE64.decode(value).ok()?;
    if bytes.len() > max {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    if text.chars().any(char::is_control) {
        return None;
    }
    Some(crate::term::notify_text(text.as_bytes(), SHOWN_CHARS))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn b64(text: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(text)
    }

    fn osc(body: &str) -> String {
        format!("\x1b]7501;{body}\x1b\\")
    }

    fn feed(board: &mut Board, data: &str) -> Option<Option<Summary>> {
        board.scan(data.as_bytes(), &mut 0)
    }

    fn state(board: &Board) -> Option<State> {
        board.summary().map(|s| s.state)
    }

    #[test]
    fn a_report_becomes_one_line() {
        let mut board = Board::default();
        let report = osc(&format!(
            "state=blocked:kind=permission:app=claude:msg={}",
            b64("هل أشغّل الاختبارات؟")
        ));
        let shown = feed(&mut board, &format!("text{report}more")).unwrap();
        assert_eq!(
            shown,
            Some(Summary {
                state: State::Blocked,
                text: "claude · هل أشغّل الاختبارات؟".into(),
                percent: None,
            })
        );
        assert_eq!(feed(&mut board, &report), None, "no change, no event");
        // a report replaces all of its record, and BEL ends one too
        let shown = feed(&mut board, "\x1b]7501;state=working:progress=40\x07").unwrap();
        let shown = shown.unwrap();
        assert_eq!((shown.text.as_str(), shown.percent), ("", Some(40)));
        assert_eq!(feed(&mut board, &osc("state=clear")), Some(None));
    }

    #[test]
    fn the_record_that_needs_the_user_is_the_one_shown() {
        let mut board = Board::default();
        feed(&mut board, &osc("state=working:app=claude"));
        feed(&mut board, &osc("state=done:id=build"));
        assert_eq!(state(&board), Some(State::Working));
        feed(&mut board, &osc("state=blocked:id=build/test"));
        let shown = board.summary().unwrap();
        assert_eq!(shown.state, State::Blocked);
        assert_eq!(shown.text, "claude", "the app comes from the root");
        // clearing takes the children along, and nothing that only looks alike
        feed(&mut board, &osc("state=error:id=builder"));
        feed(&mut board, &osc("state=clear:id=build"));
        let left: Vec<_> = board.records.keys().map(String::as_str).collect();
        assert_eq!(left, ["", "builder"]);
    }

    #[test]
    fn a_prompt_ends_work_and_a_result_outlives_one_prompt() {
        let mut board = Board::default();
        feed(&mut board, &osc("state=working"));
        assert_eq!(feed(&mut board, "\x1b]133;A;k=v\x07"), Some(None));
        feed(&mut board, &osc("state=done"));
        assert_eq!(feed(&mut board, "\x1b]133;A\x07"), None);
        assert_eq!(state(&board), Some(State::Done));
        assert_eq!(feed(&mut board, "\x1b]133;A\x07"), Some(None));
        // order inside one read is the order of the stream
        feed(
            &mut board,
            &format!("\x1b]133;A\x07{}", osc("state=working")),
        );
        assert_eq!(state(&board), Some(State::Working));
        assert_eq!(feed(&mut board, "\x1bc"), Some(None), "RIS");
    }

    #[test]
    fn a_query_is_counted_and_changes_nothing() {
        let mut board = Board::default();
        let mut queried = 0;
        assert_eq!(board.scan(b"\x1b]7501;?\x1b\\\x1b[c", &mut queried), None);
        assert_eq!(queried, 1);
    }

    #[test]
    fn bad_reports_are_dropped_whole() {
        let long = "a".repeat(MAX_APP + 1);
        for body in [
            "state=sleeping".to_string(),
            "app=claude".into(),
            "state=working:state=nope".into(),
            "state=working:id=a//b".into(),
            "state=working:id=a b".into(),
            format!("state=working:id={}", ["a"; MAX_ID_DEPTH + 1].join("/")),
            format!("state=working:id={}", "a".repeat(MAX_ID_SEGMENT + 1)),
            format!("state=working:app={long}"),
            format!("state=working:{long}=1"),
            "state=working:msg=a".into(),
            format!("state=working:msg={}", b64("a\x1b[31m")),
            format!("state=working:msg={}", b64("two\nlines")),
            format!("state=working:title={}", b64(&"a".repeat(MAX_TITLE + 1))),
            format!("state=working:x={}", "a".repeat(MAX_SEQUENCE)),
        ] {
            let mut board = Board::default();
            assert_eq!(feed(&mut board, &osc(&body)), None, "{body}");
            assert!(board.records.is_empty(), "{body}");
        }
    }

    #[test]
    fn odd_pairs_are_skipped_and_the_rest_counts() {
        let mut board = Board::default();
        let body = "junk:state=nope:x=1:msg=%%%:progress=200:kind=later:state=working:progress=7";
        let shown = feed(&mut board, &osc(body)).unwrap().unwrap();
        assert_eq!(shown.state, State::Working);
        assert_eq!((shown.text.as_str(), shown.percent), ("", Some(7)));
        // progress means nothing on a finished record
        feed(&mut board, &osc("state=done:progress=7"));
        assert_eq!(board.summary().unwrap().percent, None);
    }

    #[test]
    fn invisible_and_bidi_characters_do_not_reach_the_window() {
        let mut board = Board::default();
        let msg = b64("ok\u{202e}gpj.exe\u{200b}x");
        let shown = feed(&mut board, &osc(&format!("state=blocked:msg={msg}")));
        assert_eq!(shown.unwrap().unwrap().text, "ok gpj.exe x");
    }

    #[test]
    fn a_flood_of_ids_is_bounded() {
        let mut board = Board::default();
        for i in 0..MAX_RECORDS + 50 {
            feed(&mut board, &osc(&format!("state=done:id=n{i}")));
        }
        assert_eq!(board.records.len(), MAX_RECORDS);
        feed(&mut board, &osc("state=blocked:id=n0"));
        assert_eq!(state(&board), Some(State::Blocked), "a known one updates");
    }

    #[test]
    fn the_cockpit_line_says_who_is_needed() {
        let line = |state, text: &str| {
            let summary = Summary {
                state,
                text: text.into(),
                percent: None,
            };
            super::line(&summary, "claude --resume")
        };
        crate::lang::set(crate::lang::Lang::En);
        assert_eq!(
            line(State::Blocked, "claude · Run tests?").unwrap(),
            "Waiting for you · claude · Run tests?"
        );
        assert_eq!(line(State::Working, "").unwrap(), "▶ claude --resume");
        assert_eq!(line(State::Done, "claude").unwrap(), "✓ claude");
        assert_eq!(line(State::Idle, "claude"), None);
        let empty = Summary {
            state: State::Blocked,
            text: String::new(),
            percent: None,
        };
        assert_eq!(super::line(&empty, "").unwrap(), "Waiting for you");
        crate::lang::set(crate::lang::Lang::Ar);
        assert_eq!(line(State::Blocked, "claude").unwrap(), "بانتظارك · claude");
    }

    /// A query is answered with the same words whatever was reported.
    #[test]
    fn the_reply_is_one_valid_sequence() {
        let body = QUERY_REPLY
            .strip_prefix("\x1b]7501;?:")
            .and_then(|r| r.strip_suffix("\x1b\\"))
            .unwrap();
        assert!(body.is_ascii() && !body.contains(char::is_control));
        assert!(QUERY_REPLY.len() < MAX_SEQUENCE);
    }
}
