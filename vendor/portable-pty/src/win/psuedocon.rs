use super::conpty_resolve::{self, ConptyLoader, SystemLoader};
use super::conpty_bundle;
use super::WinChild;
use crate::cmdbuilder::CommandBuilder;
use crate::win::procthreadattr::ProcThreadAttributeList;
use anyhow::{bail, ensure, Error};
use filedescriptor::{FileDescriptor, OwnedHandle};
use lazy_static::lazy_static;
use std::ffi::OsString;
use std::io::Error as IoError;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::sync::{Arc, Mutex};
use std::{mem, ptr};
use winapi::shared::minwindef::DWORD;
use winapi::shared::winerror::{HRESULT, S_OK};
use winapi::um::handleapi::*;
use winapi::um::processthreadsapi::*;
use winapi::um::synchapi::WaitForSingleObject;
use winapi::um::winbase::{
    CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, INFINITE, STARTF_USESTDHANDLES,
    STARTUPINFOEXW,
};
use winapi::um::wincon::COORD;
use winapi::um::winnt::HANDLE;

pub type HPCON = HANDLE;

pub const PSUEDOCONSOLE_INHERIT_CURSOR: DWORD = 0x1;
pub const PSEUDOCONSOLE_RESIZE_QUIRK: DWORD = 0x2;
pub const PSEUDOCONSOLE_WIN32_INPUT_MODE: DWORD = 0x4;
#[allow(dead_code)]
pub const PSEUDOCONSOLE_PASSTHROUGH_MODE: DWORD = 0x8;

// The upstream struct came from the `shared_library!` macro, whose `open`
// is `LoadLibraryW` of whatever path it is given — including the bare name
// `conpty.dll`. The field names stay so the call sites below are unchanged.
// `_module` holds the kernel32 `HMODULE` so the load is not `FreeLibrary`'d.
#[allow(non_snake_case)]
struct ConPtyFuncs {
    CreatePseudoConsole:
        unsafe extern "system" fn(COORD, HANDLE, HANDLE, DWORD, *mut HPCON) -> HRESULT,
    ResizePseudoConsole: unsafe extern "system" fn(HPCON, COORD) -> HRESULT,
    ClosePseudoConsole: unsafe extern "system" fn(HPCON),
    /// Windows 11 24H2 and the bundled host. `None` before that.
    ReleasePseudoConsole: Option<unsafe extern "system" fn(HPCON) -> HRESULT>,
    _module: usize,
    _verified_pair: Option<conpty_bundle::VerifiedPair>,
}

fn load_conpty() -> ConPtyFuncs {
    // kernel32 only, via LoadLibraryExW(..., LOAD_LIBRARY_SEARCH_SYSTEM32).
    // Do not probe conpty.dll. A sideload was how a DLL next to bayan.exe,
    // in the CWD, or on PATH became the ConPTY host.
    let resolved = conpty_resolve::resolve_conpty(&SystemLoader).unwrap_or_else(|err| {
        panic!(
            "this system does not support conpty. Windows 10 October 2018 or newer is required: {}",
            err
        )
    });
    unsafe {
        ConPtyFuncs {
            CreatePseudoConsole: mem::transmute(resolved.create_pseudo_console),
            ResizePseudoConsole: mem::transmute(resolved.resize_pseudo_console),
            ClosePseudoConsole: mem::transmute(resolved.close_pseudo_console),
            ReleasePseudoConsole: resolved.release_pseudo_console.map(|f| mem::transmute(f)),
            _module: resolved.module as usize,
            _verified_pair: None,
        }
    }
}

