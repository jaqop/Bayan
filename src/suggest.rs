//! Suggestions while a command is typed: the newest earlier command that
//! starts the same way, in faded letters after the cursor. Right or End takes
//! it, Ctrl+Right takes a word. For cmd, bash and Windows PowerShell 5.1,
//! which have none of their own; pwsh, fish and nu do.
//!
//! The commands are kept in `~/.bayan/history.txt`, one line each, so they
//! outlive the window. [`keep`] decides what may be written: nothing that
//! looks like it carries a password or a token, and nothing typed after a
//! blank. An administrator window neither reads nor writes the file.
//!
//! Nothing here types on its own. The faded text is drawn, never sent, until
//! one of those keys is pressed.

use std::io::Write;
use std::path::PathBuf;
use std::sync::LazyLock;

use crate::claude_box::row_cells;
use crate::pane_frame::PaneFrame;

/// Commands remembered, over all shells.
const CAP: usize = 5000;
const MAX_CHARS: usize = 512;

/// A command of one shell is no use in another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Cmd,
    Bash,
    PowerShell,
}

impl Kind {
    /// `None` for a shell that suggests by itself, and for anything else.
    pub fn of(shell: &str) -> Option<Self> {
        let (program, _) = crate::term::split_command(shell);
        let name = program.rsplit(['\\', '/']).next()?.to_ascii_lowercase();
        match name.strip_suffix(".exe").unwrap_or(&name) {
            "cmd" => Some(Self::Cmd),
            "bash" | "wsl" => Some(Self::Bash),
            "powershell" => Some(Self::PowerShell),
            _ => None,
        }
    }

    fn tag(self) -> char {
        match self {
            Self::Cmd => 'c',
            Self::Bash => 'b',
            Self::PowerShell => 'p',
        }
    }

    fn from_tag(tag: &str) -> Option<Self> {
        [Self::Cmd, Self::Bash, Self::PowerShell]
            .into_iter()
            .find(|kind| tag.chars().eq([kind.tag()]))
    }
}

/// A command read off the screen when Enter was pressed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Submitted {
    /// From the prompt to the cursor.
    pub typed: String,
    /// From the cursor to the end of the line: the user went back to edit.
    pub rest: String,
}

/// May this command be remembered? The words are those PowerShell's own
/// history leaves out, and the shapes are the common token formats.
pub fn keep(command: &str) -> bool {
    static SECRET: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)passw|passphrase|secret|token|api_?-?key|access_?-?key|private_?-?key",
            r"|asplaintext|credential|bearer|authorization|\bpwd\s*=|_key\s*=|_pass\b",
            // user:password@host, and curl -u user:password
            r"|://[^/\s:@]+:[^/\s@]+@|\s(-u|--user)[\s=]*[^\s:]+:\S",
            // mysql -psecret, sshpass -p, net user name password
            r"|\bmysql\w*\b.*\s-p\S|\bsshpass\b|\bnet1?(\.exe)?\s+user\s+\S+\s+[^/\s]",
            // net use \\server\share password, cmdkey /pass:, schtasks /rp, plink -pw
            r"|\bnet1?(\.exe)?\s+use\b.*\\\\\S+(\s+/\S+)*\s+[^/\s*]|[/-]pass([\s:=]|$)|\s/rp\b|\s-pw\b",
            r"|\brasdial\S*\s+\S+\s+[^/\s]+\s+\S|\bredis-cli\S*\s.*-a\s|\bldap\w+\b.*\s-w\s*\S",
            // /p or -p with the password apart, or against it
            r"|\b(schtasks|tasklist|taskkill|systeminfo|psexec\w*)\b.*\s[/-]p[\s:]",
            r"|\b(sqlcmd|osql|bcp|7z\w*|(un)?rar)\b.*\s-h?p\s*\S",
            r"|\bgh[pousr]_\w|\bgithub_pat_|\bsk-\w|\bxox[a-z]-|\bAKIA\w|\bAIza\w|\beyJ\w",
        ))
        .expect("the pattern is a constant")
    });
    !command.is_empty()
        && !command.starts_with(char::is_whitespace)
        && command.chars().count() <= MAX_CHARS
        && !command
            .chars()
            .any(|c| c.is_control() || crate::term::is_invisible(c))
        && !SECRET.is_match(command)
        && !command.split_whitespace().any(looks_random)
}

