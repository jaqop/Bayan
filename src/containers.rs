//! The running Docker and Podman containers, each as a shell to open in a tab.
//!
//! The engine is asked only when a list of shells opens, on a thread of its
//! own, and the rows join the list when the answer comes. With no engine
//! installed nothing runs. Never in an administrator window: the program comes
//! from PATH, which a standard user can write.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::shells::{find_on_path, Shell};

/// An engine that is starting, or on a slow PC, still answers in this.
const LIMIT: Duration = Duration::from_secs(5);
/// Rows a menu can hold and still be read.
const MOST: usize = 20;
/// bash where the image has one. Not `exec bash || exec sh`: a shell ends when
/// its `exec` finds nothing.
const SHELL: &str = r#"sh -c "command -v bash >/dev/null 2>&1 && exec bash; exec sh""#;

/// Every running container, by engine. Blocks; call it off the window's thread.
pub fn running() -> Vec<Shell> {
    let engines = [
        (
            "Docker",
            "docker",
            r"Docker\Docker\resources\bin\docker.exe",
        ),
        ("Podman", "podman", r"RedHat\Podman\podman.exe"),
    ];
    let mut all = Vec::new();
    for (label, prog, installed) in engines {
        if let Some(exe) = find_on_path(prog).or_else(|| program_file(installed)) {
            all.extend(names(&exe).iter().map(|name| shell(label, &exe, name)));
        }
    }
    all.truncate(MOST);
    all
}

fn program_file(rest: &str) -> Option<PathBuf> {
    let exe = Path::new(&std::env::var_os("ProgramFiles")?).join(rest);
    (exe.is_absolute() && exe.is_file()).then_some(exe)
}

fn names(exe: &Path) -> Vec<String> {
    let mut ask = std::process::Command::new(exe);
    ask.args(["ps", "--format", "{{.Names}}"]);
    if let Some(dir) = crate::win32::system32_dir() {
        ask.current_dir(dir);
    }
    match crate::process::run_with_timeout(ask, LIMIT) {
        Some(out) if out.status.success() => parse(&String::from_utf8_lossy(&out.stdout)),
        _ => Vec::new(),
    }
}

/// The names the engines themselves allow. Anything else could read as an
/// option or as more than one argument.
fn parse(out: &str) -> Vec<String> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
    out.lines()
        .map(str::trim)
        .filter(|name| name.len() <= 128 && name.chars().all(allowed))
        .filter(|name| name.starts_with(|c: char| c.is_ascii_alphanumeric()))
        .map(str::to_string)
        .collect()
}

fn shell(engine: &str, exe: &Path, name: &str) -> Shell {
    Shell {
        name: format!("{engine} · {name}"),
        command: format!("\"{}\" exec -it {name} {SHELL}", exe.display()),
        ..Shell::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_name_the_engine_allows_becomes_a_row() {
        let out = "web-1\r\nmy_db.2\n\n--privileged\na b\nx\"y\nerror: no engine\n";
        assert_eq!(parse(out), ["web-1", "my_db.2"]);
    }

    #[test]
    fn a_container_opens_as_one_command_with_whole_arguments() {
        let exe = Path::new(r"C:\Program Files\Docker\docker.exe");
        let shell = shell("Docker", exe, "web-1");
        assert_eq!(shell.name, "Docker · web-1");
        let (program, args) = crate::term::split_command(&shell.command);
        assert_eq!(program, r"C:\Program Files\Docker\docker.exe");
        assert_eq!(args[..5], ["exec", "-it", "web-1", "sh", "-c"]);
        assert!(args[5].ends_with("exec bash; exec sh"));
        assert_eq!(args.len(), 6);
        // closing its tab asks first, as for any program
        assert!(crate::keep::is_program(&shell.command));
    }
}
