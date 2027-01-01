//! Bounded background process probes shared by shell and theme discovery.
use std::io::Read;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, TryRecvError};
use std::time::{Duration, Instant};

const MAX_PROBE_OUTPUT_BYTES: usize = 1024 * 1024;

/// A listing of a big folder on a server: about 100 bytes a file.
const MAX_FED_OUTPUT_BYTES: usize = 32 * 1024 * 1024;

/// Every exit path reaps the direct child. Closing the job then terminates
/// descendants too, including those still holding a copy of stdout.
struct Probe {
    child: Child,
    _job: Option<JobGuard>,
}

impl Drop for Probe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A bounded `Command::output()`: one deadline, at most 1 MiB of stdout,
/// and on Windows a job assigned before the first instruction executes.
/// A probe that cannot be contained is skipped, not run without a bound.
pub(crate) fn run_with_timeout(cmd: Command, limit: Duration) -> Option<Output> {
    let room = MAX_PROBE_OUTPUT_BYTES;
    run_bounded(cmd, None, limit, room, &|| Some(Duration::ZERO))
}

/// The same bounds, for a program that may print up to `room` bytes.
pub(crate) fn run_with_room(cmd: Command, limit: Duration, room: usize) -> Option<Output> {
    run_bounded(cmd, None, limit, room, &|| Some(Duration::ZERO))
}

/// The same bounds but for more room, and the child is fed `stdin_bytes` (the pipe closes
/// after the write, so the child sees EOF) and stderr is captured too:
/// sftp batch mode reads its commands from stdin and fails on stderr.
/// `paused` is time that does not count, because the user was being asked
/// something; `None` ends the run.
pub(crate) fn run_with_stdin(
    cmd: Command,
    stdin_bytes: Vec<u8>,
    limit: Duration,
    paused: &dyn Fn() -> Option<Duration>,
) -> Option<Output> {
    run_bounded(cmd, Some(stdin_bytes), limit, MAX_FED_OUTPUT_BYTES, paused)
}

fn run_bounded(
    mut cmd: Command,
    stdin_bytes: Option<Vec<u8>>,
    limit: Duration,
    room: usize,
    paused: &dyn Fn() -> Option<Duration>,
) -> Option<Output> {
    let started = Instant::now();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0004 | 0x0800_0000); // suspended, no console
    }
    let child = cmd
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    let mut probe = Probe { child, _job: None };
    #[cfg(windows)]
    {
        probe._job = Some(tie_to_job(&probe.child)?);
        if !resume_process(&probe.child) {
            return None;
        }
    }
    if let Some(bytes) = stdin_bytes {
        let mut stdin = probe.child.stdin.take()?;
        // A separate writer: a child that never reads stdin must not be
        // able to stall the deadline loop on a full pipe.
        std::thread::Builder::new()
            .name("bayan-probe-stdin".into())
            .spawn(move || {
                use std::io::Write;
                let _ = stdin.write_all(&bytes);
                // dropping stdin closes the pipe: the batch sees EOF
            })
            .ok()?;
    }
    let stdout = probe.child.stdout.take()?;
    let stderr = probe.child.stderr.take()?;
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    spawn_reader("bayan-probe-output", stdout, room, out_tx)?;
    spawn_reader("bayan-probe-error", stderr, room, err_tx)?;
    let mut output = None;
    let mut errout = None;
    let status = loop {
        if output.is_none() {
            match out_rx.try_recv() {
                Ok(Ok(bytes)) => output = Some(bytes),
                Ok(Err(_)) | Err(TryRecvError::Disconnected) => return None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if errout.is_none() {
            match err_rx.try_recv() {
                Ok(Ok(bytes)) => errout = Some(bytes),
                Ok(Err(_)) | Err(TryRecvError::Disconnected) => return None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if paused().is_none_or(|extra| started.elapsed() >= limit + extra) {
            return None;
        }
        match probe.child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(15)),
            Err(_) => return None,
        }
    };
    let limit = limit + paused()?;
    let stdout = collect_pipe(output, out_rx, limit, started)?;
    let stderr = collect_pipe(errout, err_rx, limit, started)?;
    Some(Output {
        status,
        stdout,
        stderr,
    })
}

/// One drained pipe: at most `room` bytes, then an error the caller turns into a
/// skipped probe. The reader owns the pipe, so a killed child's inherited
/// handles cannot keep it open past the deadline.
fn spawn_reader(
    name: &str,
    pipe: impl Read + Send + 'static,
    room: usize,
    tx: mpsc::Sender<Result<Vec<u8>, std::io::Error>>,
) -> Option<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let mut bytes = Vec::new();
            let result = pipe
                .take((room + 1) as u64)
                .read_to_end(&mut bytes)
                .and_then(|_| {
                    if bytes.len() > room {
                        Err(std::io::Error::other("too much output"))
                    } else {
                        Ok(bytes)
                    }
                });
            let _ = tx.send(result);
        })
        .ok()
        .map(|_| ())
}

