//! SSH as a tab: the Windows OpenSSH client, started in a new ConPTY tab.
//!
//! `ssh.exe` is `GetSystemDirectoryW()\OpenSSH\ssh.exe`. A copy on `PATH`,
//! next to `bayan.exe`, or named by an environment variable is never used —
//! the same rule as `wsl.exe`, including when the process is elevated and
//! PATH is the attacker's.
//!
//! The palette lists hosts from config.json's `ssh_hosts` and from
//! `~/.ssh/config` `Host` lines. Wildcard patterns and `Match` blocks are
//! not destinations. The argv is built here: a host that starts with `-`
//! is rejected, and `--` stands before the destination so a host cannot
//! become an ssh option. Passwords are not a parameter and are not stored;
//! the client uses the agent and keys.

use std::path::{Path, PathBuf};

/// Palette / menu label. The Arabic side is the string the UI shows by default.
pub fn label_open() -> &'static str {
    crate::lang::tr("فتح SSH", "Open SSH")
}

/// Why a destination was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshError {
    /// Empty, a wildcard, a leading `-`, or a character that would split
    /// or quote-break the command line.
    BadHost,
    /// The identity path is empty or would break the argv or the displayed
    /// command line.
    BadIdentity,
    /// System32 `\OpenSSH\ssh.exe` is not there. PATH is not a fallback.
    NoClient,
}

/// One palette row: what we pass to ssh, and the tab's title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostItem {
    /// A config alias, or `user@host`, either with `:port`.
    pub token: String,
    /// Tab title. The host, without `user@`.
    pub title: String,
}

/// A resolved launch: absolute `ssh.exe` plus an argv that cannot inject options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshLaunch {
    pub title: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    /// One command line for the local ConPTY path (`split_command` round-trips it).
    pub command_line: String,
}

/// `system_dir\OpenSSH\ssh.exe`. `system_dir` is whatever `GetSystemDirectoryW`
/// returned; this function does not search anywhere else.
pub fn openssh_exe(system_dir: &Path) -> PathBuf {
    system_dir.join("OpenSSH").join("ssh.exe")
}

/// Absolute `System32\OpenSSH\ssh.exe` when `is_file` says it is there.
/// A relative directory is refused: that is the app-dir / PATH search this
/// exists to avoid. No environment variable is read.
pub fn resolve_openssh(
    system_dir: Option<&Path>,
    is_file: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    let dir = system_dir.filter(|d| d.is_absolute())?;
    let exe = openssh_exe(dir);
    is_file(&exe).then_some(exe)
}

#[cfg(windows)]
pub fn system32_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
    let mut buf = [0u16; 260];
    // SAFETY: the length passed is `buf`'s own, so the write stays inside it.
    let n = unsafe { GetSystemDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        return None;
    }
    Some(PathBuf::from(std::ffi::OsString::from_wide(
        &buf[..n as usize],
    )))
}

#[cfg(not(windows))]
pub fn system32_dir() -> Option<PathBuf> {
    None
}

/// Destination pieces. `port` is ours (a `u16`), never a string from the host token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    pub host: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    /// Identity file (`-i`). The path is the value of `-i`, so ssh reads it as
    /// a filename and it cannot become an option. Spaces are fine: the spawn
    /// paths use the argv directly.
    pub identity: Option<PathBuf>,
}

impl SshTarget {
    #[cfg(test)]
    pub fn host(host: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            user: None,
            port: None,
            identity: None,
        }
    }

    /// The text this target is saved and listed as: `user@host:port`.
    pub fn token(&self) -> String {
        let user = self.user.as_ref().map(|u| format!("{u}@"));
        let port = self.port.map(|p| format!(":{p}"));
        format!(
            "{}{}{}",
            user.unwrap_or_default(),
            self.host,
            port.unwrap_or_default()
        )
    }
}