fn load_bundled() -> Option<ConPtyFuncs> {
    let pair = conpty_bundle::verify_pair(&std::env::current_exe().ok()?, conpty_bundle::running_elevated())?;
    let module = SystemLoader.load_library_ex(pair.paths[0].to_str()?, 0x0000_0900).ok()?;
    let create = SystemLoader.get_proc_address(module, "CreatePseudoConsole");
    let resize = SystemLoader.get_proc_address(module, "ResizePseudoConsole");
    let close = SystemLoader.get_proc_address(module, "ClosePseudoConsole");
    let (Ok(create), Ok(resize), Ok(close)) = (create, resize, close) else {
        // SAFETY: no export was called; release the module we just opened.
        unsafe { FreeLibrary(module as _) };
        return None;
    };
    let release = SystemLoader.get_proc_address(module, "ReleasePseudoConsole").ok();
    // SAFETY: these exports have the same documented ABI as kernel32's.
    Some(unsafe { ConPtyFuncs {
        CreatePseudoConsole: mem::transmute(create),
        ResizePseudoConsole: mem::transmute(resize),
        ClosePseudoConsole: mem::transmute(close),
        ReleasePseudoConsole: release.map(|f| mem::transmute(f)),
        _module: module as usize,
        _verified_pair: Some(pair),
    } })
}

#[link(name = "kernel32")]
extern "system" { fn FreeLibrary(module: *mut std::ffi::c_void) -> i32; }

lazy_static! {
    static ref CONPTY: ConPtyFuncs = load_conpty();
    static ref BUNDLED_CONPTY: Option<ConPtyFuncs> = load_bundled();
}

/// Set once a pseudoconsole has been created on the pinned 1.22+ host.
/// Inbox sessions leave it false; primary DA reads it before advertising Sixel.
static PASSTHROUGH_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn passthrough_active() -> bool {
    PASSTHROUGH_ACTIVE.load(std::sync::atomic::Ordering::Acquire)
}

pub struct PsuedoCon {
    con: HPCON,
    api: &'static ConPtyFuncs,
    open: Arc<Open>,
}

unsafe impl Send for PsuedoCon {}
unsafe impl Sync for PsuedoCon {}

/// Whether the pseudoconsole is still open. The waiter of
/// `end_with_its_programs` may close it before `PsuedoCon` is dropped, and a
/// closed handle must be neither closed again nor resized.
struct Open(Mutex<bool>);

impl Open {
    fn lock(&self) -> std::sync::MutexGuard<'_, bool> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn close(&self, api: &ConPtyFuncs, con: HPCON) {
        // Only the flag is guarded: on Windows 10 the call below waits until
        // the output pipe is drained, and a resize must not wait with it.
        if !mem::replace(&mut *self.lock(), false) {
            return;
        }
        // SAFETY: the flag was true, so this is the only close of `con`.
        unsafe { (api.ClosePseudoConsole)(con) };
    }
}

impl Drop for PsuedoCon {
    fn drop(&mut self) {
        self.open.close(self.api, self.con);
    }
}

impl PsuedoCon {
    pub fn new(size: COORD, input: FileDescriptor, output: FileDescriptor) -> Result<Self, Error> {
        // Microsoft's 1.22+ rewrite passes VT through by default. Bit 0x8
        // now means grapheme width, not the historical passthrough option.
        if let Some(api) = BUNDLED_CONPTY.as_ref() {
            if let Ok(con) = Self::open(api, size, &input, &output, PSUEDOCONSOLE_INHERIT_CURSOR) {
                log::info!("conpty: pinned Microsoft host active");
                PASSTHROUGH_ACTIVE.store(true, std::sync::atomic::Ordering::Release);
                return Ok(con);
            }
        }
        Self::open(&CONPTY, size, &input, &output,
            PSUEDOCONSOLE_INHERIT_CURSOR | PSEUDOCONSOLE_RESIZE_QUIRK | PSEUDOCONSOLE_WIN32_INPUT_MODE)
    }

    fn open(api: &'static ConPtyFuncs, size: COORD, input: &FileDescriptor, output: &FileDescriptor, flags: DWORD) -> Result<Self, Error> {
        let mut con: HPCON = INVALID_HANDLE_VALUE;
        // SAFETY: live pipe handles and output pointer, matched ConPTY ABI.
        let result = unsafe { (api.CreatePseudoConsole)(size, input.as_raw_handle() as _, output.as_raw_handle() as _, flags, &mut con) };
        ensure!(result == S_OK, "failed to create pseudo console: HRESULT {}", result);
        Ok(Self { con, api, open: Arc::new(Open(Mutex::new(true))) })
    }

