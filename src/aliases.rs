//! One list of command aliases for every shell: `"aliases"` in config.json,
//! or `alias gs=git status` typed in the command palette.
//!
//! A value is a command line. `$1`..`$9` and `$*` stand for the arguments,
//! as in cmd's own macros, and a value with neither gets the arguments at its
//! end. cmd takes the list as doskey macros, bash and zsh and PowerShell as
//! functions, each built when a tab opens. An administrator tab gets none:
//! config.json is a file any program of the user can write.
//!
//! A value one shell cannot parse (`&&` in Windows PowerShell) is left out of
//! that shell and stops nothing else.

use std::collections::BTreeMap;

use crate::shellint::{Plan, ShellKind};

pub type Aliases = BTreeMap<String, String>;

/// The variable that hands cmd the macro file. Its value carries the quotes,
/// because the `/K` line itself can hold none (`shellint::cmd_setup`).
pub(crate) const FILE_ENV: &str = "BAYAN_ALIASES";
const CMD_FILE: &str = "aliases.txt";

/// Words that are syntax in one of the shells.
const RESERVED: &str = "if then else elif fi do done case esac while until for foreach in \
    function select time exit return break continue switch try catch throw";

/// `alias gs=git status`, or without the word. An empty value removes.
pub fn parse(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    let line = line.strip_prefix("alias ")?;
    let (name, value) = line.split_once('=')?;
    let (name, value) = (name.trim(), value.trim());
    // bash habit: alias gs='git status'
    let value = ['\'', '"']
        .iter()
        .find_map(|&q| value.strip_prefix(q)?.strip_suffix(q))
        .filter(|inner| !inner.contains(['\'', '"']))
        .unwrap_or(value);
    (valid_name(name) && (value.is_empty() || valid_value(value)))
        .then(|| (name.to_string(), value.to_string()))
}

fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len())
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        && !RESERVED
            .split_whitespace()
            .any(|word| word.eq_ignore_ascii_case(name))
}

fn valid_value(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 1024 && !value.chars().any(char::is_control)
}

fn usable(list: &Aliases) -> impl Iterator<Item = (&str, &str)> {
    list.iter()
        .filter(|(name, value)| valid_name(name) && valid_value(value))
        .map(|(name, value)| (name.as_str(), value.trim()))
}

enum Piece<'a> {
    Text(&'a str),
    All,
    Nth(char),
}

/// Rewrite `$*` and `$1`..`$9`. `write` is told whether it is inside double
/// quotes. Inside single quotes bash would not expand anything, so neither
/// does this.
fn expand(value: &str, mut write: impl FnMut(&mut String, Piece<'_>, bool)) -> String {
    let mut out = String::new();
    let mut quoted = false;
    let mut single_until = 0;
    let mut takes_args = false;
    let mut from = 0;
    let bytes = value.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            _ if i < single_until => {
                i += 1;
                continue;
            }
            b'"' => quoted = !quoted,
            // one with no partner is an apostrophe
            b'\'' if !quoted => {
                let close = value[i + 1..].find('\'');
                single_until = close.map_or(0, |n| i + 1 + n);
            }
            _ => {}
        }
        let piece = match (bytes[i], bytes.get(i + 1)) {
            (b'$', Some(b'*')) => Piece::All,
            (b'$', Some(&d @ b'1'..=b'9')) => Piece::Nth(d as char),
            _ => {
                i += 1;
                continue;
            }
        };
        write(&mut out, Piece::Text(&value[from..i]), quoted);
        write(&mut out, piece, quoted);
        takes_args = true;
        i += 2;
        from = i;
    }
    write(&mut out, Piece::Text(&value[from..]), quoted);
    if !takes_args {
        out.push(' ');
        write(&mut out, Piece::All, false);
    }
    out
}