/// Argv for `ssh.exe`, not including the program. `-p <port>` when we have
/// a port, then `--`, then `user@host` or `host`. The destination is one
/// argument and never starts with `-`.
pub fn build_ssh_args(target: &SshTarget) -> Result<Vec<String>, SshError> {
    validate_piece(&target.host)?;
    if let Some(user) = &target.user {
        validate_piece(user)?;
        if user.contains('@') {
            return Err(SshError::BadHost);
        }
    }
    let mut args = Vec::new();
    if let Some(identity) = &target.identity {
        validate_identity(identity)?;
        args.push("-i".to_string());
        args.push(identity.display().to_string());
    }
    if let Some(port) = target.port {
        if port == 0 {
            return Err(SshError::BadHost);
        }
        args.push("-p".to_string());
        args.push(port.to_string());
    }
    args.push("--".to_string());
    let dest = match &target.user {
        Some(user) => format!("{user}@{}", target.host),
        None => target.host.clone(),
    };
    args.push(dest);
    Ok(args)
}

/// A `Host` token or a typed `user@host`, either with `:port`. Wildcards
/// never parse.
pub fn target_from_token(token: &str) -> Result<SshTarget, SshError> {
    let token = token.trim();
    let (user, rest) = match token.split_once('@') {
        Some((user, rest)) => (Some(user), rest),
        None => (None, token),
    };
    let (host, port) = match rest.split_once(':') {
        Some((host, port)) => (host, Some(parse_port(port)?)),
        None => (rest, None),
    };
    if let Some(user) = user {
        validate_piece(user)?;
    }
    validate_piece(host)?;
    Ok(SshTarget {
        host: host.to_string(),
        user: user.map(str::to_string),
        port,
        identity: None,
    })
}

/// Digits only: `u16::from_str` would take `+22` as well.
fn parse_port(text: &str) -> Result<u16, SshError> {
    if !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SshError::BadHost);
    }
    match text.parse() {
        Ok(port) if port != 0 => Ok(port),
        _ => Err(SshError::BadHost),
    }
}

/// A plain host name, for the places where a user or a port has a field of
/// its own.
pub fn is_host_name(host: &str) -> bool {
    validate_piece(host).is_ok()
}

fn validate_piece(s: &str) -> Result<(), SshError> {
    let n = s.chars().count();
    if !(1..=253).contains(&n) || s.starts_with('-') || s == "--" {
        return Err(SshError::BadHost);
    }
    // No whitespace, quotes, or globbing: one argv slot, and `split_command`
    // cannot cut it in two. `*` `?` `[` `!` are ssh patterns, not names.
    if s.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        Ok(())
    } else {
        Err(SshError::BadHost)
    }
}

/// An identity path is the value of `-i`, so a leading `-` is a filename, not
/// an option. It must be non-empty and free of control characters (such a
/// character breaks the argv or the displayed line). Spaces are allowed: the
/// spawn paths use the argv directly.
fn validate_identity(path: &Path) -> Result<(), SshError> {
    let shown = path.to_string_lossy();
    // A quote would break the command_line quoting; Windows paths cannot hold
    // one anyway. Control characters would break the argv or the display.
    if shown.is_empty() || shown.chars().any(|c| c.is_control() || c == '"') {
        return Err(SshError::BadIdentity);
    }
    Ok(())
}

/// Command line whose program is `exe` and whose arguments are `args`.
/// Arguments are already single safe tokens; a program path with a space
/// is quoted the way `split_command` unquotes it.
pub fn command_line(exe: &Path, args: &[String]) -> String {
    let prog = exe.display().to_string();
    let mut line = if prog.contains([' ', '\t']) {
        format!("\"{prog}\"")
    } else {
        prog
    };
    for arg in args {
        line.push(' ');
        // A spaced argument (an identity path under "C:\Users\First Last", a
        // remote command) is quoted, with its own quotes doubled, so the line
        // round-trips through split_command.
        if arg.is_empty() || arg.contains([' ', '\t', '"']) {
            line.push('"');
            line.push_str(&arg.replace('"', "\"\""));
            line.push('"');
        } else {
            line.push_str(arg);
        }
    }
    line
}

/// Most automatic retries one dropped connection gets before the user is
/// asked. A session that stayed up a minute resets the budget.
pub const RECONNECT_MAX: u32 = 3;

