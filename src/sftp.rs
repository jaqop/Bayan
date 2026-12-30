//! SFTP file browser: System32's `sftp.exe` in batch mode, one bounded
//! background run per operation.
//!
//! The trust rule is the SSH tab's: `GetSystemDirectoryW()\OpenSSH\sftp.exe`
//! only — never PATH, the app dir, or an environment variable. A password or
//! an unknown host key is asked about on a card (`askpass.rs`). Remote names are
//! server-controlled input: they are quoted for the batch parser and
//! sanitized before any local file is named after them.

use std::path::{Path, PathBuf};

use crate::ssh::{self, SshError};

/// One entry of a remote directory listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub size: u64,
}

/// What one batch run was asked to do, so the reply lands on the right
/// state even if the user navigated while it ran.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    /// `pwd` + `ls -la`: the listing and the remote cwd.
    List,
    /// Download one remote name to this local path.
    Get { name: String, to: PathBuf },
    /// Upload one local file under this name.
    Put(String),
}

impl Op {
    /// A listing that takes this long is a dead server. A transfer takes as
    /// long as the file is large: the keep-alive options end one whose server
    /// went away, and closing the window ends any.
    pub fn limit(&self) -> std::time::Duration {
        std::time::Duration::from_secs(match self {
            Self::List => 30,
            Self::Get { .. } | Self::Put(_) => 7 * 24 * 60 * 60,
        })
    }
}

/// Added to a download until it is complete, so half a file never carries
/// the name of a whole one.
const PARTIAL: &str = ".part";

/// Where a download is written while it runs.
pub fn partial_path(to: &Path) -> PathBuf {
    let mut name = to.as_os_str().to_owned();
    name.push(PARTIAL);
    PathBuf::from(name)
}

/// Give a finished download its name. A file that took the name while the
/// transfer ran keeps it, and the download gets the next free one: the name
/// it got is the answer.
pub fn finish_download(partial: &Path, to: &Path) -> std::io::Result<PathBuf> {
    let name = to.file_name().unwrap_or_default().to_string_lossy();
    let mut to = to.to_path_buf();
    loop {
        match move_new(partial, &to) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let free = free_name(&name, |n| to.with_file_name(n).symlink_metadata().is_ok());
                // taken, and yet not there to be seen
                if to.ends_with(&free) {
                    return Err(e);
                }
                to.set_file_name(free);
            }
            done => return done.map(|()| to),
        }
    }
}

/// Rename, but never over a file that is there; `fs::rename` replaces it.
#[cfg(windows)]
fn move_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |path: &Path| -> Vec<u16> { path.as_os_str().encode_wide().chain([0]).collect() };
    let (from, to) = (wide(from), wide(to));
    // SAFETY: both buffers are NUL-terminated wide paths and live for the call.
    let moved = unsafe {
        windows_sys::Win32::Storage::FileSystem::MoveFileExW(from.as_ptr(), to.as_ptr(), 0)
    };
    if moved == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(windows))]
fn move_new(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::hard_link(from, to)?;
    std::fs::remove_file(from)
}

/// `name`, or `name (1).ext`, `name (2).ext`… — the first one `taken` does
/// not know, so a transfer never replaces a file that is already there.
pub fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    (1u32..)
        .map(|n| format!("{stem} ({n}){ext}"))
        .find(|candidate| !taken(candidate))
        .unwrap_or_else(|| name.to_string())
}

/// `system_dir\OpenSSH\sftp.exe`, by the `resolve_openssh` rule: an
/// absolute system directory and a real file, nothing else.
pub fn resolve_sftp(system_dir: Option<&Path>, is_file: impl Fn(&Path) -> bool) -> Option<PathBuf> {
    let dir = system_dir.filter(|d| d.is_absolute())?;
    let exe = dir.join("OpenSSH").join("sftp.exe");
    is_file(&exe).then_some(exe)
}