/// A long run of mixed capitals, small letters and digits is a key, not a
/// word, a path or a commit id.
fn looks_random(word: &str) -> bool {
    word.split(|c: char| !c.is_ascii_alphanumeric()).any(|run| {
        let has = |test: fn(&u8) -> bool| run.as_bytes().iter().filter(|b| test(b)).count();
        run.len() >= 20
            && has(u8::is_ascii_digit) >= 3
            && has(u8::is_ascii_uppercase) >= 3
            && has(u8::is_ascii_lowercase) >= 3
    })
}

#[derive(Default)]
pub struct History {
    /// Oldest first, each command once per shell.
    entries: Vec<(Kind, String)>,
    /// `None` keeps the commands in memory only.
    file: Option<PathBuf>,
    loaded: bool,
}

impl History {
    /// The file is read when the first command is typed, not at startup.
    pub fn new(file: Option<PathBuf>) -> Self {
        Self {
            file,
            ..Self::default()
        }
    }

    fn load(&mut self) {
        if std::mem::replace(&mut self.loaded, true) {
            return;
        }
        let Some(bytes) = self.file.as_ref().and_then(|f| std::fs::read(f).ok()) else {
            return;
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut lines = 0;
        let mut seen = std::collections::HashSet::new();
        // newest first, so the copy that stays is the newest
        for line in text.lines().rev() {
            lines += 1;
            let Some((kind, command)) = line
                .split_once('\t')
                .and_then(|(tag, command)| Some((Kind::from_tag(tag)?, command)))
            else {
                continue;
            };
            // the file may have been written by hand
            if self.entries.len() < CAP && keep(command) && seen.insert((kind.tag(), command)) {
                self.entries.push((kind, command.to_string()));
            }
        }
        self.entries.reverse();
        if lines > 2 * CAP {
            let text: String = self.entries.iter().map(|e| line(e.0, &e.1)).collect();
            if let Some(file) = &self.file {
                let _ = crate::persist::write(file, text.as_bytes());
            }
        }
    }

    pub fn record(&mut self, kind: Kind, entered: &Submitted) {
        let command = match kind {
            Kind::Cmd => format!("{}{}", entered.typed, entered.rest),
            // what stands after the cursor may be a plugin's suggestion
            _ if entered.rest.trim().is_empty() => entered.typed.clone(),
            _ => return,
        };
        let command = command.trim_end();
        if !keep(command) {
            return;
        }
        self.load();
        if self
            .entries
            .last()
            .is_some_and(|e| e.0 == kind && e.1 == command)
        {
            return;
        }
        self.entries.retain(|e| e.0 != kind || e.1 != command);
        self.entries.push((kind, command.to_string()));
        if self.entries.len() > CAP {
            self.entries.remove(0);
        }
        // appended, so two windows add to one file without losing a line
        if let Some(file) = &self.file {
            let _ = file.parent().map(std::fs::create_dir_all);
            if let Ok(mut out) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(file)
            {
                let _ = out.write_all(line(kind, command).as_bytes());
            }
        }
    }

    /// What is left of the newest command that starts with `typed`.
    pub fn rest_of(&mut self, kind: Kind, typed: &str) -> Option<&str> {
        self.load();
        if typed.trim().is_empty() {
            return None;
        }
        self.entries.iter().rev().find_map(|(k, command)| {
            let (head, rest) = command.split_at_checked(typed.len())?;
            let same = match kind {
                Kind::Bash => head == typed,
                _ => head.eq_ignore_ascii_case(typed),
            };
            (*k == kind && same && !rest.is_empty()).then_some(rest)
        })
    }

    /// Newest first.
    pub fn recent(&mut self, kind: Kind) -> impl Iterator<Item = &str> {
        self.load();
        self.entries
            .iter()
            .rev()
            .filter(move |e| e.0 == kind)
            .map(|e| e.1.as_str())
    }
}

fn line(kind: Kind, command: &str) -> String {
    format!("{}\t{command}\n", kind.tag())
}

/// The command being typed, when the cursor stands at its end.
pub fn typed(frame: &PaneFrame) -> Option<String> {
    if frame.alt_screen || frame.vi_mode || frame.claude || frame.display_offset != 0 {
        return None;
    }
    let (first, col) = frame.input_at?;
    let first = usize::try_from(first).ok()?;
    let last = usize::try_from(frame.grid_cursor.line.0).ok()?;
    if last >= frame.rows || first > last {
        return None;
    }
    let cursor = frame.grid_cursor.column.0;
    let mut text = String::new();
    for row in first..=last {
        let from = if row == first { col } else { 0 };
        for cell in row_cells(frame, row).iter().filter(|c| c.col >= from) {
            if row == last && cell.col >= cursor {
                if !cell.c.is_whitespace() {
                    return None;
                }
                continue;
            }
            text.push(cell.c);
            text.extend(&cell.zw);
        }
    }
    let goes_on = frame.wrapped.get(last + 1).copied().unwrap_or(false);
    (!goes_on).then_some(text)
}

/// The first word of a suggestion, with the blanks before it.
pub fn word(rest: &str) -> &str {
    let start = rest.len() - rest.trim_start().len();
    let end = rest[start..]
        .find(char::is_whitespace)
        .map_or(rest.len(), |i| start + i);
    &rest[..end]
}

/// The part of a suggestion that fits in `room` columns, one entry per
/// column. A mark or a wide letter ends it: those do not take one column.
pub fn shown(rest: &str, room: usize) -> Vec<char> {
    let mut out: Vec<char> = rest.chars().take_while(|c| one_column(*c)).collect();
    let whole = out.len() == rest.chars().count();
    if out.len() > room || !whole {
        out.truncate(room.saturating_sub(1));
        if room > 0 {
            out.push('…');
        }
    }
    out
}

fn one_column(c: char) -> bool {
    matches!(c, ' '..='~' | '\u{a0}'..='\u{2ff}' | '\u{370}'..='\u{482}' | '\u{48a}'..='\u{58f}')
        || crate::bidi::is_arabic_letter(c)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::{Config, Term};
    use alacritty_terminal::vte::ansi::Processor;

    fn entered(typed: &str) -> Submitted {
        Submitted {
            typed: typed.into(),
            rest: String::new(),
        }
    }

    fn with(kind: Kind, commands: &[&str]) -> History {
        let mut h = History::new(None);
        for command in commands {
            h.record(kind, &entered(command));
        }
        h
    }

    #[test]
    fn the_newest_match_of_the_same_shell_is_suggested() {
        let mut h = with(Kind::Cmd, &["git status", "git push", "dir", "git status"]);
        assert_eq!(h.rest_of(Kind::Cmd, "git "), Some("status"));
        assert_eq!(
            h.rest_of(Kind::Cmd, "GIT P"),
            Some("ush"),
            "cmd has no case"
        );
        assert_eq!(h.rest_of(Kind::Cmd, "git status"), None, "nothing left");
        assert_eq!(h.rest_of(Kind::Cmd, ""), None);
        assert_eq!(h.rest_of(Kind::Bash, "git "), None);
        let all: Vec<_> = h.recent(Kind::Cmd).collect();
        assert_eq!(all, ["git status", "dir", "git push"]);
        let mut h = with(Kind::Bash, &["Make"]);
        assert_eq!(h.rest_of(Kind::Bash, "ma"), None, "bash has case");
        // a boundary inside a letter is no match, and no panic
        let mut h = with(Kind::Cmd, &["cd مشروع"]);
        assert_eq!(h.rest_of(Kind::Cmd, "cd م"), Some("شروع"));
        assert_eq!(h.rest_of(Kind::Cmd, "cd x"), None);
    }

    #[test]
    fn a_command_with_a_secret_is_never_kept() {
        for secret in [
            "set API_KEY=abc",
            "mysql -u root -phunter2",
            "curl -u me:pw https://x.io",
            "git clone https://me:pw@github.com/a/b",
            "net user bob hunter2 /add",
            "gh auth login --with-token",
            "echo ghp_abcdefghij",
            "curl -H \"Authorization: x\" y",
            "docker login --password x",
            "deploy a8Kq2LmZ9xWv4RtY7bNc",
            r"net use Z: \\srv\share Hunter2 /user:DOM\bob",
            r"net use \\srv\share /user:bob Hunter2",
            "cmdkey /add:srv /user:bob /pass:Hunter2",
            "openssl enc -pass pass:x -in a",
            "plink -pw Hunter2 me@host",
            "sqlcmd -S srv -U sa -P Hunter2",
            "schtasks /create /tn x /rp Hunter2",
            "psexec \\\\srv -u bob -p Hunter2 cmd",
            "7z a -pHunter2 a.7z b",
            "rasdial office bob Hunter2",
            " echo typed after a blank",
            "echo \u{202e}x",
            "",
        ] {
            assert!(!keep(secret), "{secret:?}");
        }
        for plain in [
            "git show 1e7db38a0b1c2d3e4f5061728394a5b6c7d8e9f0",
            "cd C:\\Users\\Admin\\Bayan",
            "cargo test --release -- --ignored measure_",
            "mysql -u root -p",
            "net user",
            r"net use Z: \\srv\share /persistent:yes",
            r"net use Z: \\srv\share *",
            "net use",
            "taskkill /F /PID 1234",
            "pytest --pass-through",
            "7z x a.7z",
            "sqlcmd -S srv -E",
            "ssh -p 2222 me@host",
            "cd المشروع",
        ] {
            assert!(keep(plain), "{plain:?}");
        }
    }

    #[test]
    fn the_file_outlives_the_window_and_two_windows_share_it() {
        let dir = std::env::temp_dir().join(format!("bayan-history-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("history.txt");
        let mut a = History::new(Some(file.clone()));
        let mut b = History::new(Some(file.clone()));
        a.record(Kind::Cmd, &entered("dir"));
        b.record(Kind::Bash, &entered("ls -la"));
        a.record(Kind::Cmd, &entered("set TOKEN=1"));
        a.record(Kind::Cmd, &entered("dir"));
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "c\tdir\nb\tls -la\n"
        );
        std::fs::write(&file, "c\tdir\nrubbish\nc\tset TOKEN=1\nc\tver\nc\tdir\n").unwrap();
        let mut c = History::new(Some(file.clone()));
        assert_eq!(c.recent(Kind::Cmd).collect::<Vec<_>>(), ["dir", "ver"]);
        let long: String = (0..=2 * CAP).map(|i| format!("c\techo {i}\n")).collect();
        std::fs::write(&file, long).unwrap();
        let mut d = History::new(Some(file.clone()));
        assert_eq!(d.recent(Kind::Cmd).count(), CAP);
        let kept = std::fs::read_to_string(&file).unwrap();
        assert_eq!(kept.lines().count(), CAP);
        assert!(kept.ends_with(&format!("c\techo {}\n", 2 * CAP)));
        std::fs::remove_file(&file).unwrap();
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn a_line_edited_in_the_middle_is_kept_whole_in_cmd_only() {
        let edited = Submitted {
            typed: "git ".into(),
            rest: "status  ".into(),
        };
        let mut h = History::new(None);
        h.record(Kind::Bash, &edited);
        assert_eq!(h.recent(Kind::Bash).count(), 0);
        h.record(Kind::Cmd, &edited);
        assert_eq!(h.recent(Kind::Cmd).next(), Some("git status"));
    }

    #[test]
    fn only_shells_without_their_own_suggestions() {
        assert_eq!(Kind::of("cmd.exe /K ver"), Some(Kind::Cmd));
        assert_eq!(
            Kind::of(r"C:\PROGRA~1\Git\usr\bin\bash.exe --login -i"),
            Some(Kind::Bash)
        );
        assert_eq!(Kind::of("powershell.exe"), Some(Kind::PowerShell));
        for other in ["pwsh.exe -NoLogo", "fish", "nu.exe", "ssh.exe me@host", ""] {
            assert_eq!(Kind::of(other), None, "{other}");
        }
    }

    fn frame(bytes: &str, cols: usize) -> PaneFrame {
        let size = crate::term::TermSize { cols, rows: 4 };
        let mut t = Term::new(Config::default(), &size, VoidListener);
        let mut p: Processor = Processor::new();
        p.advance(&mut t, bytes.as_bytes());
        let mut f = PaneFrame::new();
        f.capture_grid(&t);
        f.input_at = Some((0, 4));
        f
    }

    #[test]
    fn the_typed_text_is_read_only_with_the_cursor_at_its_end() {
        assert_eq!(typed(&frame("C:\\>git ", 20)).as_deref(), Some("git "));
        assert_eq!(
            typed(&frame("C:\\>echo a long one", 10)).as_deref(),
            Some("echo a long one"),
            "wrapped"
        );
        assert_eq!(
            typed(&frame("C:\\>git st\x1b[3D", 20)),
            None,
            "in the middle"
        );
        let mut busy = frame("C:\\>git", 20);
        busy.input_at = None;
        assert_eq!(typed(&busy), None, "a program is running");
    }

    #[test]
    fn a_suggestion_is_cut_to_the_row_and_taken_by_the_word() {
        assert_eq!(shown("tatus", 5).iter().collect::<String>(), "tatus");
        assert_eq!(shown("tatus -s", 5).iter().collect::<String>(), "tatu…");
        assert!(shown("x", 0).is_empty());
        assert_eq!(word("atus -s now"), "atus");
        assert_eq!(word(" -s now"), " -s");
        assert_eq!(word("  "), "  ");
    }
}