/// SSH's own farewell on a broken connection, looked for in the last lines
/// of a pane that has ended. The exit code says whether the connection
/// failed; this says whether trying again can help. A mux pane has no exit
/// code, so there it answers both, and a phrase like `echo "broken pipe"`
/// just before a clean exit costs one reconnect card.
///
/// Lines are joined before matching: a narrow pane wraps the farewell
/// mid-word.
pub fn drop_message(text: &str) -> bool {
    let joined: String = text.chars().filter(|&c| c != '\n' && c != '\r').collect();
    let lower = joined.to_ascii_lowercase();
    [
        "closed by remote host",
        "connection reset by peer",
        "broken pipe",
        "timeout, server not responding",
        "connection timed out",
        "operation timed out",
        "no route to host",
        "network is unreachable",
        "connection refused",
    ]
    .iter()
    .any(|message| lower.contains(message))
}

/// What OpenSSH exits with when the connection failed or broke. After a
/// logout it passes on the remote shell's own code instead. A connection
/// that broke ends it with -1, and Windows keeps all 32 bits of that.
const FAILED: [u32; 2] = [255, u32::MAX];

/// The line that says a server's key is not the one on record. ssh frames it
/// in rows of `@` and ends with a plain "Host key verification failed.", so
/// neither its first nor its last line tells.
pub fn changed_key(stderr: &str) -> Option<&str> {
    let line = stderr
        .lines()
        .find(|l| l.contains("REMOTE HOST IDENTIFICATION HAS CHANGED"))?;
    Some(line.trim_matches(|c: char| c == '@' || c.is_whitespace()))
}

/// Without the card (`askpass.rs`) a question has nobody to answer it.
pub fn batch_mode(asks: bool) -> &'static str {
    if asks {
        "BatchMode=no"
    } else {
        "BatchMode=yes"
    }
}

/// Whether `command` is one [`build_ssh_args`] made for a single remote
/// command: something stands after the destination. Its output is the point,
/// and running it a second time is not ours to decide.
pub fn runs_one_command(command: &str) -> bool {
    let (_, args) = crate::term::split_command(command);
    args.iter()
        .position(|a| a == "--")
        .is_some_and(|dash| args.len() > dash + 2)
}

/// What an exited SSH pane gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SshExit {
    /// A clean logout, or not SSH: close as usual.
    Close,
    /// Retry automatically; the number is this attempt (1-based).
    Retry(u32),
    /// Ask: Enter reconnects, Esc closes.
    Card,
    /// Leave the output on screen until a key closes it.
    Keep,
}

/// How an SSH pane ended.
pub struct Ended<'a> {
    /// The client's exit code; `None` when the process is not ours (mux).
    pub code: Option<u32>,
    /// The last lines on screen, where the client says why it stopped.
    pub last: &'a str,
    pub one_command: bool,
    /// It lived at least a minute, and that resets the retry budget.
    pub stable: bool,
}

pub fn ssh_exit_choice(ended: &Ended, auto: bool, attempt: u32) -> SshExit {
    if ended.one_command {
        return SshExit::Keep;
    }
    let dropped = drop_message(ended.last);
    if !ended.code.map_or(dropped, |code| FAILED.contains(&code)) {
        return SshExit::Close;
    }
    // A refused key or a changed host key fails the same way every time:
    // only a lost connection is worth trying again without asking.
    let attempt = if ended.stable { 0 } else { attempt };
    if auto && dropped && attempt < RECONNECT_MAX {
        SshExit::Retry(attempt + 1)
    } else {
        SshExit::Card
    }
}

/// Resolve `ssh.exe` and build the argv for `token`. `is_file` is injected
/// so the path rule is testable without OpenSSH installed.
pub fn prepare_launch(
    system_dir: Option<&Path>,
    is_file: impl Fn(&Path) -> bool,
    token: &str,
    identity: Option<&Path>,
) -> Result<SshLaunch, SshError> {
    let program = resolve_openssh(system_dir, is_file).ok_or(SshError::NoClient)?;
    let mut target = target_from_token(token)?;
    target.identity = identity.map(Path::to_path_buf);
    let args = build_ssh_args(&target)?;
    let command_line = command_line(&program, &args);
    Ok(SshLaunch {
        title: target.host,
        program,
        args,
        command_line,
    })
}

