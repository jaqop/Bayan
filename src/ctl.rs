//! Runtime control API: one JSON request line, one JSON response line,
//! over a per-user named pipe. Opt-in (`control_api` in config.json),
//! never in an elevated window.
//!
//! The pipe carries the mux's security descriptor — one allow ACE for the
//! current user's SID, owner written out — from the same helper, so there
//! is one copy of that rule. The server is synchronous on its own thread:
//! it shuttles the request line to the UI thread as a `UserEvent::Ctl` and
//! writes back the response the app produced. The UI thread never blocks
//! on the pipe, and the pipe thread never touches app state.
//!
//! `send` goes through the ordinary paste guard: risky text raises the
//! confirm card and the response says `pending`, so an API caller cannot
//! type a multi-line payload past the user's approval.

use serde_json::Value;

/// One control request. Shapes are validated here, before anything runs.
#[derive(Debug, PartialEq)]
pub enum Request {
    List,
    Focus {
        tab: usize,
        pane: Option<usize>,
    },
    NewTab {
        cwd: Option<String>,
    },
    ClosePane {
        tab: usize,
        pane: usize,
    },
    Split {
        tab: usize,
        pane: usize,
        vertical: bool,
    },
    Send {
        tab: usize,
        pane: usize,
        text: String,
    },
    /// One remote command on many hosts: a tab per host, each running
    /// `ssh <host> <command>`. The command is an argv element, never typed
    /// into a local shell.
    Batch {
        hosts: Vec<String>,
        command: String,
    },
}

/// Largest request line the server reads; `send` text is capped the same.
pub const MAX_LINE_BYTES: usize = 64 * 1024;
/// Most hosts one batch may open — a typo must not spawn a hundred tabs.
pub const BATCH_MAX_HOSTS: usize = 16;
/// Largest remote command a batch carries.
pub const BATCH_MAX_COMMAND: usize = 4096;

/// Batch validation, pure so the refusals are testable without spawning.
pub fn validate_batch(hosts: &[String], command: &str) -> Result<(), String> {
    if hosts.is_empty() {
        return Err("no hosts".into());
    }
    if hosts.len() > BATCH_MAX_HOSTS {
        return Err(format!("too many hosts (max {BATCH_MAX_HOSTS})"));
    }
    if command.is_empty() || command.len() > BATCH_MAX_COMMAND {
        return Err("the command is empty or too large".into());
    }
    if command.chars().any(|c| c.is_control() && c != '\t') {
        return Err("the command carries control characters".into());
    }
    for host in hosts {
        crate::ssh::target_from_token(host).map_err(|_| format!("bad host {host:?}"))?;
    }
    Ok(())
}

pub fn parse_request(line: &str) -> Result<Request, String> {
    let v: Value = serde_json::from_str(line).map_err(|e| format!("invalid JSON: {e}"))?;
    let op = v
        .get("op")
        .and_then(Value::as_str)
        .ok_or("missing \"op\"")?;
    let idx = |key: &str| -> Result<usize, String> {
        v.get(key)
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .ok_or_else(|| format!("missing or invalid \"{key}\""))
    };
    let opt_idx = |key: &str| -> Result<Option<usize>, String> {
        match v.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(n) => n
                .as_u64()
                .map(|n| Some(n as usize))
                .ok_or_else(|| format!("invalid \"{key}\"")),
        }
    };
    match op {
        "list" => Ok(Request::List),
        "focus" => Ok(Request::Focus {
            tab: idx("tab")?,
            pane: opt_idx("pane")?,
        }),
        "new_tab" => Ok(Request::NewTab {
            cwd: v.get("cwd").and_then(Value::as_str).map(str::to_string),
        }),
        "close_pane" => Ok(Request::ClosePane {
            tab: idx("tab")?,
            pane: idx("pane")?,
        }),
        "split" => Ok(Request::Split {
            tab: idx("tab")?,
            pane: idx("pane")?,
            vertical: v.get("vertical").and_then(Value::as_bool).unwrap_or(false),
        }),
        "send" => {
            let text = v
                .get("text")
                .and_then(Value::as_str)
                .ok_or("missing \"text\"")?;
            if text.len() > MAX_LINE_BYTES {
                return Err("text too large".into());
            }
            Ok(Request::Send {
                tab: idx("tab")?,
                pane: idx("pane")?,
                text: text.to_string(),
            })
        }
        "batch" => {
            let hosts: Vec<String> = v
                .get("hosts")
                .and_then(Value::as_array)
                .ok_or("missing \"hosts\" array")?
                .iter()
                .map(|h| {
                    h.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| "a host is not a string".to_string())
                })
                .collect::<Result<_, _>>()?;
            let command = v
                .get("command")
                .and_then(Value::as_str)
                .ok_or("missing \"command\"")?
                .to_string();
            validate_batch(&hosts, &command)?;
            Ok(Request::Batch { hosts, command })
        }
        other => Err(format!("unknown op \"{other}\"")),
    }
}

