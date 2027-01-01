//! The build, test and run commands of the project a pane stands in, read from
//! the files that already name them: `package.json`, `.vscode/tasks.json`,
//! `Cargo.toml` and CMake's presets.
//!
//! Reading is all that happens here. Nothing of the project runs until the
//! user picks a row, and then its command is written at a prompt, where Enter
//! is still theirs to press. Every file passes the gate of a new tab's folder
//! (`git_refs::under`), and the list is read on its own thread when it opens.

use serde_json::Value;

/// A `package.json` or `tasks.json` past this is not one written by hand.
const MAX_FILE: u64 = 1024 * 1024;
const MOST: usize = 300;
/// Folders looked at, from the pane's own up to the top of the repository.
const MAX_UP: usize = 16;
const MAX_COMMAND: usize = 1000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    /// What the project calls it, or the command itself.
    pub title: String,
    /// What it does, when the title does not say so.
    pub detail: String,
    pub command: String,
    /// The folder it has to run in.
    pub folder: String,
}

/// A project's files, by folder and name.
trait Files {
    fn text(&self, dir: &str, name: &str) -> Option<String>;
    fn has(&self, dir: &str, name: &str) -> bool;
}

struct Disk;

impl Files for Disk {
    fn text(&self, dir: &str, name: &str) -> Option<String> {
        crate::git_refs::read(&crate::git_refs::under(dir, name)?, MAX_FILE)
    }
    fn has(&self, dir: &str, name: &str) -> bool {
        crate::git_refs::under(dir, name).is_some()
    }
}

/// The tasks of the project `folder` is in. Blocks on the disk; call it off
/// the window's thread.
pub fn read(folder: &str) -> Vec<Task> {
    crate::term::accept_local_cwd(folder).map_or_else(Vec::new, |folder| collect(&folder, &Disk))
}

/// Each kind of file counts where it is nearest, as it does for its own tool.
fn collect(folder: &str, files: &impl Files) -> Vec<Task> {
    let dirs = upward(folder, files);
    let nearest = |name: &str| {
        let mut dirs = dirs.iter();
        dirs.find_map(|dir| files.text(dir, name).map(|text| (*dir, text)))
    };
    let mut all = Vec::new();
    if let Some((dir, text)) = nearest(r".vscode\tasks.json") {
        all.extend(vscode(dir, &text));
    }
    // npm and cargo look upward by themselves, so these run where the pane is
    if let Some((_, text)) = nearest("package.json") {
        all.extend(scripts(folder, &text, runner(&dirs, &text, files)));
    }
    if let Some((dir, text)) = nearest("Cargo.toml") {
        let runs = files.has(dir, r"src\main.rs") || text.contains("[[bin]]");
        all.extend(cargo(folder, runs));
    }
    let preset = |dir: &&str| {
        let of = |name| files.text(dir, name);
        let texts = [of("CMakePresets.json"), of("CMakeUserPresets.json")];
        (texts.iter().any(Option::is_some)).then(|| {
            let texts = texts.iter().flatten();
            (texts.flat_map(|text| presets(dir, text))).collect::<Vec<_>>()
        })
    };
    if let Some(found) = dirs.iter().find_map(preset).filter(|f| !f.is_empty()) {
        all.extend(found);
    } else if let Some(dir) = dirs.iter().find(|dir| files.has(dir, "CMakeLists.txt")) {
        all.extend(cmake(dir, dirs.iter().rev(), files));
    }
    all.retain(|task| sound(&task.command) && !task.title.trim().is_empty());
    all.truncate(MOST);
    all
}

/// The folder and those above it, as far as the one that holds `.git`.
fn upward<'a>(folder: &'a str, files: &impl Files) -> Vec<&'a str> {
    let mut dirs = vec![folder];
    let mut at = folder;
    while dirs.len() < MAX_UP && at.len() > 3 && !files.has(at, ".git") {
        let Some(cut) = at.rfind('\\') else { break };
        // the root of a drive keeps its backslash
        at = &at[..if cut == 2 { 3 } else { cut }];
        dirs.push(at);
    }
    dirs
}

