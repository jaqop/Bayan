//! `bayan --mcp`: the MCP server an agent starts. It holds nothing itself: a
//! tool call becomes one request to the window it runs in (`agent.rs`).
//!
//! MCP is JSON-RPC, one message per line on stdin and stdout. Clients up to
//! 2025-11-25 start with `initialize`; since 2026-07-28 there is no handshake,
//! every request says its version in `_meta`, and `server/discover` tells what
//! the server can do. Both are answered. The window is asked only once a tool
//! is used, so the card never comes up just because the agent started.

use serde_json::{json, Value};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

const MODERN: &str = "2026-07-28";
const LEGACY: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "Opens terminal tabs in the Bayan window this agent runs in, for work \
the user should be able to watch: development servers, long builds, programs that wait for input. \
Each tab is a real terminal and keeps running between calls. Only tabs opened here can be used. \
The first call asks the user for permission in the window. Call close_tab when a tab is no longer \
needed.";

/// How long a call waits for the user to answer the card. Clients give up on
/// a call after a minute.
const CARD_WAIT: Duration = Duration::from_secs(45);
/// A shell that has just started gets this long to show its prompt.
const START_WAIT: Duration = Duration::from_secs(10);
/// A shell that does not mark its prompts: done once it has been this quiet.
const QUIET: Duration = Duration::from_millis(1500);
const LOOK: Duration = Duration::from_millis(100);
const MAX_WAIT: u64 = 50;

const WAITING: &str = "The user has not answered the permission card in the Bayan window yet. \
Ask them to look at it, then call again.";

/// The window, as the tools see it: a request in, its answer or error out.
trait Window: Send + Sync {
    fn ask(&self, request: Value) -> Result<Value, String>;
}

struct Server<W> {
    window: W,
    /// What the client calls itself.
    name: Mutex<String>,
    /// The window's key for this process, once it gave one.
    token: Mutex<Option<String>>,
    card_wait: Duration,
}

/// Serve stdin until the client closes it. Calls run at once, each on its own
/// thread: one tab's long build does not hold up the reading of another.
pub fn serve() {
    use std::io::{BufRead, Write};
    let server = Arc::new(Server::new(Pipe::default(), CARD_WAIT));
    let out = Arc::new(Mutex::new(std::io::stdout()));
    for line in std::io::stdin().lock().split(b'\n') {
        let Ok(line) = line else { break };
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let (server, out) = (Arc::clone(&server), Arc::clone(&out));
        let answer = move || {
            let message = serde_json::from_slice(&line);
            let reply = match message {
                Ok(message) => server.answer(&message),
                Err(_) => Some(failure(&Value::Null, -32700, "parse error")),
            };
            if let Some(reply) = reply {
                let mut out = out.lock().unwrap_or_else(PoisonError::into_inner);
                let _ = writeln!(out, "{reply}").and_then(|()| out.flush());
            }
        };
        if std::thread::Builder::new().spawn(answer).is_err() {
            break;
        }
    }
}