fn collect_pipe(
    done: Option<Vec<u8>>,
    rx: mpsc::Receiver<Result<Vec<u8>, std::io::Error>>,
    limit: Duration,
    started: Instant,
) -> Option<Vec<u8>> {
    match done {
        Some(bytes) => Some(bytes),
        None => Some(
            rx.recv_timeout(limit.saturating_sub(started.elapsed()))
                .ok()?
                .ok()?,
        ),
    }
}

/// A long-lived contained child: suspended, assigned to a kill-on-close
/// job, then resumed. The caller keeps the returned guard NEXT TO the
/// child — dropping it ends the whole tree, so a port forward never
/// outlives the window. A child that cannot be contained is not run.
pub(crate) fn spawn_contained(mut cmd: Command) -> Option<(Child, Option<JobGuard>)> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0000_0004 | 0x0800_0000); // suspended, no console
    }
    #[cfg(windows)]
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    #[cfg(not(windows))]
    let child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    #[cfg(windows)]
    {
        let job = tie_to_job(&child)?;
        if !resume_process(&child) {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        Some((child, Some(job)))
    }
    #[cfg(not(windows))]
    {
        Some((child, None))
    }
}

/// A job that kills the process and anything it spawned when the handle
/// closes. Absent off Windows, and best-effort if the job cannot be made.
/// Called while the process is still suspended, so the job owns it before
/// the first instruction runs.
pub(crate) fn tie_to_job(_child: &std::process::Child) -> Option<JobGuard> {
    #[cfg(windows)]
    {
        use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
            SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        };
        // SAFETY: CreateJobObjectW returns a handle this function either
        // closes or wraps in OwnedHandle. AssignProcessToJobObject borrows
        // the process handle owned by `Child`. The information pointer is a
        // local struct that outlives SetInformationJobObject.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of_val(&info) as u32,
            ) == 0
            {
                let _ = CloseHandle(job);
                return None;
            }
            if AssignProcessToJobObject(job, _child.as_raw_handle()) == 0 {
                let _ = CloseHandle(job);
                return None;
            }
            Some(JobGuard(OwnedHandle::from_raw_handle(job)))
        }
    }
    #[cfg(not(windows))]
    {
        let _ = _child;
        None
    }
}

/// Std closes the primary thread when CREATE_SUSPENDED is set and does not
/// resume it. Resume the whole process after the job assignment.
#[cfg(windows)]
pub(crate) fn resume_process(child: &std::process::Child) -> bool {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtResumeProcess(process: windows_sys::Win32::Foundation::HANDLE) -> i32;
    }
    // SAFETY: the handle is the live process from Command::spawn.
    unsafe { NtResumeProcess(child.as_raw_handle()) >= 0 }
}

#[cfg(windows)]
pub(crate) struct JobGuard(std::os::windows::io::OwnedHandle);
#[cfg(not(windows))]
pub(crate) struct JobGuard;

#[cfg(windows)]
impl Drop for JobGuard {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        // The field is the owned job handle. Dropping it after this function
        // closes the handle, and that close kills the process tree.
        let _ = self.0.as_raw_handle();
    }
}

/// Does something run in the cmd with this id? Its prompt on the screen does
/// not tell: a program, or a server behind an ssh, can print the same one.
#[cfg(windows)]
pub(crate) fn cmd_is_busy(cmd: u32) -> bool {
    processes().is_none_or(|all| busy(cmd, &all, has_window))
}

/// There is no cmd to ask about.
#[cfg(not(windows))]
pub(crate) fn cmd_is_busy(_cmd: u32) -> bool {
    false
}

pub(crate) struct Process {
    pub id: u32,
    pub parent: u32,
    pub name: String,
}

/// cmd waits for what it started, except for a program with a window. A cmd
/// started in it has a prompt of its own.
fn busy(cmd: u32, all: &[Process], has_window: impl Fn(u32) -> bool) -> bool {
    let mut at = cmd;
    // no deeper than this: ids are used again, and could form a ring
    for _ in 0..8 {
        let mut inside = (all.iter()).filter(|p| p.parent == at && p.id != at && !has_window(p.id));
        match (inside.next(), inside.next()) {
            (None, _) => return false,
            (Some(one), None) if one.name.eq_ignore_ascii_case("cmd.exe") => at = one.id,
            _ => return true,
        }
    }
    true
}