/// One line that can be typed. Anything that would press Enter by itself, or
/// that does not look like what it is, is left out.
fn sound(command: &str) -> bool {
    !command.trim().is_empty()
        && command.chars().count() <= MAX_COMMAND
        && !command.chars().any(crate::link::is_forbidden_in_path)
}

/// A script or preset name that stays one word in every shell.
fn plain(name: &str) -> bool {
    !name.starts_with('-')
        && !name.is_empty()
        && (name.chars())
            .all(|c| c.is_alphanumeric() || matches!(c, ':' | '.' | '_' | '-' | '/' | '@' | '+'))
}

fn task(folder: &str, command: String) -> Task {
    Task {
        title: command.clone(),
        detail: String::new(),
        command,
        folder: folder.to_string(),
    }
}

/// The package manager the project itself uses, told by its lock file.
fn runner(dirs: &[&str], package: &str, files: &impl Files) -> &'static str {
    let named: Option<Value> = serde_json::from_str(bare(package)).ok();
    let named = named.and_then(|v| Some(v.get("packageManager")?.as_str()?.to_string()));
    for (tool, locks) in [
        ("pnpm", &["pnpm-lock.yaml"][..]),
        ("yarn", &["yarn.lock"]),
        ("bun", &["bun.lock", "bun.lockb"]),
    ] {
        let wanted = |n: &String| n.split('@').next() == Some(tool);
        let locked = || {
            let here = |dir: &&str| locks.iter().any(|lock| files.has(dir, lock));
            dirs.iter().any(here)
        };
        if named.as_ref().map_or_else(locked, wanted) {
            return tool;
        }
    }
    "npm"
}

fn scripts(folder: &str, text: &str, tool: &str) -> Vec<Task> {
    let Ok(package) = serde_json::from_str::<Value>(bare(text)) else {
        return Vec::new();
    };
    let Some(scripts) = package.get("scripts").and_then(Value::as_object) else {
        return Vec::new();
    };
    (scripts.iter())
        .filter(|(name, _)| plain(name))
        .map(|(name, body)| Task {
            detail: body.as_str().unwrap_or_default().to_string(),
            ..task(folder, format!("{tool} run {name}"))
        })
        .collect()
}

fn cargo(folder: &str, runs: bool) -> Vec<Task> {
    let mut all = vec!["cargo build", "cargo test", "cargo check"];
    if runs {
        all.insert(1, "cargo run");
    }
    all.push("cargo build --release");
    (all.iter().map(|c| task(folder, c.to_string()))).collect()
}

/// A CMake project with no presets: build in `build`, its usual place. The
/// topmost list file is the project's; the ones below it are its parts.
fn cmake<'a>(
    nearest: &str,
    top_down: impl Iterator<Item = &'a &'a str>,
    files: &impl Files,
) -> Vec<Task> {
    let mut dirs = top_down.copied();
    let top = dirs.find(|dir| files.has(dir, "CMakeLists.txt"));
    let all = [
        "cmake -S . -B build",
        "cmake --build build",
        "ctest --test-dir build",
    ];
    (all.iter()
        .map(|c| task(top.unwrap_or(nearest), c.to_string())))
    .collect()
}

fn presets(folder: &str, text: &str) -> Vec<Task> {
    let Ok(file) = serde_json::from_str::<Value>(bare(text)) else {
        return Vec::new();
    };
    let mut all = Vec::new();
    for (list, command) in [
        ("configurePresets", "cmake --preset"),
        ("buildPresets", "cmake --build --preset"),
        ("testPresets", "ctest --preset"),
    ] {
        let list = file.get(list).and_then(Value::as_array);
        for preset in list.into_iter().flatten() {
            let hidden = preset.get("hidden").and_then(Value::as_bool) == Some(true);
            let name = preset.get("name").and_then(Value::as_str);
            let Some(name) = name.filter(|name| !hidden && plain(name)) else {
                continue;
            };
            let shown = preset.get("displayName").and_then(Value::as_str);
            all.push(Task {
                detail: shown.unwrap_or_default().to_string(),
                ..task(folder, format!("{command} {name}"))
            });
        }
    }
    all
}