fn failure(id: &Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

impl<W: Window> Server<W> {
    fn new(window: W, card_wait: Duration) -> Self {
        Self {
            window,
            name: Mutex::new("MCP".into()),
            token: Mutex::new(None),
            card_wait,
        }
    }

    /// The answer to one message, `None` for one that wants none.
    fn answer(&self, message: &Value) -> Option<Value> {
        let id = message.get("id")?;
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            return Some(failure(id, -32600, "invalid request"));
        };
        let none = json!({});
        let params = message.get("params").unwrap_or(&none);
        let meta = |key: &str| {
            params
                .get("_meta")?
                .get(format!("io.modelcontextprotocol/{key}"))
        };
        let version = meta("protocolVersion").and_then(Value::as_str);
        let modern = version.is_some() || method == "server/discover";
        if let Some(version) = version.filter(|v| *v != MODERN) {
            return Some(json!({
                "jsonrpc": "2.0", "id": id,
                "error": {
                    "code": -32022, "message": "unsupported protocol version",
                    "data": { "supported": [MODERN], "requested": version },
                },
            }));
        }
        let client = meta("clientInfo").or_else(|| params.get("clientInfo"));
        if let Some(name) = client.and_then(|c| c.get("name")).and_then(Value::as_str) {
            *self.name.lock().unwrap_or_else(PoisonError::into_inner) = name.into();
        }
        let info = json!({ "name": "bayan", "version": env!("CARGO_PKG_VERSION") });
        let mut result = match method {
            "initialize" => {
                let asked = params.get("protocolVersion").and_then(Value::as_str);
                let version = (LEGACY.into_iter())
                    .find(|v| Some(*v) == asked)
                    .unwrap_or(LEGACY[0]);
                json!({
                    "protocolVersion": version,
                    "capabilities": { "tools": {} },
                    "serverInfo": info,
                    "instructions": INSTRUCTIONS,
                })
            }
            "server/discover" => json!({
                "supportedVersions": [MODERN],
                "capabilities": { "tools": {} },
                "instructions": INSTRUCTIONS,
                "ttlMs": 3_600_000,
                "cacheScope": "public",
            }),
            "ping" => json!({}),
            "tools/list" if modern => {
                json!({ "tools": tools(), "ttlMs": 3_600_000, "cacheScope": "public" })
            }
            "tools/list" => json!({ "tools": tools() }),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let arguments = params.get("arguments").unwrap_or(&none);
                let Some(done) = self.call(name, arguments) else {
                    return Some(failure(id, -32602, &format!("unknown tool {name:?}")));
                };
                let (text, failed) = match done {
                    Ok(text) => (text, false),
                    Err(text) => (text, true),
                };
                json!({ "content": [{ "type": "text", "text": text }], "isError": failed })
            }
            _ => return Some(failure(id, -32601, "method not found")),
        };
        if modern {
            result["resultType"] = json!("complete");
            result["_meta"] = json!({ "io.modelcontextprotocol/serverInfo": info });
        }
        Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
    }

    /// Run a tool; `None` if there is none of this name.
    fn call(&self, tool: &str, args: &Value) -> Option<Result<String, String>> {
        let done = match tool {
            "open_tab" => self.open(args),
            "run_command" => self.run(args),
            "send_text" => self.send_text(args),
            "send_key" => self.ask(json!({
                "op": "key", "tab": args["tab"], "key": args["key"],
            })),
            "read_tab" => self.read(args),
            "list_tabs" => self.ask(json!({ "op": "list" })),
            "close_tab" => self.ask(json!({ "op": "close", "tab": args["tab"] })),
            _ => return None,
        };
        Some(done.map(|mut value| {
            if tool == "send_key" || tool == "close_tab" {
                value = json!({});
            }
            words(value)
        }))
    }

    fn open(&self, args: &Value) -> Result<Value, String> {
        // where the agent works, unless it names a folder
        let here = || {
            std::env::current_dir()
                .ok()
                .map(|d| json!(d.to_string_lossy()))
        };
        let asked = args.get("folder").filter(|f| f.is_string()).cloned();
        let named = asked.is_some();
        let folder = asked.or_else(here).unwrap_or(Value::Null);
        let opened = self.ask(json!({ "op": "open", "cwd": folder }));
        match opened {
            // its own folder may be one a tab cannot start in (a network share)
            Err(e) if !named && e.contains("--cwd") => self.ask(json!({ "op": "open" })),
            opened => opened,
        }
    }

    fn run(&self, args: &Value) -> Result<Value, String> {
        let tab = &args["tab"];
        let look = |output: bool, lines: u64| {
            self.ask(json!({ "op": "read", "tab": tab, "lines": lines, "output": output }))
        };
        // a shell that has just started draws its prompt first; one that does
        // not mark it has shown it once the tab is quiet
        let start = Instant::now();
        let (mut quiet, mut seen) = (start, String::new());
        let mut now = look(false, 20)?;
        while now["prompts"] == 0 && now["state"] == "unknown" && start.elapsed() < START_WAIT {
            let text = now["text"].as_str().unwrap_or_default();
            if text != seen {
                (quiet, seen) = (Instant::now(), text.to_string());
            }
            if !seen.is_empty() && quiet.elapsed() >= QUIET {
                break;
            }
            std::thread::sleep(LOOK);
            now = look(false, 20)?;
        }
        // the prompt is back after an answer typed into a program: a moment
        // to be sure that nothing runs
        while now["ahead"] == true && start.elapsed() < START_WAIT {
            std::thread::sleep(LOOK);
            now = look(false, 20)?;
        }
        if now["state"] == "busy" {
            return Err(
                "A command still runs in this tab. Read it, stop it with ctrl+c, or open another tab."
                    .into(),
            );
        }
        let before = self.ask(json!({
            "op": "write", "tab": tab, "text": args["command"], "enter": true, "command": true,
        }))?;
        let end = Instant::now() + wait_of(args, 30);
        let (mut quiet, mut seen) = (Instant::now(), Value::Null);
        loop {
            std::thread::sleep(LOOK);
            let now = look(true, lines_of(args))?;
            let drawn = now["prompts"].as_u64() > before["prompts"].as_u64();
            if now["state"] == "idle" && drawn {
                let mut done = now;
                done["finished"] = json!(true);
                return Ok(done);
            }
            if now["text"] != seen {
                (quiet, seen) = (Instant::now(), now["text"].clone());
            }
            let unmarked = now["prompts"] == 0 && quiet.elapsed() >= QUIET;
            if now["state"] == "ended" || unmarked || Instant::now() >= end {
                let mut so_far = now;
                so_far["finished"] = json!(false);
                return Ok(so_far);
            }
        }
    }

    fn send_text(&self, args: &Value) -> Result<Value, String> {
        let enter = args.get("enter").and_then(Value::as_bool) == Some(true);
        self.ask(json!({
            "op": "write", "tab": args["tab"], "text": args["text"], "enter": enter,
        }))?;
        Ok(json!({}))
    }

    fn read(&self, args: &Value) -> Result<Value, String> {
        let end = Instant::now() + wait_of(args, 0);
        // a shell that has shown nothing yet is not done either
        let starting = |now: &Value| now["state"] == "unknown" && now["text"] == "";
        loop {
            let now = self.ask(json!({
                "op": "read", "tab": args["tab"], "lines": lines_of(args),
            }))?;
            if (now["state"] != "busy" && !starting(&now)) || Instant::now() >= end {
                return Ok(now);
            }
            std::thread::sleep(LOOK);
        }
    }

    /// One request with this process's key. The first one of all waits for
    /// the user, and the others with it.
    fn ask(&self, mut request: Value) -> Result<Value, String> {
        let token = self.token()?;
        request["token"] = json!(token);
        self.window.ask(request).map_err(|error| {
            if error == "unknown" {
                // the setting went off and on again: ask the user afresh
                *self.token.lock().unwrap_or_else(PoisonError::into_inner) = None;
            }
            explain(&error)
        })
    }

    fn token(&self) -> Result<String, String> {
        let mut held = self.token.lock().unwrap_or_else(PoisonError::into_inner);
        let end = Instant::now() + self.card_wait;
        loop {
            let asked = match &*held {
                Some(token) => self
                    .window
                    .ask(json!({ "op": "allowed", "token": token }))
                    .map(|v| (token.clone(), v)),
                None => {
                    let name = self.name.lock().unwrap_or_else(PoisonError::into_inner);
                    let hello = json!({ "op": "hello", "name": *name });
                    self.window.ask(hello).and_then(|v| {
                        let token = v["token"].as_str().ok_or("no key")?.to_string();
                        Ok((token, json!({ "answer": "waiting" })))
                    })
                }
            };
            match asked {
                Ok((token, v)) if v["answer"] == "yes" => return Ok(token),
                Ok((_, v)) if v["answer"] == "no" => return Err(
                    "The user did not allow this agent to open tabs in Bayan. Do not ask again."
                        .into(),
                ),
                Ok((token, _)) => *held = Some(token),
                Err(e) if e == "unknown" => *held = None,
                // another card or a list is open: the user is in the middle of it
                Err(e) if e == "busy" => {}
                Err(e) => return Err(explain(&e)),
            }
            if Instant::now() >= end {
                return Err(WAITING.into());
            }
            std::thread::sleep(LOOK * 2);
        }
    }
}