/// Argv for one batch run, program not included. `-b -` reads the commands
/// from stdin (no temp file, no DACL to get wrong). `-b` also turns questions
/// off, and the first value of an option wins, so `BatchMode` stands before
/// it: `no` when `asks`, for the card to answer them. Host and identity validation is
/// `build_ssh_args`' — one rule, not a second copy.
pub fn build_sftp_args(
    token: &str,
    identity: Option<&Path>,
    asks: bool,
) -> Result<Vec<String>, SshError> {
    let mut target = ssh::target_from_token(token)?;
    target.identity = identity.map(Path::to_path_buf);
    let port = target.port.take();
    let mut args = vec![
        "-o".to_string(),
        ssh::batch_mode(asks).to_string(),
        "-b".to_string(),
        "-".to_string(),
        "-o".to_string(),
        // behind a jump host this also counts the time at that host's card
        format!("ConnectTimeout={}", if asks { 600 } else { 15 }),
        "-o".to_string(),
        "ServerAliveInterval=15".to_string(),
        "-o".to_string(),
        "ServerAliveCountMax=4".to_string(),
    ];
    // ssh's `-p` means something else here and takes no value: the port after
    // it would be read as the host
    if let Some(port) = port {
        args.extend(["-P".to_string(), port.to_string()]);
    }
    args.extend(ssh::build_ssh_args(&target)?);
    Ok(args)
}

/// A name as the list shows it, kept apart from the size after it: an Arabic
/// name would otherwise pull the size into itself. Characters that steer
/// direction are the server's to choose, so they are shown as a mark instead.
pub fn shown_name(name: &str) -> String {
    let steers = |c: char| matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    let name = name.replace(steers, "\u{fffd}");
    format!("\u{2068}{name}\u{2069}")
}

/// Quote one name for an sftp batch command: double quotes, and a double
/// quote inside them as `"'"'"`. Not as `\"`: Windows' sftp.exe takes that
/// backslash for a path separator. A name carrying control characters cannot
/// be quoted safely and is refused, not stripped into a different name.
pub fn quote_path(name: &str) -> Option<String> {
    if name.is_empty() || name.chars().any(|c| c.is_control()) {
        return None;
    }
    let mut out = String::from("\"");
    for c in name.chars() {
        match c {
            '"' => out.push_str(r#""'"'""#),
            '\\' => out.push_str(r"\\"),
            c => out.push(c),
        }
    }
    out.push('"');
    Some(out)
}

/// Whether `name` is one name in a folder and not a path: a server lists
/// what it likes, and a step out of the folder is never one file of it.
fn is_one_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.chars().any(|c| c.is_control() || c == '/')
}