fn doskey(list: &Aliases) -> String {
    usable(list)
        .map(|(name, value)| {
            let body = expand(value, |out, piece, _| match piece {
                // `$t`, `$b`, `$g` and `$l` mean something to doskey
                Piece::Text(text) => out.push_str(&text.replace('$', "$$")),
                Piece::All => out.push_str("$*"),
                Piece::Nth(d) => out.extend(['$', d]),
            });
            format!("{name}={body}\r\n")
        })
        .collect()
}

fn names_itself(name: &str, value: &str) -> bool {
    value
        .split_whitespace()
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case(name))
}

/// bash and zsh. `eval` keeps a value that does not parse from ending the
/// startup file, which still has the prompt marks to set.
fn posix(list: &Aliases) -> String {
    let mut out = String::from("\n# Aliases from Bayan's config.json\n");
    for (name, value) in usable(list) {
        let body = expand(value, |out, piece, quoted| match (piece, quoted) {
            (Piece::Text(text), _) => out.push_str(text),
            (Piece::All, false) => out.push_str("\"$@\""),
            (Piece::All, true) => out.push_str("$*"),
            (Piece::Nth(d), false) => out.push_str(&format!("\"${d}\"")),
            (Piece::Nth(d), true) => out.extend(['$', d]),
        });
        let real = if names_itself(name, value) {
            "command "
        } else {
            ""
        };
        let function = format!("function {name} {{\n{real}{body}\n}}").replace('\'', r"'\''");
        out.push_str(&format!(
            "unalias -- {name} 2>/dev/null\neval '{function}' 2>/dev/null\n"
        ));
    }
    out
}

/// A word such as `C:\src\$1` in double quotes, because PowerShell reads an
/// index into `$args` in the middle of a bare word as text.
fn quote_glued(value: &str) -> String {
    let mut out = String::new();
    // where a command stands, a quoted word would only be printed
    let mut command = true;
    let mut quote = None;
    for word in value.split_inclusive(' ') {
        let open = quote.is_some();
        for c in word.chars() {
            match quote {
                Some(q) if q == c => quote = None,
                None if matches!(c, '"' | '\'') => quote = Some(c),
                _ => {}
            }
        }
        let text = word.trim_end();
        let takes = |n: usize| {
            text.as_bytes()
                .get(n + 1)
                .is_some_and(|b| b"*123456789".contains(b))
        };
        let glued = text.len() > 2 && text.match_indices('$').any(|(n, _)| takes(n));
        if !open && !command && glued && !text.contains(['"', '\'', '(', ')', '{', '}', ';', '|']) {
            out.push_str(&format!("\"{text}\"{}", &word[text.len()..]));
        } else {
            out.push_str(word);
        }
        if !text.is_empty() {
            command = !open && text.ends_with(['|', ';', '&', '{', '(']);
        }
    }
    out
}

/// Windows refuses a command line above 32,767 characters, and the rest of
/// the script has to fit too.
const PS_ROOM: usize = 24_000;

/// Defines one alias. A PowerShell alias wins over a function of the same name
/// (`ls`), so that one goes first. `$o`: the value starts with its own name,
/// so it needs a program or a cmdlet of that name behind it. Without one
/// (`ls`, `cd`) PowerShell's own meaning stays. `alias:..` is the provider's
/// path for every alias there is, so a name of dots never reaches Remove-Item.
const PS_DEFINE: &str = " $__by_a={param($n,$b,$o)try{\
if($o -and -not(Get-Command $n -CommandType Application,Cmdlet -ErrorAction Ignore)){return};\
if($n -match '[^.]'){Remove-Item ('alias:'+$n) -Force -ErrorAction Ignore};\
. ([scriptblock]::Create('function global:'+$n+'{'+$b+'}'))}catch{}};";

