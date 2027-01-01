//! Which program listens on which TCP port, and in which tab it runs: what
//! "port already in use" leaves one to find out.
//!
//! Windows' own table is read when the list opens and not before. The library
//! that holds it is loaded then, from System32 only, so it costs an ordinary
//! start nothing. A program in WSL 2 or in a container is seen as the program
//! that passes its port on to Windows, and belongs to no tab.

use crate::process::Process;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listener {
    pub port: u16,
    pub pid: u32,
    pub program: String,
    /// The host to open in a browser.
    pub host: String,
    /// The pane whose shell started it.
    pub pane: Option<u64>,
}

impl Listener {
    pub fn address(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }

    /// The program's name as people know it.
    pub fn name(&self) -> &str {
        let cut = self.program.len().saturating_sub(4);
        match self.program.get(cut..) {
            Some(end) if end.eq_ignore_ascii_case(".exe") => &self.program[..cut],
            _ => &self.program,
        }
    }

    /// Is stopping it on offer? Not for Windows itself, and not for the
    /// programs that hold the ports of every container or distro at once. An
    /// administrator window stops only what its own tabs started.
    pub fn may_stop(&self, elevated: bool) -> bool {
        const SHARED: [&str; 10] = [
            "system",
            "svchost",
            "lsass",
            "services",
            "wininit",
            "spoolsv",
            "wslrelay",
            "wslhost",
            "com.docker.backend",
            "vpnkit",
        ];
        self.pid > 4
            && self.pid != std::process::id()
            && !SHARED.iter().any(|s| self.name().eq_ignore_ascii_case(s))
            && (self.pane.is_some() || !elevated)
    }
}

/// A row of Windows' table.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    /// `None` for an address that this PC also reaches as localhost.
    host: Option<String>,
    port: u16,
    pid: u32,
}

/// `MIB_TCPTABLE_OWNER_PID`: a count, then rows of six numbers.
fn rows_v4(table: &[u32]) -> Vec<Row> {
    let Some((&count, rows)) = table.split_first() else {
        return Vec::new();
    };
    rows.as_chunks::<6>()
        .0
        .iter()
        .take(count as usize)
        .map(|row| {
            // in network order, whatever the processor's own is
            let ip = std::net::Ipv4Addr::from(row[1].to_ne_bytes());
            let here = ip.is_unspecified() || ip == std::net::Ipv4Addr::LOCALHOST;
            Row {
                host: (!here).then(|| ip.to_string()),
                port: port(row[2]),
                pid: row[5],
            }
        })
        .collect()
}

/// `MIB_TCP6TABLE_OWNER_PID`: a count, then rows of fourteen.
fn rows_v6(table: &[u32]) -> Vec<Row> {
    let Some((&count, rows)) = table.split_first() else {
        return Vec::new();
    };
    rows.as_chunks::<14>()
        .0
        .iter()
        .take(count as usize)
        .map(|row| {
            let mut bytes = [0; 16];
            for (to, from) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(&row[..4]) {
                to.copy_from_slice(&from.to_ne_bytes());
            }
            let ip = std::net::Ipv6Addr::from(bytes);
            let here = ip.is_unspecified() || ip.is_loopback();
            Row {
                host: (!here).then(|| format!("[{ip}]")),
                port: port(row[5]),
                pid: row[13],
            }
        })
        .collect()
}

/// The low two bytes, in network order.
fn port(field: u32) -> u16 {
    let [a, b, ..] = field.to_ne_bytes();
    u16::from_be_bytes([a, b])
}

/// One line for a program and a port, those of the tabs first. `shells` is
/// each pane with the process id of its shell.
fn listeners(rows: Vec<Row>, all: &[Process], shells: &[(u64, u32)]) -> Vec<Listener> {
    let mut list: Vec<Listener> = Vec::new();
    for row in rows {
        let same = (list.iter_mut()).find(|l| l.port == row.port && l.pid == row.pid);
        if let Some(known) = same {
            // it listens on localhost too, which is the address to open
            if row.host.is_none() {
                known.host = "localhost".into();
            }
            continue;
        }
        let process = all.iter().find(|p| p.id == row.pid);
        list.push(Listener {
            port: row.port,
            pid: row.pid,
            program: process.map_or_else(|| format!("#{}", row.pid), |p| p.name.clone()),
            host: row.host.unwrap_or_else(|| "localhost".into()),
            pane: pane_of(row.pid, all, shells),
        });
    }
    list.sort_by_key(|l| {
        let tab = shells.iter().position(|&(pane, _)| Some(pane) == l.pane);
        (tab.unwrap_or(usize::MAX), l.port, l.pid)
    });
    list
}