/// The error response every failure path writes.
pub fn error_response(message: &str) -> String {
    serde_json::json!({"ok": false, "error": message}).to_string()
}

/// `--ctl`: ask the running window, and say what it answered in one JSON
/// line. A script reads this, so a failure to reach the window is a line of
/// the same shape and `false`, never a dialog.
pub fn ask(line: &str) -> (String, bool) {
    let reply = round_trip(line).unwrap_or_else(|error| error_response(&error));
    let ok = serde_json::from_str::<Value>(&reply)
        .is_ok_and(|v| v.get("ok").and_then(Value::as_bool) == Some(true));
    (reply, ok)
}

/// The per-user pipe name. Tests get a process-suffixed name so they never
/// dial a real user's control server.
#[cfg(windows)]
pub fn pipe_name() -> Result<String, String> {
    let sid = crate::mux::os::user_sid_string()?;
    let name = format!(r"\\.\pipe\bayan-ctl-{sid}");
    #[cfg(test)]
    let name = format!("{name}-test-{}", std::process::id());
    Ok(name)
}

#[cfg(not(windows))]
pub fn pipe_name() -> Result<String, String> {
    Err("the control API dials a Windows named pipe".into())
}

/// Start the control server. A failure to make its pipe is reported at
/// startup.
#[cfg(windows)]
pub fn serve(proxy: winit::event_loop::EventLoopProxy<crate::UserEvent>) -> Result<(), String> {
    serve_pipe(&pipe_name()?, "bayan-ctl", move |_, line, write| {
        let mut response = line.map_or_else(
            |message| error_response(&message),
            |line| {
                let (tx, rx) = std::sync::mpsc::channel();
                if proxy
                    .send_event(crate::UserEvent::Ctl { line, tx })
                    .is_err()
                {
                    return error_response("the window is gone");
                }
                rx.recv_timeout(REPLY_WAIT)
                    .unwrap_or_else(|_| error_response("the window did not answer in time"))
            },
        );
        response.push('\n');
        write(response.as_bytes());
    })
}