/// The local file name for a remote one. The server chose it, so a path is
/// refused; what Linux allows in a name and Windows does not (`:`, `"`, `*`,
/// a final dot, a device name) is replaced, not refused.
pub fn safe_local_name(name: &str) -> Option<String> {
    if !is_one_name(name) {
        return None;
    }
    let mut safe: String = name
        .chars()
        .map(|c| match c {
            '\\' | ':' | '"' | '*' | '?' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect();
    // Windows drops these from the end, and the name becomes another one
    if safe.ends_with(['.', ' ']) {
        safe.push('_');
    }
    // Device names are devices even with an extension ("nul.txt"), so a
    // server must not aim a download at one.
    let base = safe.split('.').next().unwrap_or_default().trim_end();
    let base = base.to_uppercase();
    let numbered = ["COM", "LPT"].iter().any(|port| {
        base.strip_prefix(port)
            .is_some_and(|n| n.chars().count() == 1 && n.contains(PORT_DIGITS))
    });
    if numbered
        || matches!(
            base.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
    {
        safe.insert(0, '_');
    }
    Some(safe)
}

/// Windows reads the superscript digits in `COM¹` as digits too.
const PORT_DIGITS: [char; 12] = ['1', '2', '3', '4', '5', '6', '7', '8', '9', '¹', '²', '³'];

/// Every batch is a new login, which starts in the login directory: go back
/// to the one on screen first. `cwd` is empty before the first listing.
fn enter(cwd: &str) -> Option<String> {
    if cwd.is_empty() {
        return Some(String::new());
    }
    Some(format!("cd {}\n", quote_path(cwd)?))
}

/// The batch that lists a directory: `cwd`, then optionally a step from it
/// (a folder name or `..`), then `pwd` + `ls -la`.
pub fn list_batch(cwd: &str, step: Option<&str>) -> Option<String> {
    let mut batch = enter(cwd)?;
    if let Some(step) = step {
        batch.push_str(&format!("cd {}\n", quote_path(step)?));
    }
    batch.push_str("pwd\nls -la\n");
    Some(batch)
}

/// The batch that downloads `remote`, a name in `cwd`, to the local path
/// `to`. The caller builds `to` from `safe_local_name`, never from a path
/// the server chose.
pub fn get_batch(cwd: &str, remote: &str, to: &Path) -> Option<String> {
    if !is_one_name(remote) {
        return None;
    }
    Some(format!(
        "{}get {} {}\n",
        enter(cwd)?,
        quote_path(remote)?,
        quote_local(to)?
    ))
}

/// The batch that uploads `local` into `cwd` as `name`.
pub fn put_batch(cwd: &str, local: &Path, name: &str) -> Option<String> {
    if !is_one_name(name) {
        return None;
    }
    Some(format!(
        "{}put {} {}\n",
        enter(cwd)?,
        quote_local(local)?,
        quote_path(name)?
    ))
}

/// A local path for the batch. sftp takes `/` on Windows, and a `\` there
/// is its escape character.
fn quote_local(path: &Path) -> Option<String> {
    quote_path(&path.to_str()?.replace('\\', "/"))
}

/// Why a batch failed: the last line of stderr, else the first of its output
/// that is not an echoed command. The server's greeting and ssh's warnings
/// come before the verdict, and sftp's own `Connection closed` after it.
pub fn reason<'a>(stderr: &'a str, stdout: &'a str) -> Option<&'a str> {
    let said = |l: &&str| !l.trim().is_empty() && !l.starts_with("Warning: Permanently added");
    let closed = |l: &str| l.trim_end().trim_end_matches('.') == "Connection closed";
    ssh::changed_key(stderr)
        .or_else(|| stderr.lines().rfind(|l| said(l) && !closed(l)))
        .or_else(|| stderr.lines().find(said))
        .or_else(|| stdout.lines().find(|l| said(l) && !l.starts_with("sftp>")))
}

/// The remote cwd from `pwd` batch output.
pub fn parse_pwd(text: &str) -> Option<String> {
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("Remote working directory: ") {
            let rest = rest.trim();
            if !rest.is_empty() {
                return Some(rest.to_string());
            }
        }
    }
    None
}

/// What `ls -la` said about a folder.
#[derive(Debug, Default)]
pub struct Listing {
    /// What the browser shows: plain files and directories.
    pub entries: Vec<Entry>,
    /// Every name in the folder, links, devices, `.` and `..` too: none is
    /// free for an upload.
    pub names: Vec<String>,
}

/// Whether `ls -la` was refused. sftp.exe ends well all the same, so the
/// folder would pass for an empty one: but one of those still lists itself.
pub fn listing_refused(stdout: &str, stderr: &str) -> bool {
    parse_listing(stdout).names.is_empty() && reason(stderr, "").is_some()
}

/// Whether an upload called `name` could land on one of `names`. A Windows
/// or macOS server takes `A.txt` and `a.txt` for one file.
pub fn is_taken(names: &[String], name: &str) -> bool {
    let name = name.to_lowercase();
    names.iter().any(|n| n.to_lowercase() == name)
}

/// The size and the name in a line of `ls -la`.
///
/// The server writes the line. Most put eight fields before the name: perms,
/// links, owner, group, size and a date of three. Some leave the links out,
/// and a Windows group has spaces (`Domain Users`), so the date is looked for
/// and not counted to. A line without one is read by the count.
fn size_and_name(line: &str) -> Option<(&str, &str)> {
    let mut fields = Vec::new();
    let mut rest = line.trim_start();
    while fields.len() < 14 && !rest.is_empty() {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (field, after) = rest.split_at(end);
        rest = after.trim_start();
        fields.push((field, rest));
    }
    let is_date = |i: usize| {
        let [(size, _), (month, _), (day, _), (time, _)] = fields[i..i + 4] else {
            return false;
        };
        size.parse::<u64>().is_ok()
            && MONTHS.contains(&month)
            && day.parse::<u8>().is_ok_and(|d| (1..=31).contains(&d))
            && (time.contains(':') || time.parse::<u16>().is_ok())
    };
    let size = (1..fields.len().saturating_sub(3)).find(|&i| is_date(i));
    let size = size.unwrap_or(4);
    let name = fields.get(size + 3)?.1.trim_end();
    (!name.is_empty()).then_some((fields[size].0, name))
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Parse `ls -la` batch output. The name is the rest of the line after the
/// date, spaces included. `sftp>` command echoes are skipped.
pub fn parse_listing(text: &str) -> Listing {
    let mut out = Listing::default();
    for line in text.lines() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with("sftp>") {
            continue;
        }
        let perms = line.split_whitespace().next().unwrap_or_default();
        let kind = perms.chars().next().unwrap_or(' ');
        if perms.chars().count() < 10 || !kind.is_ascii_alphabetic() && kind != '-' {
            continue;
        }
        let Some((size, name)) = size_and_name(line) else {
            continue;
        };
        // a link's line goes on with where it points
        let own = match kind {
            'l' => name.split(" -> ").next().unwrap_or(name),
            _ => name,
        };
        out.names.push(own.to_string());
        if !matches!(kind, 'd' | '-') || !is_one_name(name) {
            continue;
        }
        out.entries.push(Entry {
            name: name.to_string(),
            dir: kind == 'd',
            size: size.parse().unwrap_or(0),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_cannot_leave_its_place_in_the_list() {
        assert_eq!(shown_name("عمل.txt"), "\u{2068}عمل.txt\u{2069}");
        let out = shown_name("a\u{2069}\u{202e}b");
        assert_eq!(out, "\u{2068}a\u{fffd}\u{fffd}b\u{2069}");
    }

    #[test]
    fn the_reason_is_the_verdict_and_not_what_was_said_before_it() {
        let greeting = "Authorized use only\r\n";
        for (stderr, why) in [
            (
                "remote readdir(\"/locked\"): Permission denied\n",
                "remote readdir(\"/locked\"): Permission denied",
            ),
            (
                "me@h: Permission denied (publickey).\r\nConnection closed.  \r\n",
                "me@h: Permission denied (publickey).",
            ),
            ("Connection closed\n", "Connection closed"),
        ] {
            assert_eq!(reason(stderr, ""), Some(why));
            if why != "Connection closed" {
                assert_eq!(reason(&format!("{greeting}{stderr}"), ""), Some(why));
            }
        }
    }

    /// Lines as servers other than OpenSSH's write them: no link count, a
    /// group of two words, a year for the time.
    #[test]
    fn a_name_is_found_after_the_date_whatever_comes_before() {
        let listing = parse_listing(
            "-rw-rw-rw-      0        0        60000000 Dec 30 19:10 big.bin\n\
             -rw-rw-rw-      0        0               6 Dec  3 19:10 it's a[1].txt\n\
             drwxrwxrwx      0        0               0 Dec 30  2025 two words\n\
             -rw-r--r--    1 Jo Smith Domain Users  42 Jan  1 00:00 plan May 5 10:00 b.txt\n\
             -rw-r--r--    1 0        0              18 Dec 30 19:10 plain.txt\n\
             -rw-r--r--    1 0        0               7 2025-12-30 19:10 +0300 iso.txt\n",
        );
        let got: Vec<_> = listing
            .entries
            .iter()
            .map(|e| (e.name.as_str(), e.dir, e.size))
            .collect();
        assert_eq!(
            got,
            [
                ("big.bin", false, 60_000_000),
                ("it's a[1].txt", false, 6),
                ("two words", true, 0),
                ("plan May 5 10:00 b.txt", false, 42),
                ("plain.txt", false, 18),
                ("iso.txt", false, 7),
            ]
        );
    }

    #[test]
    fn the_client_comes_from_the_system_directory_only() {
        let dir = Path::new(r"C:\Windows\System32");
        let found = resolve_sftp(Some(dir), |p| p.ends_with("sftp.exe"));
        assert_eq!(found, Some(dir.join("OpenSSH").join("sftp.exe")));
        assert!(resolve_sftp(Some(Path::new("System32")), |_| true).is_none());
        assert!(resolve_sftp(None, |_| true).is_none());
        assert!(resolve_sftp(Some(dir), |_| false).is_none());
    }

    #[test]
    fn argv_is_batch_and_key_only_with_the_host_after_a_double_dash() {
        let args = build_sftp_args("example.com", None, false).unwrap();
        assert_eq!(args[..4], ["-o", "BatchMode=yes", "-b", "-"]);
        // before `-b`, or the questions stay off
        let asks = build_sftp_args("example.com", None, true).unwrap();
        assert_eq!(asks[..4], ["-o", "BatchMode=no", "-b", "-"]);
        assert_eq!(args[args.len() - 2..], ["--", "example.com"]);
        assert!(args.iter().any(|a| a.starts_with("ServerAliveInterval=")));
        let key = Path::new(r"C:\Users\a\.ssh\id_ed25519");
        let args = build_sftp_args("user@example.com", Some(key), true).unwrap();
        assert!(args
            .windows(2)
            .any(|w| w == ["-i", &key.display().to_string()]));
        assert_eq!(args.last().unwrap(), "user@example.com");
        assert_eq!(args[args.len() - 2], "--");
        // the SSH host rule is the SFTP host rule
        assert!(build_sftp_args("-oProxyCommand=evil", None, false).is_err());
        assert!(build_sftp_args("a b", None, false).is_err());
        assert!(build_sftp_args("", None, false).is_err());
    }

    #[test]
    fn batch_quoting_escapes_and_refuses_control_characters() {
        assert_eq!(quote_path("plain.txt").unwrap(), "\"plain.txt\"");
        assert_eq!(quote_path("two words.txt").unwrap(), "\"two words.txt\"");
        assert_eq!(quote_path("a\"b").unwrap(), r#""a"'"'"b""#);
        assert_eq!(quote_path("a\\b").unwrap(), "\"a\\\\b\"");
        assert!(quote_path("").is_none());
        assert!(quote_path("a\nb").is_none());
        assert!(quote_path("a\u{1b}b").is_none());
    }

    #[test]
    fn a_server_name_cannot_escape_the_download_directory() {
        for bad in ["", ".", "..", "../evil", "/etc/passwd", "a/b", "a\nb"] {
            assert!(safe_local_name(bad).is_none(), "{bad:?}");
        }
        for (remote, local) in [
            ("report.pdf", "report.pdf"),
            ("تقرير.pdf", "تقرير.pdf"),
            ("console.txt", "console.txt"),
            ("null", "null"),
            ("com10", "com10"),
            ("..\\evil", ".._evil"),
            ("C:\\evil", "C__evil"),
            ("log 10:30.txt", "log 10_30.txt"),
            ("it's \"q\".txt", "it's _q_.txt"),
            ("a[1]*.txt", "a[1]_.txt"),
            ("end.", "end._"),
            ("con", "_con"),
            ("NUL.txt", "_NUL.txt"),
            ("nul .txt", "_nul .txt"),
            ("com1", "_com1"),
            ("COM¹", "_COM¹"),
            ("lpt9.dat", "_lpt9.dat"),
            ("CONIN$", "_CONIN$"),
        ] {
            assert_eq!(safe_local_name(remote).as_deref(), Some(local));
        }
    }

    #[test]
    fn batches_quote_every_path_they_carry() {
        assert_eq!(list_batch("", None).unwrap(), "pwd\nls -la\n");
        assert_eq!(
            list_batch("/home/u", Some("my dir")).unwrap(),
            "cd \"/home/u\"\ncd \"my dir\"\npwd\nls -la\n"
        );
        assert!(list_batch("", Some("bad\nname")).is_none());
        let to = Path::new(r"C:\Users\a\report.pdf");
        assert_eq!(
            get_batch("/srv/docs", "report.pdf", to).unwrap(),
            "cd \"/srv/docs\"\nget \"report.pdf\" \"C:/Users/a/report.pdf\"\n"
        );
        assert!(get_batch("", "../evil", to).is_none());
        let put = put_batch("/srv", Path::new(r"C:\Users\a\notes.txt"), "notes (1).txt").unwrap();
        assert_eq!(
            put,
            "cd \"/srv\"\nput \"C:/Users/a/notes.txt\" \"notes (1).txt\"\n"
        );
    }

    #[test]
    fn a_transfer_never_takes_the_name_of_a_file_that_is_there() {
        let there = ["a.txt", "a (1).txt", "archive.tar.gz", ".env", "README"];
        let free = |name: &str| free_name(name, |n| there.contains(&n));
        assert_eq!(free("new.txt"), "new.txt");
        assert_eq!(free("a.txt"), "a (2).txt");
        assert_eq!(free("archive.tar.gz"), "archive.tar (1).gz");
        assert_eq!(free(".env"), ".env (1)");
        assert_eq!(free("README"), "README (1)");
        assert_eq!(
            partial_path(Path::new("dir/a.txt")),
            Path::new("dir/a.txt.part")
        );
    }

    #[test]
    fn only_a_listing_has_a_short_limit() {
        let get = Op::Get {
            name: "a".into(),
            to: "a".into(),
        };
        assert!(Op::List.limit().as_secs() <= 60);
        assert!(get.limit().as_secs() > 86_400);
        assert!(Op::Put("a".into()).limit().as_secs() > 86_400);
    }

    #[test]
    fn the_listing_parser_keeps_names_with_spaces_and_skips_the_rest() {
        let text = "sftp> ls -la\n\
drwxr-xr-x    2 user group        4096 Jan  1 12:00 my dir\n\
-rw-r--r--    1 user group         123 Jan  1 12:00 report.pdf\n\
lrwxrwxrwx    1 user group           7 Jan  1 12:00 link -> target\n\
drwxr-xr-x    2 user group        4096 Jan  1 12:00 .\n\
drwxr-xr-x    2 user group        4096 Jan  1 12:00 ..\n\
total 12\n";
        let Listing { entries, names } = parse_listing(text);
        assert_eq!(names, ["my dir", "report.pdf", "link", ".", ".."]);
        assert_eq!(entries.len(), 2);
        assert_eq!(
            entries[0],
            Entry {
                name: "my dir".into(),
                dir: true,
                size: 4096
            }
        );
        assert_eq!(
            entries[1],
            Entry {
                name: "report.pdf".into(),
                dir: false,
                size: 123
            }
        );
        assert!(parse_listing("").names.is_empty());
        assert!(parse_listing("Permission denied").names.is_empty());
        assert!(is_taken(&names, "link") && is_taken(&names, "Report.PDF"));
        assert!(!is_taken(&names, "target"));
        let denied = "remote readdir(\"/root/\"): Permission denied\n";
        let pwd = "sftp> pwd\nRemote working directory: /root\nsftp> ls -la\n";
        assert!(listing_refused(pwd, denied));
        assert!(!listing_refused(pwd, ""), "a drive's empty root");
        assert!(!listing_refused(text, denied));
    }

    #[test]
    fn a_port_is_not_taken_for_the_host() {
        let args = build_sftp_args("me@example.com:2222", None, true).unwrap();
        assert_eq!(
            args[args.len() - 4..],
            ["-P", "2222", "--", "me@example.com"]
        );
        assert!(!args.iter().any(|a| a == "-p"));
        let args = build_sftp_args("example.com", None, true).unwrap();
        assert!(!args.iter().any(|a| a == "-P"));
    }

    #[test]
    fn a_finished_download_leaves_a_file_that_took_its_name() {
        let dir = std::env::temp_dir().join(format!("bayan-sftp-finish-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (to, next) = (dir.join("a.txt"), dir.join("a (1).txt"));
        let partial = partial_path(&to);
        for (text, lands) in [("one", &to), ("two", &next)] {
            std::fs::write(&partial, text).unwrap();
            assert_eq!(&finish_download(&partial, &to).unwrap(), lands);
            assert_eq!(std::fs::read_to_string(lands).unwrap(), text);
            assert!(!partial.exists());
        }
        assert_eq!(std::fs::read_to_string(&to).unwrap(), "one");
        assert!(finish_download(&partial, &to).is_err(), "nothing to move");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_pwd_line_gives_the_remote_cwd() {
        let text = "sftp> pwd\nRemote working directory: /home/user\n";
        assert_eq!(parse_pwd(text).unwrap(), "/home/user");
        assert!(parse_pwd("sftp> pwd\n").is_none());
        assert!(parse_pwd("Remote working directory: \n").is_none());
    }
}