/// Every process on the PC, or `None` when Windows would not say.
#[cfg(not(windows))]
pub(crate) fn processes() -> Option<Vec<Process>> {
    None
}

#[cfg(windows)]
pub(crate) fn processes() -> Option<Vec<Process>> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    // SAFETY: the snapshot is checked and owned, and closes when it drops. The
    // entry is plain data and says its own size, as the calls require.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snapshot == INVALID_HANDLE_VALUE {
            return None;
        }
        let snapshot = OwnedHandle::from_raw_handle(snapshot);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut all = Vec::new();
        let mut more = Process32FirstW(snapshot.as_raw_handle(), &mut entry) != 0;
        while more {
            let name = &entry.szExeFile;
            let end = name.iter().position(|&c| c == 0).unwrap_or(name.len());
            all.push(Process {
                id: entry.th32ProcessID,
                parent: entry.th32ParentProcessID,
                name: String::from_utf16_lossy(&name[..end]),
            });
            more = Process32NextW(snapshot.as_raw_handle(), &mut entry) != 0;
        }
        (!all.is_empty()).then_some(all)
    }
}

/// Is the program built for windows, not for a console? False when it cannot
/// be asked.
#[cfg(windows)]
fn has_window(id: u32) -> bool {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows_sys::Win32::UI::Shell::{SHGetFileInfoW, SHGFI_EXETYPE};
    let mut path = [0u16; 1024];
    // SAFETY: the process handle is checked and owned. `len` is the size of
    // `path`, and the call ends what it writes with a zero. For the kind of a
    // program SHGetFileInfoW takes no structure.
    let kind = unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        if process.is_null() {
            return false;
        }
        let process = OwnedHandle::from_raw_handle(process);
        let mut len = path.len() as u32;
        if QueryFullProcessImageNameW(process.as_raw_handle(), 0, path.as_mut_ptr(), &mut len) == 0
        {
            return false;
        }
        SHGetFileInfoW(path.as_ptr(), 0, std::ptr::null_mut(), 0, SHGFI_EXETYPE)
    };
    // the high word is the Windows version a windowed program asks for, and 0
    // for a console program
    kind >> 16 & 0xffff != 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmd_is_idle_when_nothing_it_waits_for_runs_in_it() {
        let process = |id, parent, name: &str| Process {
            id,
            parent,
            name: name.into(),
        };
        let all = [
            process(1, 0, "bayan.exe"),
            process(2, 1, "cmd.exe"),
            process(3, 1, "cmd.exe"),
            process(4, 3, "ssh.exe"),
            process(5, 1, "cmd.exe"),
            process(6, 5, "cmd.exe"),
            process(7, 1, "cmd.exe"),
            process(8, 7, "cmd.exe"),
            process(9, 8, "ssh.exe"),
            process(10, 1, "cmd.exe"),
            process(11, 10, "notepad.exe"),
            process(12, 12, "cmd.exe"),
            process(13, 14, "cmd.exe"),
            process(14, 13, "cmd.exe"),
        ];
        let busy = |id| busy(id, &all, |id| id == 11);
        assert!(!busy(2), "nothing in it");
        assert!(busy(3), "an ssh");
        assert!(!busy(5), "a cmd in it, idle");
        assert!(busy(7), "a cmd in it that runs an ssh");
        assert!(!busy(10), "a program with a window");
        assert!(!busy(12));
        assert!(busy(13), "a ring ends");
    }

    /// The one it starts is seen as its child. A release build of this test
    /// program is one with a window, as Bayan is.
    #[cfg(windows)]
    #[test]
    fn the_process_list_has_a_child_and_its_kind() {
        use std::os::windows::process::CommandExt;
        let me = std::process::id();
        assert_eq!(has_window(me), !cfg!(debug_assertions));
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/c", "pause"]).creation_flags(0x0800_0000);
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let all = processes().unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let found = all.iter().find(|p| p.id == child.id()).unwrap();
        assert_eq!(found.parent, me);
        assert!(found.name.eq_ignore_ascii_case("cmd.exe"), "{}", found.name);
    }
    #[cfg(windows)]
    use std::process::Command;
    #[cfg(windows)]
    use std::time::Duration;

    /// TYPE writes the file verbatim without a PowerShell/.NET startup
    /// competing with the probe's deadline on a busy CI worker.
    #[cfg(windows)]
    fn output_fixture(bytes: usize) -> Option<std::process::Output> {
        use std::os::windows::process::CommandExt;
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("bayan-output-{}-{stamp}.bin", std::process::id()));
        std::fs::write(&path, vec![0; bytes]).expect("write output fixture");
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/s", "/c"])
            .raw_arg("type \"%BAYAN_PROBE_FIXTURE%\" & exit /b 7")
            .env("BAYAN_PROBE_FIXTURE", &path);
        let output = run_with_timeout(cmd, Duration::from_secs(5));
        std::fs::remove_file(path).expect("remove output fixture");
        output
    }

    #[cfg(windows)]
    #[test]
    fn probe_preserves_the_output_limit_and_the_child_exit_status() {
        let output = output_fixture(MAX_PROBE_OUTPUT_BYTES).expect("bounded output is allowed");
        assert_eq!(output.stdout.len(), MAX_PROBE_OUTPUT_BYTES);
        assert!(output.stdout.iter().all(|&byte| byte == 0));
        assert_eq!(output.status.code(), Some(7));
    }

    #[cfg(windows)]
    #[test]
    fn probe_rejects_output_larger_than_one_mebibyte() {
        assert!(output_fixture(MAX_PROBE_OUTPUT_BYTES + 1).is_none());
    }

    /// A contained child resumes and runs to its own exit; the guard is
    /// the caller's to keep (its drop is what kills a lingering tree).
    #[cfg(windows)]
    #[test]
    fn a_contained_child_runs_and_exits_normally() {
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/s", "/c", "exit /b 3"]);
        let (mut child, _job) = spawn_contained(cmd).expect("the child is contained");
        let status = child.wait().expect("the child exits");
        assert_eq!(status.code(), Some(3));
    }

    /// findstr reads stdin until EOF and exits; a stdin pipe that never
    /// closed would hang it into the deadline. Its match goes to stderr
    /// here, so both new paths are exercised in one run.
    #[cfg(windows)]
    #[test]
    fn probe_stdin_reaches_the_child_and_stderr_is_captured() {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("cmd.exe");
        cmd.args(["/d", "/s", "/c"]).raw_arg("findstr hello >&2");
        let output = run_with_stdin(
            cmd,
            b"hello\nworld\n".to_vec(),
            Duration::from_secs(5),
            &|| Some(Duration::ZERO),
        )
        .expect("findstr runs bounded");
        assert!(output.status.success());
        assert!(output.stdout.is_empty());
        assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "hello");
    }

    #[cfg(windows)]
    #[test]
    fn probe_deadline_terminates_a_grandchild_that_keeps_stdout_open() {
        const FIXTURE_PID: &str = "BAYAN_TEST_PROBE_CHILD_PID";
        // Re-enter only this test in a fresh process. Its child inherits the
        // actual stdout pipe; no PowerShell startup competes with the deadline.
        if let Some(path) = std::env::var_os(FIXTURE_PID) {
            #[expect(
                clippy::zombie_processes,
                reason = "this Windows fixture must exit before its child; the probe job owns cleanup"
            )]
            let child = Command::new("cmd.exe")
                .args(["/c", "ping", "-n", "30", "127.0.0.1"])
                .spawn()
                .expect("spawn the fixture child");
            std::fs::write(path, child.id().to_string()).expect("record the fixture child");
            return;
        }
        use windows_sys::Win32::Foundation::{
            CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0,
        };
        use windows_sys::Win32::System::Threading::{
            OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
            PROCESS_TERMINATE,
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("bayan-probe-{}-{stamp}.pid", std::process::id()));
        let mut cmd = Command::new(std::env::current_exe().expect("test executable"));
        cmd.args([
            "--exact",
            "process::tests::probe_deadline_terminates_a_grandchild_that_keeps_stdout_open",
            "--nocapture",
        ])
        .env(FIXTURE_PID, &path);
        let started = std::time::Instant::now();
        let result = run_with_timeout(cmd, Duration::from_secs(3));
        let pid: u32 = std::fs::read_to_string(&path)
            .expect("the parent must launch and record its child")
            .parse()
            .unwrap();
        let _ = std::fs::remove_file(&path);
        // SAFETY: this PID is our fixture's process. OpenProcess owns the
        // returned handle; it is closed, and a failing test kills its fixture.
        let dead = unsafe {
            let handle = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | 0x0010_0000,
                0,
                pid,
            );
            if handle.is_null() {
                assert_eq!(GetLastError(), ERROR_INVALID_PARAMETER);
                true
            } else {
                let exited = WaitForSingleObject(handle, 2000) == WAIT_OBJECT_0;
                if !exited {
                    let _ = TerminateProcess(handle, 1);
                }
                let _ = CloseHandle(handle);
                exited
            }
        };
        assert!(result.is_none(), "the inherited pipe must hit the deadline");
        assert!(dead, "the timed-out probe left its child process running");
        assert!(started.elapsed() < Duration::from_secs(7));
    }
}