/// Appended to the `-Command` script.
pub(crate) fn powershell(list: &Aliases) -> String {
    let mut out = String::new();
    // a double quote goes out as two characters
    let mut room = PS_ROOM;
    for (name, value) in usable(list) {
        let body = expand(&quote_glued(value), |out, piece, quoted| {
            match (piece, quoted) {
                (Piece::Text(text), _) => out.push_str(text),
                (Piece::All, false) => out.push_str("@args"),
                (Piece::All, true) => out.push_str("$args"),
                (Piece::Nth(d), quoted) => {
                    let n = d as u8 - b'1';
                    out.push_str(&if quoted {
                        format!("$($args[{n}])")
                    } else {
                        format!("$args[{n}]")
                    });
                }
            }
        });
        let own = names_itself(name, value);
        let body = if own {
            format!(
                "& (Get-Command {name} -CommandType Application,Cmdlet -TotalCount 1){}",
                &body[name.len()..]
            )
        } else {
            body
        };
        let define = format!(
            ". $__by_a '{name}' '{}' {};",
            body.replace('\'', "''"),
            i32::from(own)
        );
        let long = define.encode_utf16().count() + define.matches('"').count();
        let Some(left) = room.checked_sub(long) else {
            break;
        };
        room = left;
        out.push_str(&define);
    }
    if out.is_empty() {
        return out;
    }
    // dot-sourced, so what it sets is taken out again
    format!("{PS_DEFINE}{out}Remove-Variable __by_a,n,b,o -ErrorAction Ignore;")
}