/// Serve a one-user pipe for as long as this process runs: one line in, and
/// `answer` writes the line out. The first instance is made here, the rest on
/// a thread. Each connection gets a thread of its own and carries one request,
/// so a client that connects and says nothing keeps nobody else waiting, and
/// is sent away after [`CLIENT_WAIT`]: there are only [`INSTANCES`]. `answer`
/// is told the client's process, if Windows would say.
#[cfg(windows)]
pub fn serve_pipe(
    name: &str,
    thread: &'static str,
    answer: impl Fn(Option<u32>, Result<String, String>, &mut dyn FnMut(&[u8])) + Clone + Send + 'static,
) -> Result<(), String> {
    let name = name.to_string();
    let first = os::own(os::create_pipe(&name, true)?);
    std::thread::Builder::new()
        .name(thread.into())
        .spawn(move || {
            let mut waiting = first;
            loop {
                let client = os::accept(&waiting).then_some(waiting);
                // before the client is served, so the name never goes away
                let mut next = os::create_pipe(&name, false);
                if let Some(client) = client {
                    let answer = answer.clone();
                    // no thread to serve it: the handle closes with the closure
                    let _ = std::thread::Builder::new()
                        .name(format!("{thread}-client"))
                        .spawn(move || os::serve_one(client, &answer));
                }
                // every instance is taken: they end, so there will be room
                let mut pause = std::time::Duration::from_millis(50);
                waiting = loop {
                    match next {
                        Ok(pipe) => break os::own(pipe),
                        Err(_) => std::thread::sleep(pause),
                    }
                    pause = (pause * 2).min(REPLY_WAIT);
                    next = os::create_pipe(&name, false);
                };
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(not(windows))]
pub fn serve_pipe(
    _name: &str,
    _thread: &'static str,
    _answer: impl Fn(Option<u32>, Result<String, String>, &mut dyn FnMut(&[u8]))
        + Clone
        + Send
        + 'static,
) -> Result<(), String> {
    Err("this needs a Windows named pipe".into())
}

#[cfg(not(windows))]
pub fn serve(_proxy: winit::event_loop::EventLoopProxy<crate::UserEvent>) -> Result<(), String> {
    Err("the control API dials a Windows named pipe".into())
}

/// One request/response round trip against the running window's control
/// pipe. The CLI's `--ctl` uses this; the response line is returned verbatim.
#[cfg(windows)]
pub fn round_trip(line: &str) -> Result<String, String> {
    os::round_trip_name(&pipe_name()?, line)
}

#[cfg(not(windows))]
pub fn round_trip(_line: &str) -> Result<String, String> {
    Err("the control API dials a Windows named pipe".into())
}

/// The same to a pipe named by the caller.
#[cfg(windows)]
pub fn round_trip_name(name: &str, line: &str) -> Result<String, String> {
    os::round_trip_name(name, line)
}

/// Is there a pipe of this name?
#[cfg(windows)]
pub fn is_served(name: &str) -> bool {
    os::is_served(name)
}

#[cfg(not(windows))]
pub fn round_trip_name(_name: &str, _line: &str) -> Result<String, String> {
    Err("this needs a Windows named pipe".into())
}

#[cfg(windows)]
pub(crate) const REPLY_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// How many clients at once; a pipe takes no more than 255.
#[cfg(windows)]
const INSTANCES: u32 = if cfg!(test) { 8 } else { 255 };

/// How long a client may take to send its line, and to read each part of the
/// answer.
#[cfg(windows)]
const CLIENT_WAIT: std::time::Duration =
    std::time::Duration::from_millis(if cfg!(test) { 1000 } else { 5000 });

#[cfg(windows)]
mod os {
    use super::{CLIENT_WAIT, INSTANCES, MAX_LINE_BYTES};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
    use std::sync::mpsc::RecvTimeoutError;
    use windows_sys::Win32::Foundation::{
        GetLastError, ERROR_PIPE_CONNECTED, ERROR_SEM_TIMEOUT, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FlushFileBuffers, ReadFile, WriteFile, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, DisconnectNamedPipe, GetNamedPipeClientProcessId, WaitNamedPipeW,
        PIPE_REJECT_REMOTE_CLIENTS,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentThreadId, OpenThread, THREAD_TERMINATE};
    use windows_sys::Win32::System::IO::CancelSynchronousIo;

    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;

    fn wstr(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub(super) fn last_error() -> u32 {
        // SAFETY: GetLastError reads this thread's last-error code only.
        unsafe { GetLastError() }
    }

    /// Wrap a fresh pipe instance for ownership (and for Send: a raw
    /// HANDLE is a pointer, an OwnedHandle is not).
    pub(super) fn own(handle: HANDLE) -> OwnedHandle {
        // SAFETY: the handle is a fresh pipe instance the caller owns.
        unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) }
    }

    /// One synchronous server instance with the shared same-user DACL.
    pub(super) fn create_pipe(name: &str, first: bool) -> Result<HANDLE, String> {
        let mut open = PIPE_ACCESS_DUPLEX;
        if first {
            open |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }
        let mode = PIPE_REJECT_REMOTE_CLIENTS; // byte type, byte mode, blocking
        crate::mux::os::create_secured_pipe(name, open, mode, INSTANCES)
    }

    /// Wait for a client on this instance.
    pub(super) fn accept(pipe: &OwnedHandle) -> bool {
        // SAFETY: a live pipe instance. A null overlapped pointer is the
        // synchronous call this pipe was created for.
        let connected =
            unsafe { ConnectNamedPipe(pipe.as_raw_handle() as HANDLE, std::ptr::null_mut()) };
        connected != 0 || last_error() == ERROR_PIPE_CONNECTED
    }

    /// Run `io`, blocking pipe calls on this thread, and cancel them once
    /// [`CLIENT_WAIT`] is over: they then fail. `Err` when nothing could watch
    /// the time, and `io` did not run.
    fn in_time<T>(io: impl FnOnce() -> T) -> Result<T, String> {
        // SAFETY: opens this thread by its own id; the result is checked.
        let me = unsafe { OpenThread(THREAD_TERMINATE, 0, GetCurrentThreadId()) };
        if me.is_null() {
            return Err(format!("OpenThread failed ({})", last_error()));
        }
        // SAFETY: a fresh handle this function owns.
        let me = unsafe { OwnedHandle::from_raw_handle(me as RawHandle) };
        std::thread::scope(|scope| {
            let (done, ended) = std::sync::mpsc::channel::<()>();
            std::thread::Builder::new()
                .spawn_scoped(scope, move || {
                    let mut wait = CLIENT_WAIT;
                    // again and again: `io` may be between two calls
                    while ended.recv_timeout(wait) == Err(RecvTimeoutError::Timeout) {
                        // SAFETY: a live thread handle; with no call to cancel
                        // this does nothing.
                        unsafe { CancelSynchronousIo(me.as_raw_handle() as HANDLE) };
                        wait = std::time::Duration::from_millis(20);
                    }
                })
                .map_err(|e| e.to_string())?;
            let out = io();
            drop(done);
            Ok(out)
        })
    }

    /// The process at the other end of a connected pipe.
    fn client_process(raw: HANDLE) -> Option<u32> {
        let mut pid = 0u32;
        // SAFETY: `raw` is the live pipe and `pid` a live local.
        (unsafe { GetNamedPipeClientProcessId(raw, &mut pid) } != 0).then_some(pid)
    }

    /// Read one line from a connected client and write what `answer` says.
    /// The handle is consumed: every exit path disconnects and closes it.
    pub(super) fn serve_one(
        owned: OwnedHandle,
        answer: &impl Fn(Option<u32>, Result<String, String>, &mut dyn FnMut(&[u8])),
    ) {
        let raw = owned.as_raw_handle() as HANDLE;
        let line = in_time(|| read_line(raw)).and_then(|line| line);
        answer(client_process(raw), line, &mut |bytes| {
            let _ = in_time(|| write_all(raw, bytes));
        });
        // SAFETY: `raw` is the live pipe; flushing before disconnect is the
        // documented order so the client sees the whole reply.
        let _ = in_time(|| unsafe { FlushFileBuffers(raw) });
        // SAFETY: as above.
        unsafe { DisconnectNamedPipe(raw) };
        // `owned` drops here, closing the instance.
    }

    /// Read until the first newline, bounded. Anything past the cap is an
    /// error, not a truncated request that might parse as a smaller one.
    pub(super) fn read_line(raw: HANDLE) -> Result<String, String> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let mut got = 0u32;
            // SAFETY: `raw` is the live pipe; `chunk` is a local buffer of
            // the size passed; `got` is a live local.
            let ok = unsafe {
                ReadFile(
                    raw,
                    chunk.as_mut_ptr().cast(),
                    chunk.len() as u32,
                    &mut got,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || got == 0 {
                return Err("the client closed before sending a line".into());
            }
            buf.extend_from_slice(&chunk[..got as usize]);
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                buf.truncate(pos);
                return String::from_utf8(buf).map_err(|_| "the request is not UTF-8".into());
            }
            if buf.len() > MAX_LINE_BYTES {
                return Err("the request is too large".into());
            }
        }
    }

    pub(super) fn write_all(raw: HANDLE, bytes: &[u8]) -> Result<(), String> {
        let mut written = 0usize;
        while written < bytes.len() {
            let mut did = 0u32;
            // SAFETY: the pointer addresses `bytes` for the remaining length;
            // `did` is a live local; the pipe is synchronous.
            let ok = unsafe {
                WriteFile(
                    raw,
                    bytes[written..].as_ptr().cast(),
                    (bytes.len() - written) as u32,
                    &mut did,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 || did == 0 {
                return Err(format!("WriteFile failed ({})", last_error()));
            }
            written += did as usize;
        }
        Ok(())
    }

    /// The client end: open the running window's pipe (identification QoS,
    /// so the server cannot impersonate this process).
    pub(super) fn connect(name: &str) -> Result<OwnedHandle, String> {
        let name_w = wstr(name);
        // SAFETY: `name_w` is NUL-terminated and lives for the call.
        unsafe { WaitNamedPipeW(name_w.as_ptr(), 2000) };
        // SAFETY: `name_w` is NUL-terminated. A null security descriptor is
        // this process's own token; the QoS flags are identification-only.
        let handle = unsafe {
            CreateFileW(
                name_w.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL
                    | crate::mux::SECURITY_SQOS_PRESENT
                    | crate::mux::SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            return Err(format!(
                "no Bayan control pipe is listening ({})",
                last_error()
            ));
        }
        // SAFETY: `handle` is a fresh pipe handle this function owns.
        Ok(unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) })
    }

    /// Is there a pipe of this name? One whose instances are all taken counts.
    pub(super) fn is_served(name: &str) -> bool {
        let name_w = wstr(name);
        // SAFETY: `name_w` is NUL-terminated and lives for the call.
        let free = unsafe { WaitNamedPipeW(name_w.as_ptr(), 1) } != 0;
        free || last_error() == ERROR_SEM_TIMEOUT
    }

    /// Write one line, read one reply.
    pub(super) fn round_trip_name(name: &str, line: &str) -> Result<String, String> {
        let owned = connect(name)?;
        // the name can be guessed: another account may have made this pipe
        crate::mux::os::verify_server(&owned, &crate::mux::os::current_user_sid()?)?;
        let raw = owned.as_raw_handle() as HANDLE;
        let mut out = line.as_bytes().to_vec();
        out.push(b'\n');
        write_all(raw, &out)?;
        let reply = read_line(raw)?;
        // `owned` drops here, closing the client handle.
        Ok(reply)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_parse_only_in_their_exact_shape() {
        assert_eq!(parse_request(r#"{"op":"list"}"#).unwrap(), Request::List);
        assert_eq!(
            parse_request(r#"{"op":"focus","tab":1,"pane":2}"#).unwrap(),
            Request::Focus {
                tab: 1,
                pane: Some(2)
            }
        );
        assert_eq!(
            parse_request(r#"{"op":"focus","tab":0}"#).unwrap(),
            Request::Focus { tab: 0, pane: None }
        );
        assert_eq!(
            parse_request(r#"{"op":"new_tab","cwd":"C:\\src"}"#).unwrap(),
            Request::NewTab {
                cwd: Some("C:\\src".into())
            }
        );
        assert_eq!(
            parse_request(r#"{"op":"split","tab":0,"pane":1,"vertical":true}"#).unwrap(),
            Request::Split {
                tab: 0,
                pane: 1,
                vertical: true
            }
        );
        assert_eq!(
            parse_request(r#"{"op":"send","tab":0,"pane":0,"text":"echo hi"}"#).unwrap(),
            Request::Send {
                tab: 0,
                pane: 0,
                text: "echo hi".into()
            }
        );
    }

    #[test]
    fn malformed_and_unknown_requests_are_errors() {
        assert!(parse_request("not json").is_err());
        assert!(parse_request("{}").is_err());
        assert!(parse_request(r#"{"op":"reboot"}"#).is_err());
        assert!(parse_request(r#"{"op":"focus"}"#).is_err());
        assert!(parse_request(r#"{"op":"focus","tab":"one"}"#).is_err());
        assert!(parse_request(r#"{"op":"focus","tab":-1}"#).is_err());
        assert!(parse_request(r#"{"op":"send","tab":0,"pane":0}"#).is_err());
        let big = format!(
            r#"{{"op":"send","tab":0,"pane":0,"text":"{}"}}"#,
            "x".repeat(MAX_LINE_BYTES + 1)
        );
        assert!(parse_request(&big).is_err());
        let err = error_response("bad");
        assert!(err.contains("\"ok\":false"));
        assert!(err.contains("bad"));
    }

    #[test]
    fn batch_requests_are_bounded_and_validated() {
        let ok = parse_request(r#"{"op":"batch","hosts":["a","b"],"command":"uptime"}"#).unwrap();
        assert_eq!(
            ok,
            Request::Batch {
                hosts: vec!["a".into(), "b".into()],
                command: "uptime".into()
            }
        );
        assert!(parse_request(r#"{"op":"batch","hosts":[],"command":"x"}"#).is_err());
        assert!(parse_request(r#"{"op":"batch","hosts":["a"],"command":""}"#).is_err());
        assert!(parse_request(r#"{"op":"batch","hosts":["a"]}"#).is_err());
        assert!(parse_request(r#"{"op":"batch","hosts":"a","command":"x"}"#).is_err());
        assert!(parse_request(r#"{"op":"batch","hosts":["-evil"],"command":"x"}"#).is_err());
        assert!(parse_request(r#"{"op":"batch","hosts":["a"],"command":"x\ny"}"#).is_err());
        let many: Vec<String> = (0..BATCH_MAX_HOSTS + 1).map(|i| format!("h{i}")).collect();
        assert!(validate_batch(&many, "x").is_err());
        assert!(validate_batch(&["a".into()], &"x".repeat(BATCH_MAX_COMMAND + 1)).is_err());
        assert!(validate_batch(&["a".into()], "uptime").is_ok());
    }

    /// The client plumbing against a manual echo server on a test-suffixed
    /// name: one secured instance, one line in, one line out.
    #[cfg(windows)]
    #[test]
    fn a_round_trip_carries_one_line_each_way() {
        use std::os::windows::io::AsRawHandle;
        let name = format!(r"\\.\pipe\bayan-ctl-echo-test-{}", std::process::id());
        let owned = os::own(os::create_pipe(&name, true).expect("the test pipe is created"));
        let server = std::thread::spawn(move || {
            let raw = owned.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
            // SAFETY: synchronous accept on the live instance.
            let ok = unsafe {
                windows_sys::Win32::System::Pipes::ConnectNamedPipe(raw, std::ptr::null_mut())
            };
            assert!(
                ok != 0 || os::last_error() == windows_sys::Win32::Foundation::ERROR_PIPE_CONNECTED
            );
            let line = os::read_line(raw).expect("the client sends a line");
            assert_eq!(line, r#"{"op":"list"}"#);
            os::write_all(raw, b"{\"ok\":true}\n").expect("the reply is written");
            // SAFETY: flush then disconnect, the documented order.
            unsafe {
                windows_sys::Win32::Storage::FileSystem::FlushFileBuffers(raw);
                windows_sys::Win32::System::Pipes::DisconnectNamedPipe(raw);
            }
        });
        let reply = os::round_trip_name(&name, r#"{"op":"list"}"#).expect("the round trip runs");
        assert_eq!(reply, r#"{"ok":true}"#);
        server.join().expect("the echo server finishes");
    }

    #[cfg(windows)]
    #[test]
    fn clients_that_say_or_read_nothing_do_not_end_the_pipe() {
        use std::os::windows::io::AsRawHandle;
        let name = format!(r"\\.\pipe\bayan-ctl-silent-test-{}", std::process::id());
        serve_pipe(&name, "bayan-ctl-test", |_, line, write| {
            if let Ok(line) = line {
                write(line.as_bytes());
                write(b"\n");
            }
        })
        .expect("the pipe is made");
        // one that asks and never reads its answer
        let deaf = os::connect(&name).expect("the first client connects");
        os::write_all(deaf.as_raw_handle() as _, b"x\n").expect("its line is sent");
        // and as many that say nothing as it takes to leave no instance
        let mut silent = Vec::new();
        while silent.len() < 20 {
            match os::connect(&name) {
                Ok(client) => silent.push(client),
                Err(_) => break,
            }
        }
        let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let reply = loop {
            match os::round_trip_name(&name, "still here") {
                Err(_) if std::time::Instant::now() < until => {
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
                reply => break reply,
            }
        };
        assert_eq!(reply.as_deref(), Ok("still here"));
        // both kinds were sent away, and their handles are still open here
        for client in silent.iter().chain([&deaf]) {
            while os::write_all(client.as_raw_handle() as _, b"y").is_ok() {
                assert!(std::time::Instant::now() < until, "a client was kept");
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
}