/// The pane whose shell this process descends from.
pub(crate) fn pane_of(pid: u32, all: &[Process], shells: &[(u64, u32)]) -> Option<u64> {
    let mut at = pid;
    // no deeper than this: ids are used again, and could form a ring
    for _ in 0..32 {
        if let Some((pane, _)) = shells.iter().find(|(_, shell)| *shell == at) {
            return Some(*pane);
        }
        at = all.iter().find(|p| p.id == at && p.parent != at)?.parent;
    }
    None
}

pub fn list(shells: &[(u64, u32)]) -> Vec<Listener> {
    let all = crate::process::processes().unwrap_or_default();
    listeners(table(), &all, shells)
}

#[cfg(not(windows))]
fn table() -> Vec<Row> {
    Vec::new()
}

#[cfg(windows)]
fn table() -> Vec<Row> {
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6};
    let mut rows = rows_v4(&read_table(AF_INET.into()).unwrap_or_default());
    rows.extend(rows_v6(&read_table(AF_INET6.into()).unwrap_or_default()));
    rows
}

/// `GetExtendedTcpTable` for the listening ports of one address family.
#[cfg(windows)]
fn read_table(family: u32) -> Option<Vec<u32>> {
    use windows_sys::core::BOOL;
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    type Table =
        unsafe extern "system" fn(*mut core::ffi::c_void, *mut u32, BOOL, u32, i32, u32) -> u32;
    const LISTENERS_WITH_PID: i32 = 3;
    // SAFETY: the name ends with a zero and is looked for in System32 alone.
    // The library is never unloaded, so the function stays valid, and its type
    // is the one the SDK declares.
    let get = unsafe {
        let library = LoadLibraryExW(
            crate::win32::wide("iphlpapi.dll").as_ptr(),
            std::ptr::null_mut(),
            LOAD_LIBRARY_SEARCH_SYSTEM32,
        );
        if library.is_null() {
            return None;
        }
        let found = GetProcAddress(library, c"GetExtendedTcpTable".as_ptr().cast())?;
        std::mem::transmute::<unsafe extern "system" fn() -> isize, Table>(found)
    };
    let mut table = vec![0u32; 4096];
    // a program may open a port between two calls, so the size is asked again
    for _ in 0..4 {
        let mut bytes = (table.len() * 4) as u32;
        // SAFETY: `bytes` is the size of `table`, which the call fills or, when
        // it is too small, leaves alone and reports the size it needs.
        let said = unsafe {
            get(
                table.as_mut_ptr().cast(),
                &mut bytes,
                0,
                family,
                LISTENERS_WITH_PID,
                0,
            )
        };
        match said {
            NO_ERROR => return Some(table),
            ERROR_INSUFFICIENT_BUFFER => table = vec![0; bytes as usize / 4 + 256],
            _ => return None,
        }
    }
    None
}

/// End the program that holds this port, if it still does.
#[cfg(not(windows))]
pub fn stop(_listener: &Listener) -> bool {
    false
}