/// Add the list to a shell about to start. Never for an administrator's.
pub(crate) fn add_to(plan: &mut Plan, list: &Aliases, elevated: bool) {
    if elevated || usable(list).next().is_none() {
        return;
    }
    match plan.kind {
        ShellKind::Cmd => {
            plan.files.push((CMD_FILE.into(), doskey(list)));
            plan.path_env.push((FILE_ENV.into(), CMD_FILE.into()));
            // by its full path: cmd looks in the current folder first
            let load = format!(r"&%SystemRoot%\System32\doskey.exe /macrofile=%{FILE_ENV}%");
            let after = crate::shellint::cmd_setup();
            if let Some(arg) = plan.args.iter_mut().find(|arg| arg.starts_with(&after)) {
                arg.insert_str(after.len(), &load);
            }
        }
        ShellKind::Bash | ShellKind::Wsl => {
            let text = posix(list);
            for (path, body) in &mut plan.files {
                if path == "bash.sh" || path == "zsh/.zshrc" {
                    body.push_str(&text);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(pairs: &[(&str, &str)]) -> Aliases {
        pairs
            .iter()
            .map(|(n, v)| (n.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn a_line_typed_in_the_palette_becomes_an_alias() {
        let ok = |line: &str| parse(line).map(|(n, v)| format!("{n}|{v}"));
        assert_eq!(ok("alias gs=git status"), Some("gs|git status".into()));
        assert_eq!(ok("alias gs='git status'"), Some("gs|git status".into()));
        assert_eq!(ok("alias ..=cd .."), Some("..|cd ..".into()));
        assert_eq!(ok("alias gs="), Some("gs|".into()), "empty removes");
        for bad in [
            "gs=git status",
            "alias a b=c",
            "alias a&calc=x",
            "alias if=x",
            "alias =x",
            "alias -x=y",
            "alias gs",
        ] {
            assert_eq!(ok(bad), None, "{bad}");
        }
    }

    #[test]
    fn arguments_reach_every_shell() {
        let l = list(&[
            ("gs", "git status"),
            ("gc", "git commit -m \"$1\""),
            ("two", "echo $2 $1"),
            ("all", "echo [$*] $HOME"),
        ]);
        assert_eq!(
            doskey(&l),
            "all=echo [$*] $$HOME\r\ngc=git commit -m \"$1\"\r\n\
             gs=git status $*\r\ntwo=echo $2 $1\r\n"
        );
        let sh = posix(&l);
        assert!(sh.contains("git status \"$@\"\n"), "{sh}");
        assert!(sh.contains("git commit -m \"$1\"\n"), "{sh}");
        assert!(sh.contains("echo \"$2\" \"$1\"\n"), "{sh}");
        let ps = powershell(&l);
        assert!(ps.contains("'git status @args'"), "{ps}");
        assert!(ps.contains("'git commit -m \"$($args[0])\"'"), "{ps}");
        assert!(ps.contains("'echo $args[1] $args[0]'"), "{ps}");
    }

    #[test]
    fn a_dollar_in_single_quotes_belongs_to_the_program() {
        let l = list(&[("col", "awk '{print $1}'"), ("it", "echo don't $1")]);
        assert_eq!(
            doskey(&l),
            "col=awk '{print $$1}' $*\r\nit=echo don't $1\r\n"
        );
        assert!(
            posix(&l).contains(r"awk '\''{print $1}'\'' "),
            "{}",
            posix(&l)
        );
        assert!(powershell(&l).contains("awk ''{print $1}'' @args"));
    }

    #[test]
    fn an_argument_inside_a_word_reaches_powershell_whole() {
        for (value, want) in [
            (r"cd C:\src\$1", r#"cd "C:\src\$1""#),
            (
                "docker run -p $1:80 nginx",
                r#"docker run -p "$1:80" nginx"#,
            ),
            ("git log --author=$1 $2", r#"git log "--author=$1" $2"#),
            ("echo $1 | grep a$2", r#"echo $1 | grep "a$2""#),
            ("$1x a", "$1x a"),
            ("say \"a b$1\" 'c d$1'", "say \"a b$1\" 'c d$1'"),
            ("% { $_.a($1) }", "% { $_.a($1) }"),
        ] {
            assert_eq!(quote_glued(value), want);
        }
    }

    #[test]
    fn a_long_list_still_starts_powershell() {
        let l: Aliases = (0..400)
            .map(|i| (format!("a{i}"), "echo \"$1\" ".repeat(20)))
            .collect();
        let script = powershell(&l);
        assert!(script.len() + script.matches('"').count() < 25_000);
        assert!(script.contains("'a0'") && script.ends_with("Ignore;"));
        // a list of a usual length goes in whole
        let l: Aliases = (0..300)
            .map(|i| (format!("a{i}"), "git commit -m x".into()))
            .collect();
        assert_eq!(powershell(&l).matches("git commit").count(), 300);
    }

    #[test]
    fn a_bad_entry_is_left_out_and_a_quote_cannot_break_out() {
        let l = list(&[
            ("a;b", "x"),
            ("ok", "echo 'hi'"),
            ("nl", "echo a\nb"),
            ("none", "  "),
        ]);
        assert_eq!(doskey(&l), "ok=echo 'hi' $*\r\n");
        assert!(posix(&l).contains(r"echo '\''hi'\''"));
        assert!(powershell(&l).contains("echo ''hi''"));
    }

    #[test]
    fn an_administrator_shell_gets_none() {
        let l = list(&[("gs", "git status")]);
        for command in ["cmd.exe", r"C:\Program Files\Git\usr\bin\bash.exe -i"] {
            let before = crate::shellint::plan(command, true, false, "n0nce").unwrap();
            let mut plan = before.clone();
            add_to(&mut plan, &l, true);
            assert_eq!(plan, before);
            add_to(&mut plan, &Aliases::new(), false);
            assert_eq!(plan, before, "an empty list changes nothing");
            add_to(&mut plan, &l, false);
            assert_ne!(plan, before);
        }
    }

    /// The generated text, run by the real shells.
    fn run(program: &std::path::Path, args: &[&str]) -> String {
        let out = std::process::Command::new(program)
            .args(args)
            .output()
            .expect("run the shell");
        String::from_utf8_lossy(&out.stdout).replace('\r', "")
    }

    #[test]
    fn bash_runs_them() {
        let Some(bash) = crate::shellint::find_real_bash() else {
            assert!(std::env::var_os("GITHUB_ACTIONS").is_none(), "Git Bash");
            return;
        };
        let l = list(&[
            ("..", "echo up"),
            ("bad", "echo \"open"),
            ("hi", "echo 'a b' $2 \"<$1>\""),
            ("printf", "printf '%s,'"),
            ("say", "echo"),
        ]);
        let script = format!(
            "alias say=false\n{}\nhi 'x  y' z\nsay 'p  q' r\n..\nprintf 1 2\n",
            posix(&l)
        );
        // a file, as the pane has it: `-c` parses aliases differently
        let path = std::env::temp_dir().join(format!("bayan-alias-{}.sh", std::process::id()));
        std::fs::write(&path, script).unwrap();
        let out = run(&bash, &["-O", "expand_aliases", &path.to_string_lossy()]);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(out, "a b z <x  y>\np  q r\nup\n1,2,");
    }

    /// The whole way for cmd: the plan, the file, the `/K` line, a console.
    #[cfg(windows)]
    #[test]
    fn cmd_runs_them() {
        use portable_pty::{native_pty_system, CommandBuilder, PtySize};
        use std::io::{Read, Write};
        let l = list(&[("hi", "echo [$2-$1]"), ("..", "echo up"), ("say", "echo")]);
        let policy = crate::shellint::Policy {
            enabled: true,
            elevated: false,
            nonce: "n0nce".into(),
        };
        let ready = crate::shellint::prepare("cmd.exe", None, policy, &l).unwrap();
        let pair = native_pty_system()
            .openpty(PtySize {
                rows: 30,
                cols: 100,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut command = CommandBuilder::new(&ready.program);
        command.args(&ready.args);
        for (key, value) in &ready.env {
            command.env(key, value);
        }
        let mut child = pair.slave.spawn_command(command).unwrap();
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().unwrap();
        let mut writer = pair.master.take_writer().unwrap();
        let (send, output) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                if send.send(buf[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        let mut seen = String::new();
        let mut wait = |writer: &mut Box<dyn Write + Send>, what: &str| {
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while !seen.contains(what) {
                let left = end.saturating_duration_since(std::time::Instant::now());
                let Ok(bytes) = output.recv_timeout(left) else {
                    panic!("no {what:?} in {seen:?}");
                };
                let text = String::from_utf8_lossy(&bytes).into_owned();
                // ConPTY asks where the cursor is before it shows anything
                if text.contains("\x1b[6n") {
                    writer.write_all(b"\x1b[1;1R").unwrap();
                }
                seen.push_str(&text);
            }
            // one read can hold the next answer as well
            let end = seen.find(what).unwrap() + what.len();
            seen.drain(..end);
        };
        wait(&mut writer, "]133;B");
        for (typed, printed) in [("hi a b\r", "[b-a]"), ("..\r", "up"), ("say p q\r", "p q")] {
            writer.write_all(typed.as_bytes()).unwrap();
            // the echo of the typed line, then its output on a new one
            wait(&mut writer, printed);
            wait(&mut writer, "]133;B");
        }
        let _ = child.kill();
        let _ = child.wait();
    }

    #[test]
    fn powershell_runs_them() {
        let l = list(&[
            ("..", "echo up"),
            ("bad", "echo \"open"),
            ("hi", "echo 'a b' $2 \"<$1>\""),
            ("ls", "echo mine"),
            // no program behind it: PowerShell's own meaning stays
            ("gcm", "gcm -x"),
            ("tag", "echo <$1>.txt"),
            ("Get-Date", "Get-Date -Year 1999 -Format $1"),
        ]);
        let script = format!(
            "{} hi 'x  y' z; ls q; ..; (Get-Alias).Count -gt 50; (gcm gcm).CommandType; tag 'p q'; Get-Date yyyy; Test-Path variable:n",
            powershell(&l)
        );
        let shell = std::path::Path::new("powershell.exe");
        let out = run(
            shell,
            &["-NoProfile", "-NonInteractive", "-Command", &script],
        );
        assert_eq!(
            out,
            "a b\nz\n<x  y>\nmine\nq\nup\nTrue\nAlias\n<p q>.txt\n1999\nFalse\n"
        );
    }
}