/// VS Code's own file. A task that asks for input, or that leans on an
/// extension, is VS Code's alone and is left out.
fn vscode(folder: &str, text: &str) -> Vec<Task> {
    let Ok(file) = serde_json::from_str::<Value>(&without_comments(bare(text))) else {
        return Vec::new();
    };
    let tasks = file.get("tasks").and_then(Value::as_array);
    (tasks.into_iter().flatten())
        .filter_map(|t| vscode_task(folder, &file, t))
        .collect()
}

fn vscode_task(folder: &str, file: &Value, entry: &Value) -> Option<Task> {
    // the task's own word first, for Windows and then for all
    let find = |key: &str| {
        let windows = |v: &'_ Value| v.get("windows").and_then(|w| w.get(key)).cloned();
        windows(entry)
            .or_else(|| entry.get(key).cloned())
            .or_else(|| windows(file))
            .or_else(|| file.get(key).cloned())
    };
    let word = |v: &Value| {
        // {"value": "a b", "quoting": "strong"}
        let text = v.as_str().or_else(|| v.get("value")?.as_str())?;
        fill_in(text, folder)
    };
    let kind = find("type");
    let kind = kind.as_ref().and_then(Value::as_str).unwrap_or("process");
    let args: Vec<String> = match find("args") {
        Some(Value::Array(args)) => args.iter().map(word).collect::<Option<_>>()?,
        _ => Vec::new(),
    };
    let command = match kind {
        "shell" | "process" => {
            let program = word(&find("command")?)?;
            // without arguments a shell's command is a whole line already
            if kind == "shell" && args.is_empty() {
                program
            } else {
                one_word(&program)?
            }
        }
        "npm" => {
            let script = entry.get("script")?.as_str().filter(|s| plain(s))?;
            format!("npm run {script}")
        }
        "cargo" => {
            let command = entry.get("command")?.as_str().filter(|s| plain(s))?;
            format!("cargo {command}")
        }
        _ => return None,
    };
    let mut line = command;
    for arg in &args {
        line.push(' ');
        line.push_str(&one_word(arg)?);
    }
    let cwd = find("options").and_then(|o| o.get("cwd").cloned());
    let folder = match cwd.as_ref().and_then(Value::as_str) {
        Some(cwd) => {
            let cwd = fill_in(cwd, folder)?;
            let whole = cwd.as_bytes().get(1) == Some(&b':');
            let cwd = if whole {
                cwd
            } else {
                format!("{}\\{cwd}", folder.trim_end_matches('\\'))
            };
            crate::term::accept_local_cwd(&cwd)?
        }
        None => folder.to_string(),
    };
    let name = entry.get("label").or_else(|| entry.get("taskName"));
    let name = name.and_then(Value::as_str).unwrap_or(&line).to_string();
    Some(Task {
        detail: if name == line {
            String::new()
        } else {
            line.clone()
        },
        title: name,
        command: line,
        folder,
    })
}

/// One argument of a line: quoted when it has a blank. A quote inside one
/// reads differently in every shell, so that task is left to VS Code.
fn one_word(text: &str) -> Option<String> {
    if !text.contains(char::is_whitespace) && !text.is_empty() {
        return Some(text.to_string());
    }
    (!text.contains('"')).then(|| format!("\"{text}\""))
}

/// VS Code's variables that mean something here; `None` for any other.
fn fill_in(text: &str, folder: &str) -> Option<String> {
    let name = folder.rsplit('\\').next().unwrap_or(folder);
    let text = (text.replace("${workspaceFolder}", folder))
        .replace("${workspaceRoot}", folder)
        .replace("${workspaceFolderBasename}", name)
        .replace("${pathSeparator}", "\\")
        .replace("${/}", "\\");
    (!text.contains("${")).then_some(text)
}