/// `Host` names from an OpenSSH config file. `Match` blocks contribute
/// nothing. A pattern token (`*`, `?`, `!`, `[`) is skipped; a concrete
/// name on the same `Host` line is kept. `HostName` is not a separate row —
/// ssh itself applies the config when we pass the alias.
pub fn parse_ssh_config(text: &str) -> Vec<String> {
    let mut hosts = Vec::new();
    for line in text.lines() {
        let mut tokens = tokens(line);
        if tokens.is_empty() {
            continue;
        }
        let keyword = tokens.remove(0);
        if !keyword.eq_ignore_ascii_case("host") {
            continue;
        }
        for token in tokens {
            if is_pattern(&token) {
                continue;
            }
            if validate_piece(&token).is_err() {
                continue;
            }
            if !hosts.iter().any(|h: &String| h == &token) {
                hosts.push(token);
            }
        }
    }
    hosts
}

fn is_pattern(token: &str) -> bool {
    token.contains(['*', '?', '!', '['])
}

/// Split a config line into tokens. `#` starts a comment outside quotes.
/// Quotes are grouping, not part of the token.
fn tokens(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = false;
    for c in line.chars() {
        if c == '"' {
            quote = !quote;
            continue;
        }
        if c == '#' && !quote {
            break;
        }
        if c.is_whitespace() && !quote {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
        } else {
            cur.push(c);
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Config.json hosts first, then names parsed from `~/.ssh/config`.
/// Unsafe tokens (a leading `-`, a wildcard) are dropped, not escaped.
pub fn host_list(configured: &[String], file_text: &str) -> Vec<HostItem> {
    let mut items = Vec::new();
    for token in configured {
        push_host(&mut items, token);
    }
    for token in parse_ssh_config(file_text) {
        push_host(&mut items, &token);
    }
    items
}

fn push_host(items: &mut Vec<HostItem>, token: &str) {
    let Ok(target) = target_from_token(token) else {
        return;
    };
    let token = target.token();
    if items.iter().any(|h| h.token == token) {
        return;
    }
    items.push(HostItem {
        token,
        title: target.host,
    });
}

/// `~/.ssh/config`, or empty when it is missing or unreadable. Callers that
/// must not touch the home directory (tests) pass the text in themselves.
pub fn read_user_config() -> String {
    let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) else {
        return String::new();
    };
    let path = Path::new(&home).join(".ssh").join("config");
    // a comment in an old code page must not hide every host
    let bytes = std::fs::read(path).unwrap_or_default();
    let text = String::from_utf8_lossy(&bytes);
    text.trim_start_matches('\u{feff}').to_string()
}

/// What a brand-new `~/.ssh/config` contains: commented examples only. A
/// click must not create an active Host the user did not type.
pub const CONFIG_TEMPLATE: &str = "\
# ~/.ssh/config — Bayan reads Host lines from here.
# Host example
#     HostName example.com
#     User you
#     IdentityFile ~/.ssh/id_ed25519
";

/// Create `path` (and its folder) when missing, leaving an existing file
/// untouched. Pure filesystem, so tests can point it at a temp directory.
pub fn ensure_config_at(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if !path.exists() {
        std::fs::write(path, CONFIG_TEMPLATE)?;
    }
    Ok(())
}

/// The identity chosen for the next SSH connection. `Default` leaves the
/// choice to the agent and `~/.ssh/config`; `File` becomes `-i <path>`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum IdentityChoice {
    /// The agent, or whatever `~/.ssh/config` names.
    #[default]
    Default,
    /// A key pair's private half, discovered in `~/.ssh`.
    File(PathBuf),
}

impl IdentityChoice {
    /// The `-i` path, when the choice is a file.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Default => None,
            Self::File(path) => Some(path),
        }
    }
}

/// The chosen key file when it is no longer there, so the caller can refuse
/// before ssh starts. `is_file` is injected to keep the rule testable.
pub fn missing_identity(choice: &IdentityChoice, is_file: impl Fn(&Path) -> bool) -> Option<&Path> {
    match choice {
        IdentityChoice::Default => None,
        IdentityChoice::File(path) if is_file(path) => None,
        IdentityChoice::File(path) => Some(path),
    }
}

/// One identity file the picker offers: the private key path and its file name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentityItem {
    pub path: PathBuf,
    pub name: String,
}