    pub fn resize(&self, size: COORD) -> Result<(), Error> {
        let open = self.open.lock();
        if !*open {
            return Ok(()); // its program ended; there is nothing to resize
        }
        let result = unsafe { (self.api.ResizePseudoConsole)(self.con, size) };
        ensure!(
            result == S_OK,
            "failed to resize console to {}x{}: HRESULT: {}",
            size.X,
            size.Y,
            result
        );
        Ok(())
    }

    pub fn spawn_command(&self, cmd: CommandBuilder) -> anyhow::Result<WinChild> {
        let mut si: STARTUPINFOEXW = unsafe { mem::zeroed() };
        si.StartupInfo.cb = mem::size_of::<STARTUPINFOEXW>() as u32;
        // Explicitly set the stdio handles as invalid handles otherwise
        // we can end up with a weird state where the spawned process can
        // inherit the explicitly redirected output handles from its parent.
        // For example, when daemonizing wezterm-mux-server, the stdio handles
        // are redirected to a log file and the spawned process would end up
        // writing its output there instead of to the pty we just created.
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        si.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        si.StartupInfo.hStdError = INVALID_HANDLE_VALUE;

        let mut attrs = ProcThreadAttributeList::with_capacity(1)?;
        attrs.set_pty(self.con)?;
        si.lpAttributeList = attrs.as_mut_ptr();

        let mut pi: PROCESS_INFORMATION = unsafe { mem::zeroed() };

        let (mut exe, mut cmdline) = cmd.cmdline()?;
        let cmd_os = OsString::from_wide(&cmdline);

        let cwd = cmd.current_directory();

        let res = unsafe {
            CreateProcessW(
                exe.as_mut_slice().as_mut_ptr(),
                cmdline.as_mut_slice().as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT,
                cmd.environment_block().as_mut_slice().as_mut_ptr() as *mut _,
                cwd.as_ref()
                    .map(|c| c.as_slice().as_ptr())
                    .unwrap_or(ptr::null()),
                &mut si.StartupInfo,
                &mut pi,
            )
        };
        if res == 0 {
            let err = IoError::last_os_error();
            let msg = format!(
                "CreateProcessW `{:?}` in cwd `{:?}` failed: {}",
                cmd_os,
                cwd.as_ref().map(|c| OsString::from_wide(c)),
                err
            );
            log::error!("{}", msg);
            // The caller shows this next to the command it asked for.
            bail!("{}", err);
        }

        // Make sure we close out the thread handle so we don't leak it;
        // we do this simply by making it owned
        let _main_thread = unsafe { OwnedHandle::from_raw_handle(pi.hThread as _) };
        let proc = unsafe { OwnedHandle::from_raw_handle(pi.hProcess as _) };

        self.end_with_its_programs(&proc);
        Ok(WinChild {
            proc: Mutex::new(proc),
        })
    }

    /// Let the output pipe end when the last program in the console does.
    /// The pseudoconsole counts as a client of its own console, so without
    /// this the pipe stays open after the shell is gone and its reader is
    /// never told. `ReleasePseudoConsole` drops that count; where Windows
    /// does not have it, a thread closes the console once `proc` ends.
    fn end_with_its_programs(&self, proc: &OwnedHandle) {
        if let Some(release) = self.api.ReleasePseudoConsole {
            // SAFETY: `con` is open and has its first client. It still has
            // to be closed after this, which `Drop` does.
            if unsafe { release(self.con) } == S_OK {
                return;
            }
        }
        let Ok(proc) = proc.try_clone() else { return };
        let (open, api, con) = (Arc::clone(&self.open), self.api, self.con as usize);
        let _ = std::thread::Builder::new().name("conpty-exit".into()).spawn(move || {
            // SAFETY: `proc` is a process handle this thread owns.
            unsafe { WaitForSingleObject(proc.as_raw_handle() as _, INFINITE) };
            open.close(api, con as HPCON);
        });
    }
}