fn wait_of(args: &Value, usual: u64) -> Duration {
    let asked = args.get("wait_seconds").and_then(Value::as_u64);
    Duration::from_secs(asked.unwrap_or(usual).min(MAX_WAIT))
}

fn lines_of(args: &Value) -> u64 {
    args.get("lines").and_then(Value::as_u64).unwrap_or(200)
}

/// The window's short errors, as an agent can act on them.
fn explain(error: &str) -> String {
    match error {
        "off" => "Bayan does not let agents open tabs. The user can turn it on in Bayan's \
                  settings, \"Agents open their own tabs\"; it is never on in an administrator \
                  window."
            .into(),
        "outside" => "This agent was not started from a tab of this Bayan window.".into(),
        "closed" => "This tab was closed.".into(),
        "unknown" => "Bayan asks the user for permission again. Call once more.".into(),
        "busy" => WAITING.into(),
        other => other.into(),
    }
}

/// An answer as text: what a pane shows as it is, under a line of facts.
fn words(mut value: Value) -> String {
    let Some(fields) = value.as_object_mut() else {
        return value.to_string();
    };
    for inner in ["ok", "prompts", "ahead"] {
        fields.remove(inner);
    }
    if let Some(tabs) = fields.get_mut("tabs").and_then(Value::as_array_mut) {
        for tab in tabs.iter_mut().filter_map(Value::as_object_mut) {
            tab.remove("prompts");
            tab.remove("ahead");
        }
    }
    fields.retain(|key, v| !v.is_null() && !(key == "cut" && *v == false));
    let Some(text) = fields.remove("text") else {
        return if fields.is_empty() {
            "done".into()
        } else {
            value.to_string()
        };
    };
    format!("{value}\n{}", text.as_str().unwrap_or_default())
}