/// PowerShell takes a quoted program for a string unless it is told to run it.
pub fn for_powershell(command: &str) -> String {
    let call = if command.starts_with('"') { "& " } else { "" };
    format!("{call}{command}")
}

fn bare(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// JSON as VS Code writes it: with comments, and a comma after the last entry.
fn without_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text.chars().peekable();
    let mut quoted = false;
    while let Some(c) = rest.next() {
        match c {
            '\\' if quoted => {
                out.push(c);
                out.extend(rest.next());
            }
            '"' => {
                quoted = !quoted;
                out.push(c);
            }
            '/' if !quoted && rest.peek() == Some(&'/') => {
                while rest.next_if(|c| *c != '\n').is_some() {}
            }
            '/' if !quoted && rest.peek() == Some(&'*') => {
                rest.next();
                let mut star = false;
                for c in rest.by_ref() {
                    if star && c == '/' {
                        break;
                    }
                    star = c == '*';
                }
            }
            ']' | '}' if !quoted => {
                let kept = out.trim_end();
                if let Some(kept) = kept.strip_suffix(',') {
                    out.truncate(kept.len());
                }
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    struct Fake(HashMap<String, &'static str>);

    impl Files for Fake {
        fn text(&self, dir: &str, name: &str) -> Option<String> {
            let path = format!("{}\\{name}", dir.trim_end_matches('\\'));
            self.0.get(&path).map(|t| t.to_string())
        }
        fn has(&self, dir: &str, name: &str) -> bool {
            self.text(dir, name).is_some()
        }
    }

    fn files(list: &[(&str, &'static str)]) -> Fake {
        Fake(list.iter().map(|(p, t)| (p.to_string(), *t)).collect())
    }

    fn commands(tasks: &[Task]) -> Vec<(&str, &str)> {
        (tasks.iter())
            .map(|t| (t.command.as_str(), t.folder.as_str()))
            .collect()
    }

    #[test]
    fn scripts_run_with_the_projects_own_package_manager() {
        let package = r#"{"scripts":{"dev":"vite","test:unit":"vitest","a & calc":"x","-g":"x"}}"#;
        let at = r"C:\w\app\src";
        let npm = files(&[(r"C:\w\app\package.json", package), (r"C:\w\.git", "")]);
        let got = collect(at, &npm);
        // npm finds the file above by itself
        let want = [("npm run dev", at), ("npm run test:unit", at)];
        assert_eq!(commands(&got), want);
        assert_eq!(got[0].detail, "vite");
        let pnpm = files(&[
            (r"C:\w\app\package.json", package),
            (r"C:\w\pnpm-lock.yaml", ""),
            (r"C:\w\.git", ""),
        ]);
        assert_eq!(collect(at, &pnpm)[0].command, "pnpm run dev");
        let named = r#"{"packageManager":"yarn@4.1.0","scripts":{"dev":"vite"}}"#;
        let yarn = files(&[(r"C:\w\package.json", named), (r"C:\w\bun.lock", "")]);
        assert_eq!(collect(r"C:\w", &yarn)[0].command, "yarn run dev");
    }

    #[test]
    fn nothing_above_the_repository_is_read() {
        let above = files(&[
            (r"C:\package.json", r#"{"scripts":{"x":"y"}}"#),
            (r"C:\w\.git", ""),
        ]);
        assert!(collect(r"C:\w\src", &above).is_empty());
        let none = files(&[(r"C:\package.json", r#"{"scripts":{"x":"y"}}"#)]);
        assert_eq!(collect(r"C:\w\src", &none).len(), 1);
        assert_eq!(upward(r"C:\w\src", &none), [r"C:\w\src", r"C:\w", r"C:\"]);
    }

    #[test]
    fn vs_codes_file_is_read_with_its_comments_and_variables() {
        let text = r#"// made by hand
        { "version": "2.0.0", /* all */
          "tasks": [
            { "label": "Build app", "type": "shell", "command": "msbuild",
              "args": ["${workspaceFolder}\\My App.sln", {"value":"/m","quoting":"strong"}], },
            { "label": "Line", "type": "shell", "command": "echo \"// not a comment\" && dir" },
            { "label": "Run", "type": "process", "command": "C:\\Program Files\\x.exe",
              "options": {"cwd": "out/bin"} },
            { "label": "Here", "type": "shell", "command": "make",
              "windows": {"command": "nmake"} },
            { "label": "Asks", "type": "shell", "command": "x ${input:name}" },
            { "label": "Two", "type": "shell", "command": "a\nb" },
            { "label": "Spoof", "type": "shell", "command": "a \u202e b" },
            { "label": "Group", "dependsOn": ["Build app"] },
            { "type": "npm", "script": "start" },
            { "type": "gulp", "task": "x" },
          ], }"#;
        let got = collect(r"C:\w", &files(&[(r"C:\w\.vscode\tasks.json", text)]));
        let want = [
            (r#"msbuild "C:\w\My App.sln" /m"#, r"C:\w"),
            (r#"echo "// not a comment" && dir"#, r"C:\w"),
            (r#""C:\Program Files\x.exe""#, r"C:\w\out\bin"),
            ("nmake", r"C:\w"),
            ("npm run start", r"C:\w"),
        ];
        assert_eq!(commands(&got), want);
        assert_eq!(got[0].title, "Build app");
        assert_eq!(
            for_powershell(&got[2].command),
            r#"& "C:\Program Files\x.exe""#
        );
        assert_eq!(for_powershell("nmake"), "nmake");
    }

    #[test]
    fn cmake_presets_win_over_the_plain_commands() {
        let presets = r#"{"version":6,
            "configurePresets":[{"name":"base","hidden":true},{"name":"msvc","displayName":"Qt 6"}],
            "buildPresets":[{"name":"msvc-debug"}],"testPresets":[{"name":"all"}]}"#;
        let root = r"C:\qt";
        let with = files(&[
            (r"C:\qt\CMakePresets.json", presets),
            (r"C:\qt\CMakeLists.txt", ""),
        ]);
        let want = [
            ("cmake --preset msvc", root),
            ("cmake --build --preset msvc-debug", root),
            ("ctest --preset all", root),
        ];
        assert_eq!(commands(&collect(r"C:\qt\src", &with)), want);
        // the topmost list file is the project
        let without = files(&[
            (r"C:\qt\CMakeLists.txt", ""),
            (r"C:\qt\src\CMakeLists.txt", ""),
        ]);
        let got = collect(r"C:\qt\src", &without);
        assert_eq!(commands(&got)[0], ("cmake -S . -B build", root));
    }

    #[test]
    fn cargo_offers_to_run_only_what_has_a_program() {
        let lib = files(&[(r"C:\r\Cargo.toml", "[package]")]);
        let has_run = |f: &Fake| (collect(r"C:\r", f).iter()).any(|t| t.command == "cargo run");
        assert!(!has_run(&lib));
        let bin = files(&[(r"C:\r\Cargo.toml", "[package]"), (r"C:\r\src\main.rs", "")]);
        assert!(has_run(&bin));
    }

    #[test]
    fn a_file_that_does_not_parse_offers_nothing() {
        for broken in ["", "{", "[]", r#"{"scripts":3}"#, r#"{"tasks":{}}"#] {
            let f = files(&[
                (r"C:\w\package.json", broken),
                (r"C:\w\.vscode\tasks.json", broken),
                (r"C:\w\CMakePresets.json", broken),
            ]);
            assert!(collect(r"C:\w", &f).is_empty(), "{broken}");
        }
    }
}