#[cfg(windows)]
pub fn stop(listener: &Listener) -> bool {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    };
    // SAFETY: the handle is checked, then owned and closed by `process`.
    let process = unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE | PROCESS_SYNCHRONIZE, 0, listener.pid);
        if handle.is_null() {
            return false;
        }
        OwnedHandle::from_raw_handle(handle)
    };
    // The list may be old and the id given to another program since. While the
    // handle is open the id cannot change hands, so this look is the last word.
    let holds = |row: &Row| row.port == listener.port && row.pid == listener.pid;
    let named = |p: &Process| p.id == listener.pid && p.name == listener.program;
    if !table().iter().any(holds)
        || !(crate::process::processes()).is_some_and(|all| all.iter().any(named))
    {
        return false;
    }
    // SAFETY: a live handle opened for both. The wait lets the port close
    // before the list is read again.
    unsafe {
        let ended = TerminateProcess(process.as_raw_handle(), 1) != 0;
        if ended {
            WaitForSingleObject(process.as_raw_handle(), 1000);
        }
        ended
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(id: u32, parent: u32, name: &str) -> Process {
        Process {
            id,
            parent,
            name: name.into(),
        }
    }

    fn net(port: u16) -> u32 {
        let [a, b] = port.to_be_bytes();
        u32::from_ne_bytes([a, b, 0, 0])
    }

    #[test]
    fn both_tables_are_read_by_their_own_row_size() {
        let any = 0;
        let local = u32::from_ne_bytes([127, 0, 0, 1]);
        let lan = u32::from_ne_bytes([192, 168, 1, 5]);
        let mut v4 = vec![3];
        for (ip, p, pid) in [(any, 3000, 10), (local, 8080, 11), (lan, 9000, 12)] {
            v4.extend([2, ip, net(p), 0, 0, pid]);
        }
        // room past the count is not a row
        v4.extend([0; 12]);
        let got = rows_v4(&v4);
        assert_eq!(got.len(), 3);
        assert_eq!((got[0].port, got[0].pid, &got[0].host), (3000, 10, &None));
        assert_eq!((got[1].port, &got[1].host), (8080, &None));
        assert_eq!(got[2].host.as_deref(), Some("192.168.1.5"));

        let mut v6 = vec![1, 0, 0, 0, u32::from_ne_bytes([0, 0, 0, 1]), 0];
        v6.extend([net(5173), 0, 0, 0, 0, 0, 0, 2, 20]);
        let got = rows_v6(&v6);
        assert_eq!((got[0].port, got[0].pid, &got[0].host), (5173, 20, &None));
        assert!(rows_v4(&[]).is_empty() && rows_v6(&[5, 1]).is_empty());
    }

    #[test]
    fn a_server_belongs_to_the_tab_whose_shell_started_it() {
        let all = [
            process(1, 0, "bayan.exe"),
            process(2, 1, "powershell.exe"),
            process(3, 2, "cmd.exe"),
            process(14, 3, "node.exe"),
            process(5, 0, "postgres.exe"),
            // ids used again can point at each other
            process(6, 7, "a.exe"),
            process(7, 6, "b.exe"),
        ];
        let row = |port, pid, host: Option<&str>| Row {
            host: host.map(str::to_string),
            port,
            pid,
        };
        let rows = vec![
            row(445, 4, None),
            row(5432, 5, None),
            row(5173, 14, Some("10.0.0.2")),
            row(5173, 14, None),
            row(6000, 6, None),
        ];
        let list = listeners(rows, &all, &[(70, 99), (71, 2)]);
        assert_eq!(list.len(), 4, "one line for a program and a port: {list:?}");
        assert_eq!((list[0].port, list[0].pane), (5173, Some(71)));
        assert_eq!(list[0].address(), "localhost:5173");
        assert_eq!(list[0].name(), "node");
        assert_eq!((list[1].port, list[1].name()), (445, "#4"));
        assert_eq!((list[2].port, list[2].pane), (5432, None));
        assert_eq!((list[3].port, list[3].pane), (6000, None));
    }

    #[test]
    fn what_others_depend_on_is_not_stopped() {
        let of = |program: &str, pid, pane| Listener {
            port: 80,
            pid,
            program: program.into(),
            host: "localhost".into(),
            pane,
        };
        assert!(of("node.exe", 900, None).may_stop(false));
        assert!(!of("node.exe", 900, None).may_stop(true));
        assert!(of("node.exe", 900, Some(1)).may_stop(true));
        for shared in [
            "System",
            "svchost.exe",
            "WslRelay.exe",
            "com.docker.backend.exe",
        ] {
            assert!(!of(shared, 900, None).may_stop(false), "{shared}");
        }
        assert!(!of("x.exe", 4, None).may_stop(false));
        assert!(!of("bayan.exe", std::process::id(), None).may_stop(false));
    }

    /// The real table, a real port, and a real program that is stopped.
    #[cfg(windows)]
    #[test]
    fn a_port_opened_here_is_listed_with_this_program() {
        let open = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = open.local_addr().unwrap().port();
        let find = || (list(&[(7, std::process::id())]).into_iter()).find(|l| l.port == port);
        let found = find().expect("the port is listed");
        assert_eq!(found.pid, std::process::id());
        assert_eq!(found.pane, Some(7));
        assert!(found.program.to_lowercase().ends_with(".exe"));
        drop(open);
        assert!(find().is_none());
        // the port is free again, so there is nothing to stop
        assert!(!stop(&found));
    }
}