fn tools() -> Value {
    let tab = json!({ "type": "integer", "description": "The number open_tab gave." });
    let wait = |usual: u64| {
        json!({
            "type": "integer", "minimum": 0, "maximum": MAX_WAIT,
            "description": format!("How long to wait for the command to end. Default {usual}."),
        })
    };
    let lines = json!({
        "type": "integer", "minimum": 1, "maximum": crate::agent::MAX_LINES,
        "description": "At most this many lines, the last ones. Default 200.",
    });
    let tool = |name: &str, about: &str, properties: Value, required: &[&str], hints: Value| {
        json!({
            "name": name,
            "description": about,
            "inputSchema": {
                "type": "object", "properties": properties, "required": required,
                "additionalProperties": false,
            },
            "annotations": hints,
        })
    };
    let (looks, acts) = (
        json!({ "readOnlyHint": true, "openWorldHint": false }),
        json!({ "readOnlyHint": false }),
    );
    json!([
        tool(
            "open_tab",
            "Open a new terminal tab with the user's shell, behind the one they are in. \
             Returns its number.",
            json!({ "folder": {
                "type": "string",
                "description": "A local folder to start in. Default: the folder this agent works in.",
            } }),
            &[],
            acts.clone(),
        ),
        tool(
            "run_command",
            "Type a command in a tab, press Enter and wait for it to end. Returns what it printed \
             and, where the shell tells it, the exit code. With \"finished\": false it still runs: \
             go on with read_tab. Use wait_seconds 0 for a server.",
            json!({
                "tab": tab,
                "command": { "type": "string", "description": "One line." },
                "wait_seconds": wait(30),
                "lines": lines,
            }),
            &["tab", "command"],
            acts.clone(),
        ),
        tool(
            "read_tab",
            "Read the last lines of a tab as the user sees them, and whether a command still runs.",
            json!({ "tab": tab, "lines": lines, "wait_seconds": wait(0) }),
            &["tab"],
            looks.clone(),
        ),
        tool(
            "send_text",
            "Type text into the program that runs in a tab, for example to answer its question.",
            json!({
                "tab": tab,
                "text": { "type": "string", "description": "One line." },
                "enter": { "type": "boolean", "description": "Press Enter after it. Default false." },
            }),
            &["tab", "text"],
            acts.clone(),
        ),
        tool(
            "send_key",
            "Press a key in a tab: enter, tab, shift+tab, escape, space, backspace, delete, up, \
             down, left, right, home, end, pageup, pagedown, or ctrl+a to ctrl+z.",
            json!({ "tab": tab, "key": { "type": "string" } }),
            &["tab", "key"],
            acts.clone(),
        ),
        tool(
            "list_tabs",
            "List the tabs this agent opened that are still there.",
            json!({}),
            &[],
            looks,
        ),
        tool(
            "close_tab",
            "Close a tab this agent opened, and end what runs in it.",
            json!({ "tab": tab }),
            &["tab"],
            acts,
        ),
    ])
}