/// Private keys from a list of file names: a file whose `<name>.pub` sibling is
/// present (a key pair). `.pub` files themselves and unpaired files are skipped.
/// Sorted by name. Pure so it is testable without a real `~/.ssh`. `path` is the
/// bare name here; `identity_files` joins it to the directory.
pub fn identity_files_from(names: &[String]) -> Vec<IdentityItem> {
    let mut out = Vec::new();
    for name in names {
        if name.ends_with(".pub") {
            continue;
        }
        let pub_name = format!("{name}.pub");
        if names.iter().any(|n| n == &pub_name) {
            out.push(IdentityItem {
                path: PathBuf::from(name),
                name: name.clone(),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// Identity files in `dir` — the private keys of the key pairs found there.
pub fn identity_files(dir: &Path) -> Vec<IdentityItem> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let names: Vec<String> = entries
        .flatten()
        .filter(|e| e.path().is_file())
        .filter_map(|e| e.file_name().into_string().ok())
        .collect();
    let mut items = identity_files_from(&names);
    for item in &mut items {
        item.path = dir.join(&item.name);
    }
    items
}

/// `~/.ssh`, or `None` when the home directory is unknown.
pub fn ssh_dir() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    Some(Path::new(&home).join(".ssh"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_changed_host_key_is_the_reason_that_is_shown() {
        let said = "@@@@@@@@@@\r\n\
            @    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\r\n\
            @@@@@@@@@@\r\n\
            IT IS POSSIBLE THAT SOMEONE IS DOING SOMETHING NASTY!\r\n\
            Host key verification failed.\r\n";
        let shown = Some("WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!");
        assert_eq!(crate::sftp::reason(said, ""), shown);
        assert_eq!(crate::forwards::reason(said), shown);
        assert_eq!(changed_key("Permission denied (publickey)."), None);
    }

    fn sys() -> &'static Path {
        Path::new(r"C:\Windows\System32")
    }

    #[test]
    fn ssh_args_reject_option_injection_and_place_double_dash_before_the_destination() {
        let args = build_ssh_args(&SshTarget {
            host: "example.com".into(),
            user: Some("a".into()),
            port: Some(2222),
            identity: None,
        })
        .unwrap();
        assert_eq!(
            args,
            vec![
                "-p".to_string(),
                "2222".to_string(),
                "--".to_string(),
                "a@example.com".to_string()
            ]
        );
        let dash = args.iter().position(|a| a == "--").unwrap();
        assert!(dash < args.len() - 1, "-- must precede the destination");
        assert!(!args[dash + 1].starts_with('-'));
        // the only option before -- is the port we formatted ourselves
        assert_eq!(&args[..dash], ["-p".to_string(), "2222".to_string()]);

        let plain = build_ssh_args(&SshTarget::host("example.com")).unwrap();
        assert_eq!(plain, vec!["--".to_string(), "example.com".to_string()]);

        for bad in [
            "-oProxyCommand=calc",
            "--",
            "-v",
            "",
            "example.com -o evil",
            "host\n-o",
            "host\t-o",
            "a\"b",
            "a;b",
            "*.example.com",
            "good?.com",
            "host!",
            "-example.com",
            "user@",
            "@host",
            "a@b@c",
            "host:",
            "host:0",
            "host:99999",
            "host:+22",
            "host:-oProxyCommand=calc",
            "host:22:22",
            ":22",
        ] {
            assert!(
                target_from_token(bad).is_err(),
                "accepted an injectable host: {bad:?}"
            );
            assert!(
                build_ssh_args(&SshTarget::host(bad)).is_err(),
                "built argv for {bad:?}"
            );
        }
    }

    #[test]
    fn a_port_after_the_host_becomes_p_and_survives_the_host_list() {
        let target = target_from_token("me@example.com:2222").unwrap();
        assert_eq!(target.port, Some(2222));
        assert_eq!(target.token(), "me@example.com:2222");
        assert_eq!(
            build_ssh_args(&target).unwrap(),
            ["-p", "2222", "--", "me@example.com"]
        );
        let hosts = host_list(&["box:2200".into(), "box".into()], "Host box\n");
        let tokens: Vec<_> = hosts.iter().map(|h| h.token.as_str()).collect();
        assert_eq!(tokens, ["box:2200", "box"], "two ports are two servers");
        assert!(is_host_name("example.com"));
        assert!(!is_host_name("example.com:22"));
        assert!(!is_host_name("me@example.com"));
    }

    #[test]
    fn ssh_exe_is_the_system_openssh_client_not_path() {
        let exe = openssh_exe(sys());
        assert_eq!(exe, sys().join("OpenSSH").join("ssh.exe"));
        assert!(exe.is_absolute());
        // PATH and a planted ssh.exe are not arguments of the resolver.
        // Even if the probe would accept them, the only candidate is System32.
        let planted = Path::new(r"C:\Users\a\Downloads\ssh.exe");
        let got = resolve_openssh(Some(sys()), |p| p == planted || p == exe);
        assert_eq!(got.as_deref(), Some(exe.as_path()));
        assert_ne!(got.as_deref(), Some(planted));
        // a relative directory is the app-dir hole
        assert_eq!(resolve_openssh(Some(Path::new("System32")), |_| true), None);
        assert_eq!(resolve_openssh(None, |_| true), None);
        assert_eq!(
            resolve_openssh(Some(sys()), |_| false),
            None,
            "missing OpenSSH is not a PATH search"
        );

        // the production resolver has no PATH / env lookup to regress into
        let src = include_str!("ssh.rs");
        let prod = src.split("mod tests").next().unwrap_or(src);
        assert!(!prod.contains("std::env::var(\"PATH\")"));
        assert!(!prod.contains("split_paths"));
        assert!(!prod.contains("which"));
    }

    #[test]
    fn ssh_config_hosts_skip_wildcards_and_match() {
        let text = r#"
# comment
Host alpha beta
    HostName real.example
    User me

Host *
    User nope

Host *.example.com
    User x

Host good?.com
Host keep
Match host *.internal exec "calc"
    User admin
Host "gamma"
Host -inject
Host ok extra*
host Second
"#;
        assert_eq!(
            parse_ssh_config(text),
            vec![
                "alpha".to_string(),
                "beta".to_string(),
                "keep".to_string(),
                "gamma".to_string(),
                "ok".to_string(),
                "Second".to_string(),
            ]
        );
    }

    #[test]
    fn ssh_command_line_round_trips_through_split_command() {
        let exe = openssh_exe(sys());
        let launch = prepare_launch(Some(sys()), |p| p == exe, "me@example.com", None).unwrap();
        assert_eq!(launch.title, "example.com");
        assert_eq!(launch.program, exe);
        assert!(launch.args.iter().any(|a| a == "--"));
        assert!(
            !launch
                .args
                .iter()
                .any(|a| a.to_ascii_lowercase().contains("password")),
            "argv must not carry a password flag: {:?}",
            launch.args
        );
        let (prog, args) = crate::term::split_command(&launch.command_line);
        assert_eq!(prog, exe.display().to_string());
        assert_eq!(args, launch.args);
        let dash = args.iter().position(|a| a == "--").unwrap();
        assert_eq!(args[dash + 1], "me@example.com");
    }

    #[test]
    fn ssh_launch_never_has_a_password_argument() {
        let exe = openssh_exe(sys());
        let launch = prepare_launch(Some(sys()), |p| p == exe, "example.com", None).unwrap();
        let rendered = format!("{launch:?}");
        assert!(!rendered.to_ascii_lowercase().contains("password"));
        assert!(prepare_launch(Some(sys()), |_| false, "example.com", None).is_err());
        assert!(prepare_launch(Some(sys()), |p| p == exe, "-oProxyCommand=calc", None).is_err());
    }

    #[test]
    fn drop_messages_are_recognized_and_clean_output_is_not() {
        for text in [
            "Connection to example.com closed by remote host.",
            "ssh: connect to host example.com port 22: Connection timed out",
            "Timeout, server not responding.",
            "client_loop: send disconnect: Broken pipe",
            "ssh: connect to host x port 22: No route to host",
            "Connection reset by peer",
            // a narrow pane wraps the farewell mid-word
            "Connection to x closed by remot\ne host.",
        ] {
            assert!(drop_message(text), "{text:?}");
        }
        for text in [
            "",
            "logout",
            "Connection to example.com closed.",
            "PS C:\\Users\\a> ",
        ] {
            assert!(!drop_message(text), "{text:?}");
        }
        // the documented false positive: an echoed phrase reads as a drop
        assert!(drop_message("echo \"broken pipe\""));
    }

    #[test]
    fn the_exit_choice_budgets_retries_and_resets_after_a_stable_session() {
        let ended = |code, last| Ended {
            code,
            last,
            one_command: false,
            stable: false,
        };
        let drop = "client_loop: send disconnect: Connection reset by peer";
        // a logout closes, whatever the last command on the server returned
        // and whatever it had printed
        for code in [0, 1, 130] {
            let e = ended(Some(code), "curl: (7) Connection refused\nlogout");
            assert_eq!(ssh_exit_choice(&e, true, 0), SshExit::Close);
        }
        // auto retries are capped, then the user is asked
        let lost = ended(Some(255), drop);
        assert_eq!(ssh_exit_choice(&lost, true, 0), SshExit::Retry(1));
        assert_eq!(ssh_exit_choice(&lost, true, 2), SshExit::Retry(3));
        assert_eq!(ssh_exit_choice(&lost, true, 3), SshExit::Card);
        // Windows hands on the -1 of a broken connection whole
        let broke = ended(Some(u32::MAX), drop);
        assert_eq!(ssh_exit_choice(&broke, true, 0), SshExit::Retry(1));
        // manual mode asks immediately
        assert_eq!(ssh_exit_choice(&lost, false, 0), SshExit::Card);
        // a minute of stable connection resets the budget
        let stable = Ended {
            stable: true,
            ..ended(Some(255), drop)
        };
        assert_eq!(ssh_exit_choice(&stable, true, 3), SshExit::Retry(1));
        // failing the same way again is no use: ask, and say why
        for why in [
            "ana@h: Permission denied (publickey).",
            "Host key verification failed.",
            "ssh: Could not resolve hostname h: No such host is known.",
        ] {
            let e = ended(Some(255), why);
            assert_eq!(ssh_exit_choice(&e, true, 0), SshExit::Card, "{why}");
        }
        // a mux pane has no exit code: its last lines decide
        assert_eq!(
            ssh_exit_choice(&ended(None, drop), true, 0),
            SshExit::Retry(1)
        );
        assert_eq!(
            ssh_exit_choice(&ended(None, "logout"), true, 0),
            SshExit::Close
        );
        // one remote command is never run again; its output stays
        for code in [0, 255] {
            let e = Ended {
                one_command: true,
                ..ended(Some(code), drop)
            };
            assert_eq!(ssh_exit_choice(&e, true, 0), SshExit::Keep);
        }
    }

    #[test]
    fn a_remote_command_survives_the_stored_line() {
        let exe = Path::new(r"C:\Windows\System32\OpenSSH\ssh.exe");
        let run = r#"echo "a  b" 'c' $HOME"#;
        let args: Vec<String> = ["--", "lin", run].map(String::from).into();
        let line = command_line(exe, &args);
        assert_eq!(crate::term::split_command(&line).1, args);
        assert!(runs_one_command(&line));
        let args: Vec<String> = ["-p", "22", "--", "lin"].map(String::from).into();
        let line = command_line(exe, &args);
        assert_eq!(crate::term::split_command(&line).1, args);
        assert!(!runs_one_command(&line));
        assert!(!runs_one_command("cmd.exe"));
    }

    #[test]
    fn configured_hosts_merge_with_the_file_and_drop_unsafe_tokens() {
        let file = "Host fromfile\nHost *\nMatch all\n  User root\n";
        let items = host_list(&["-evil".into(), "fromcfg".into(), "fromfile".into()], file);
        let tokens: Vec<&str> = items.iter().map(|h| h.token.as_str()).collect();
        assert_eq!(tokens, vec!["fromcfg", "fromfile"]);
        assert!(items
            .iter()
            .all(|h| h.title == h.token || h.title == "example.com"));
        let titled = host_list(&["me@example.com".into()], "");
        assert_eq!(titled[0].title, "example.com");
        assert_eq!(titled[0].token, "me@example.com");
    }

    #[test]
    fn arabic_ssh_palette_label() {
        crate::lang::set(crate::lang::Lang::Ar);
        assert_eq!(label_open(), "فتح SSH");
        crate::lang::set(crate::lang::Lang::En);
        assert_eq!(label_open(), "Open SSH");
    }

    #[test]
    fn identity_discovery_picks_key_pairs_only() {
        let names: Vec<String> = [
            "id_ed25519",
            "id_ed25519.pub",
            "id_rsa",
            "id_rsa.pub",
            "known_hosts",
            "config",
            "lonely_key",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let items = identity_files_from(&names);
        let names: Vec<&str> = items.iter().map(|i| i.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["id_ed25519", "id_rsa"],
            "paired private keys, sorted"
        );
        let paths: Vec<&Path> = items.iter().map(|i| i.path.as_path()).collect();
        assert_eq!(paths, vec![Path::new("id_ed25519"), Path::new("id_rsa")]);
    }

    #[test]
    fn identity_files_join_the_directory_and_skip_unpaired_keys() {
        let dir = std::env::temp_dir().join(format!("bayan-ssh-keys-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("id_ed25519"), b"key").unwrap();
        std::fs::write(dir.join("id_ed25519.pub"), b"pub").unwrap();
        std::fs::write(dir.join("lonely"), b"key").unwrap();
        let items = identity_files(&dir);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].name, "id_ed25519");
        assert_eq!(items[0].path, dir.join("id_ed25519"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_ssh_config_is_created_with_comments_and_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("bayan-ssh-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join(".ssh").join("config");
        ensure_config_at(&path).unwrap();
        let first = std::fs::read_to_string(&path).unwrap();
        assert_eq!(first, CONFIG_TEMPLATE);
        assert!(
            first
                .lines()
                .all(|line| line.is_empty() || line.starts_with('#')),
            "a created file must not invent an active Host: {first:?}"
        );
        std::fs::write(&path, "Host mine\n").unwrap();
        ensure_config_at(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "Host mine\n");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_identity_choice_carries_its_path_only_when_it_names_a_file() {
        assert_eq!(IdentityChoice::default(), IdentityChoice::Default);
        assert_eq!(IdentityChoice::Default.path(), None);
        let path = PathBuf::from(r"C:\Users\A\.ssh\id_ed25519");
        let choice = IdentityChoice::File(path.clone());
        assert_eq!(choice.path(), Some(path.as_path()));
    }

    #[test]
    fn a_missing_identity_is_reported_before_launch() {
        let key = Path::new(r"C:\Users\A\.ssh\id_ed25519");
        let present = IdentityChoice::File(key.to_path_buf());
        assert_eq!(missing_identity(&present, |p| p == key), None);
        let absent = IdentityChoice::File(key.to_path_buf());
        assert_eq!(missing_identity(&absent, |_| false), Some(key));
        assert_eq!(missing_identity(&IdentityChoice::Default, |_| false), None);
    }

    #[test]
    fn identity_arg_precedes_the_destination_and_cannot_inject_an_option() {
        let mut t = SshTarget::host("example.com");
        t.identity = Some(r"C:\Users\First Last\.ssh\id_rsa".into());
        let args = build_ssh_args(&t).unwrap();
        assert_eq!(
            args,
            vec![
                "-i".to_string(),
                r"C:\Users\First Last\.ssh\id_rsa".to_string(),
                "--".to_string(),
                "example.com".to_string(),
            ]
        );
        // a leading `-` path is still the value of -i, not an option
        let mut t = SshTarget::host("example.com");
        t.identity = Some("- weird".into());
        let args = build_ssh_args(&t).unwrap();
        assert_eq!(args[0], "-i");
        assert_eq!(args[1], "- weird");
        assert_eq!(args[2], "--");
        // empty / control / quote identities are rejected as identities,
        // not as host names
        for bad in ["", "a\nb", "a\"b"] {
            let mut t = SshTarget::host("example.com");
            t.identity = Some(PathBuf::from(bad));
            assert_eq!(
                build_ssh_args(&t),
                Err(SshError::BadIdentity),
                "accepted an unsafe identity: {bad:?}"
            );
        }
    }

    #[test]
    fn a_spaced_identity_round_trips_through_split_command() {
        let exe = openssh_exe(sys());
        let launch = prepare_launch(
            Some(sys()),
            |p| p == exe,
            "example.com",
            Some(Path::new(r"C:\Users\First Last\.ssh\id_rsa")),
        )
        .unwrap();
        assert!(launch.command_line.contains('"'));
        let (prog, args) = crate::term::split_command(&launch.command_line);
        assert_eq!(prog, exe.display().to_string());
        assert_eq!(args, launch.args);
        let i = args.iter().position(|a| a == "-i").unwrap();
        assert_eq!(args[i + 1], r"C:\Users\First Last\.ssh\id_rsa");
    }
}