/// The window this process runs in, looked for at the first request.
#[derive(Default)]
struct Pipe {
    #[cfg(windows)]
    found: Mutex<Option<String>>,
}

#[cfg(not(windows))]
impl Window for Pipe {
    fn ask(&self, _request: Value) -> Result<Value, String> {
        Err("this needs Windows".into())
    }
}

#[cfg(windows)]
impl Window for Pipe {
    fn ask(&self, request: Value) -> Result<Value, String> {
        let pipe = self.find()?;
        let reply = crate::ctl::round_trip_name(&pipe, &request.to_string())?;
        let reply: Value = serde_json::from_str(&reply).map_err(|e| e.to_string())?;
        if reply["ok"] == true {
            return Ok(reply);
        }
        Err(reply["error"].as_str().unwrap_or("no answer").into())
    }
}

#[cfg(windows)]
impl Pipe {
    /// The nearest ancestor that serves the pipe.
    fn find(&self) -> Result<String, String> {
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(pipe) = &*found {
            return Ok(pipe.clone());
        }
        let all = crate::process::processes().ok_or("Windows did not list the programs")?;
        let above = ancestors(std::process::id(), &all);
        for process in &above {
            let pipe = crate::agent::pipe_name(process.id)?;
            if crate::ctl::is_served(&pipe) {
                *found = Some(pipe.clone());
                return Ok(pipe);
            }
        }
        let bayan = (above.iter()).any(|p| p.name.eq_ignore_ascii_case("bayan.exe"));
        Err(if bayan { "off" } else { "outside" }.into())
    }
}

/// The programs above `pid`, the nearest first.
#[cfg(any(windows, test))]
fn ancestors(pid: u32, all: &[crate::process::Process]) -> Vec<&crate::process::Process> {
    let of = |id: u32| all.iter().find(|p| p.id == id);
    let mut above: Vec<&crate::process::Process> = Vec::new();
    let mut at = of(pid);
    while let Some(parent) = at.and_then(|p| of(p.parent)) {
        // ids are used again, and could form a ring
        if parent.id == pid || above.iter().any(|p| p.id == parent.id) {
            break;
        }
        above.push(parent);
        at = Some(parent);
    }
    above
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A window that answers by rule and remembers what it was asked.
    struct Fake<F>(F, Mutex<Vec<Value>>);

    impl<F: Fn(&Value, usize) -> Result<Value, String> + Send + Sync> Window for Fake<F> {
        fn ask(&self, request: Value) -> Result<Value, String> {
            let mut asked = self.1.lock().unwrap();
            asked.push(request.clone());
            let of_this_kind = asked.iter().filter(|r| r["op"] == request["op"]).count();
            (self.0)(&request, of_this_kind)
        }
    }

    fn server<F>(answer: F) -> Server<Fake<F>>
    where
        F: Fn(&Value, usize) -> Result<Value, String> + Send + Sync,
    {
        Server::new(
            Fake(answer, Mutex::new(Vec::new())),
            Duration::from_millis(300),
        )
    }

    /// Let in at the second look at the card.
    fn letting_in(request: &Value, nth: usize) -> Option<Result<Value, String>> {
        match request["op"].as_str()? {
            "hello" => Some(Ok(json!({ "token": "k" }))),
            "allowed" if nth == 1 => Some(Ok(json!({ "answer": "waiting" }))),
            "allowed" => Some(Ok(json!({ "answer": "yes" }))),
            _ => None,
        }
    }

    fn call(tool: &str, arguments: Value) -> Value {
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        })
    }

    fn said(reply: &Value) -> (&str, bool) {
        let result = &reply["result"];
        let text = result["content"][0]["text"].as_str().unwrap();
        (text, result["isError"] == true)
    }

    #[test]
    fn a_client_of_either_era_is_answered() {
        let s = server(|_, _| Err("the window was asked".into()));
        let hello = json!({
            "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {},
                "clientInfo": { "name": "claude-code", "version": "2" },
            },
        });
        let reply = s.answer(&hello).unwrap();
        assert_eq!(reply["result"]["protocolVersion"], "2025-06-18");
        assert!(reply["result"].get("resultType").is_none());
        assert_eq!(*s.name.lock().unwrap(), "claude-code");
        let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
        assert_eq!(s.answer(&note), None);
        let list = json!({ "jsonrpc": "2.0", "id": "a", "method": "tools/list" });
        let reply = s.answer(&list).unwrap();
        assert_eq!(reply["id"], "a");
        assert_eq!(reply["result"]["tools"].as_array().unwrap().len(), 7);

        let modern = |method: &str, version: &str| {
            json!({ "jsonrpc": "2.0", "id": 2, "method": method, "params": { "_meta": {
                "io.modelcontextprotocol/protocolVersion": version,
                "io.modelcontextprotocol/clientInfo": { "name": "other", "version": "1" },
            } } })
        };
        let reply = s.answer(&modern("server/discover", MODERN)).unwrap();
        assert_eq!(reply["result"]["supportedVersions"], json!([MODERN]));
        assert_eq!(reply["result"]["resultType"], "complete");
        let reply = s.answer(&modern("tools/list", MODERN)).unwrap();
        assert_eq!(reply["result"]["cacheScope"], "public");
        assert_eq!(*s.name.lock().unwrap(), "other");
        let reply = s.answer(&modern("tools/list", "2030-01-01")).unwrap();
        assert_eq!(reply["error"]["code"], -32022);

        let odd = json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/list" });
        assert_eq!(s.answer(&odd).unwrap()["error"]["code"], -32601);
        let reply = s.answer(&call("format_disk", json!({}))).unwrap();
        assert_eq!(reply["error"]["code"], -32602);
        assert!(s.window.1.lock().unwrap().is_empty(), "no card yet");
    }

    #[test]
    fn a_command_waits_for_its_prompt() {
        let s = server(|request, nth| {
            letting_in(request, nth).unwrap_or_else(|| {
                Ok(match (request["op"].as_str().unwrap(), nth) {
                    ("write", _) => json!({ "state": "idle", "prompts": 1 }),
                    // an answer typed before, the prompt, the command running,
                    // then the next prompt
                    (_, 1) => json!({ "state": "busy", "ahead": true, "prompts": 1 }),
                    (_, 2) => json!({ "state": "idle", "prompts": 1, "text": "C:\\>" }),
                    (_, 3) => json!({ "state": "busy", "prompts": 1, "text": "C:\\>x" }),
                    _ if request["output"] == true => {
                        json!({ "state": "idle", "prompts": 2, "exit": 3, "text": "a\nb" })
                    }
                    _ => json!({ "state": "idle", "prompts": 2, "text": "all" }),
                })
            })
        });
        let reply = s.answer(&call("run_command", json!({ "tab": 4, "command": "x" })));
        let reply = reply.unwrap();
        let (text, failed) = said(&reply);
        assert!(!failed);
        let (facts, printed) = text.split_once('\n').unwrap();
        let facts: Value = serde_json::from_str(facts).unwrap();
        assert_eq!(
            facts,
            json!({ "state": "idle", "exit": 3, "finished": true })
        );
        assert_eq!(printed, "a\nb");
        let asked = s.window.1.lock().unwrap();
        let typed = asked.iter().find(|r| r["op"] == "write").unwrap();
        assert_eq!(
            *typed,
            json!({
                "op": "write", "tab": 4, "text": "x", "enter": true, "command": true,
                "token": "k",
            })
        );
        assert_eq!(asked.iter().filter(|r| r["op"] == "hello").count(), 1);
    }

    #[test]
    fn a_running_command_is_not_typed_over() {
        let s = server(|request, nth| {
            letting_in(request, nth)
                .unwrap_or_else(|| Ok(json!({ "state": "busy", "prompts": 1, "text": "" })))
        });
        let reply = s.answer(&call("run_command", json!({ "tab": 4, "command": "x" })));
        assert!(said(&reply.unwrap()).1);
        let asked = s.window.1.lock().unwrap();
        assert!(asked.iter().all(|r| r["op"] != "write"));
    }

    #[test]
    fn nothing_is_asked_of_the_window_before_the_yes() {
        let (answer, open) = (Mutex::new("waiting"), AtomicUsize::new(0));
        let s = server(|request, _| match request["op"].as_str().unwrap() {
            "hello" => Ok(json!({ "token": "k" })),
            "allowed" => Ok(json!({ "answer": *answer.lock().unwrap() })),
            _ => {
                open.fetch_add(1, Ordering::Relaxed);
                Ok(json!({ "tab": 5 }))
            }
        });
        let ask = || s.answer(&call("open_tab", json!({}))).unwrap();
        assert_eq!(said(&ask()), (WAITING, true));
        *answer.lock().unwrap() = "no";
        assert!(said(&ask()).0.contains("did not allow"));
        assert_eq!(open.load(Ordering::Relaxed), 0);
        *answer.lock().unwrap() = "yes";
        assert_eq!(said(&ask()), (r#"{"tab":5}"#, false));
        // one card for all three
        let asked = s.window.1.lock().unwrap();
        assert_eq!(asked.iter().filter(|r| r["op"] == "hello").count(), 1);
    }

    #[test]
    fn the_window_is_looked_for_upwards() {
        let process = |id, parent, name: &str| crate::process::Process {
            id,
            parent,
            name: name.into(),
        };
        let all = [
            process(1, 0, "explorer.exe"),
            process(2, 1, "bayan.exe"),
            process(3, 2, "cmd.exe"),
            process(4, 3, "node.exe"),
            process(5, 4, "bayan.exe"),
            process(8, 9, "a.exe"),
            process(9, 8, "b.exe"),
        ];
        let ids = |pid| -> Vec<u32> { ancestors(pid, &all).iter().map(|p| p.id).collect() };
        assert_eq!(ids(5), [4, 3, 2, 1]);
        assert_eq!(ids(8), [9], "a ring ends");
        assert_eq!(ids(77), [0u32; 0]);
    }
}
