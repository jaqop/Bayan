//! OSC 133 shell integration for the shells besides the PowerShell wrapper
//! in `term.rs`.
//!
//! PowerShell gets its prompt function on the `-Command` line. Bash cannot:
//! `--rcfile` is the hook, and it *replaces* `~/.bashrc`, so the generated
//! file sources the user's rc first (when this process is not elevated) and
//! then sets `PROMPT_COMMAND`, `PS0` and `PS1`. Nothing here rewrites a file
//! in the user's home. WSL uses the same bash file, plus a `ZDOTDIR` for
//! zsh, after a launcher that reads the distro's login shell — a distro
//! whose shell is neither bash nor zsh is started as itself, with no
//! injection. cmd only has `PROMPT`, so it can emit A and B and cannot
//! report an exit code. Its marks carry no nonce and are untrusted, because
//! every child of cmd inherits `PROMPT`.
//!
//! The nonce travels in `BAYAN_PROMPT_NONCE`, the same variable PowerShell
//! uses, and the scripts unset it before a command runs. It is not written
//! into the rc file or the command line. An unknown program is left alone,
//! and `"shell_integration": false` turns the whole thing off.

use std::path::{Component, Path, PathBuf};

use crate::term::{fill_random, split_command, NONCE_ENV, NONCE_OFF};

/// Which shells can receive prompt marks. [`ShellKind::Unknown`] never does,
/// whatever the config says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellKind {
    PowerShell,
    Bash,
    Wsl,
    Cmd,
    Fish,
    Nu,
    Unknown,
}

/// Program name of `command`, which may be a full command line.
pub(crate) fn shell_kind(command: &str) -> ShellKind {
    let (prog, _) = split_command(command);
    program_kind(&prog)
}

fn program_kind(prog: &str) -> ShellKind {
    let base = prog.rsplit(['\\', '/']).next().unwrap_or(prog);
    let name = base.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    match name {
        "powershell" | "pwsh" => ShellKind::PowerShell,
        "cmd" => ShellKind::Cmd,
        "wsl" => ShellKind::Wsl,
        // `git-bash.exe` is a mintty GUI launcher, not a shell we can hand
        // `--rcfile`. A bare substring "bash" would also match `notbash`.
        "bash" => ShellKind::Bash,
        n if n.ends_with("-bash") && n != "git-bash" => ShellKind::Bash,
        "fish" => ShellKind::Fish,
        "nu" => ShellKind::Nu,
        // `sh` is not bash (it may be dash). Windows `zsh.exe` is not the
        // WSL case; zsh is handled inside the WSL launcher. Both stay unknown.
        _ => ShellKind::Unknown,
    }
}

/// Config on, and a real nonce. `NONCE_OFF` and an empty nonce inject
/// nothing: a missing nonce would make every `133` mark trusted.
pub(crate) fn injection_allowed(enabled: bool, nonce: &str) -> bool {
    enabled && !nonce.is_empty() && nonce != NONCE_OFF
}

pub(crate) fn elevated_bash_startup(
    program: &str,
    args: &[String],
    enabled: bool,
    nonce: &str,
) -> Result<Option<Plan>, String> {
    if !is_bash_program(program) || !bash_is_interactive(args) {
        return Ok(None);
    }
    if !injection_allowed(true, nonce) {
        return Err("refusing elevated Bash without a protected startup nonce".into());
    }
    let mut plan = bash_plan(args, true, vec![(NONCE_ENV.into(), nonce.into())])
        .ok_or_else(|| "refusing elevated Bash without a protected startup plan".to_string())?;
    if !enabled {
        // Prompt marks are optional; avoiding the user's startup files is not.
        let (_, body) = plan
            .files
            .iter_mut()
            .find(|(name, _)| name == "bash.sh")
            .ok_or_else(|| "protected Bash startup file is missing".to_string())?;
        *body = format!("{BASH_PRELUDE}{BASH_ELEVATED_ENV}{BASH_ELEVATED_HOME}");
    }
    Ok(Some(plan))
}

pub(crate) fn is_bash_program(program: &str) -> bool {
    program_kind(program) == ShellKind::Bash
}

pub(crate) fn startup_materialization(
    result: Result<Materialized, String>,
    required: bool,
) -> Result<Option<Materialized>, String> {
    match result {
        Ok(done) => Ok(Some(done)),
        Err(error) if required => Err(format!(
            "refusing elevated Bash: protected startup failed: {error}"
        )),
        Err(error) => {
            eprintln!("bayan: shell integration skipped: {error}");
            Ok(None)
        }
    }
}

/// The caller's switches for a launch. The nonce is minted by the caller
/// ([`crate::term::Session::spawn`]) from the OS RNG; `prepare` consumes it,
/// so tests can inject a known one and assert where it does and does not go.
pub(crate) struct Policy {
    pub enabled: bool,
    pub elevated: bool,
    pub nonce: String,
}

/// Everything a shell launch needs, assembled before the PTY exists: the
/// resolved program, its arguments, the generated environment, the session
/// nonce, and the armed script directory. Dropping this removes the scripts
/// (RAII); on success the guard moves into the session, which removes them
/// when the pane closes.
pub(crate) struct PreparedLaunch {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub nonce: String,
    pub scripts: IntegrationDir,
}

/// Assemble a shell launch: resolve the program, apply the elevated
/// protections, and inject the PowerShell wrapper or the bash/wsl/cmd
/// startup scripts. Pure data plus one armed guard — no PTY, no
/// `CommandBuilder` — so the security ordering is testable as argv/env/
/// script bodies. The caller still mints the nonce, opens the PTY, filters
/// the inherited environment ([`crate::term::sanitize_elevated_environment`],
/// which must run before this env is applied), sets the identity env and
/// cwd, and spawns.
pub(crate) fn prepare(
    command: &str,
    raw_argv: Option<&[String]>,
    policy: Policy,
    aliases: &crate::aliases::Aliases,
) -> Result<PreparedLaunch, String> {
    sweep_stale_integration_dirs();
    let Policy {
        enabled,
        elevated,
        nonce,
    } = policy;
    // program + args, or a shell with switches would be spawned as one
    // absurd filename. A `-- command` is already split, so a path with
    // spaces stays one argument instead of going through the splitter again.
    let (program, mut args) = if let Some(argv) = raw_argv {
        let Some(prog) = argv.first().filter(|prog| !prog.is_empty()) else {
            return Err("missing command".into());
        };
        (prog.clone(), argv[1..].to_vec())
    } else {
        split_command(command)
    };
    // N-03: a saved `wsl.exe -d Ubuntu` must not search Bayan's folder.
    let Some(program) = crate::shells::resolve_spawn_program(program) else {
        return Err(
            "refusing to spawn wsl.exe by a bare name; System32\\wsl.exe is not there".into(),
        );
    };
    let program = if elevated {
        crate::shells::resolve_elevated_pwsh(
            program.as_str(),
            crate::link::known_program_files().as_deref(),
            |path| path.is_file(),
        )?
    } else {
        program
    };
    // Elevated Bash: a protected startup plan, or a refusal. An explicit
    // command keeps its arguments but not startup-file execution.
    let protected_bash = if elevated {
        elevated_bash_startup(&program, &args, enabled, &nonce)?
    } else {
        None
    };
    let protection_required = protected_bash.is_some();
    if elevated && is_bash_program(&program) && protected_bash.is_none() {
        let mut prefixed = vec![
            "--noprofile".to_string(),
            "--norc".to_string(),
            "-p".to_string(),
        ];
        prefixed.extend(args);
        args = prefixed;
    }
    // A raw command is the program the user named. The wrappers belong to a
    // shell Bayan itself launched. Opt-out and a failed nonce leave it unmarked.
    let wrap = raw_argv.is_none();
    let integrate = injection_allowed(enabled, &nonce);
    let mut env: Vec<(String, String)> = Vec::new();
    let mut scripts = IntegrationDir(None);
    let mut applied = false;
    if elevated && is_powershell(command) && runs_a_script(&args) {
        args.insert(0, "-NoProfile".to_string());
    }
    // `-File x.ps1` and `-Command …` take everything after them, so nothing
    // can be added to such a command
    if wrap && is_powershell(command) && !runs_a_script(&args) {
        // -NoProfile stops PowerShell loading the profile ahead of our script,
        // where every program the profile starts would inherit the nonce. The
        // script loads it itself once the nonce is out of the environment. A command that already says
        // -NoProfile ("PowerShell سريع") stays without one.
        let profile = !elevated && !asks_for_no_profile(&args);
        args.extend([
            "-NoProfile".to_string(),
            "-NoExit".to_string(),
            "-Command".to_string(),
        ]);
        // R-08: the nonce rides in the environment, taken before anything
        // else runs and then removed — never on the command line.
        if integrate {
            env.push((NONCE_ENV.into(), nonce.clone()));
        }
        // Elevated: no POSH_THEME/$PROFILE read, no oh-my-posh line. NEW-05:
        // no random nonce or opt-out leaves the wrapper out entirely.
        let theme = if elevated { None } else { detect_posh_theme() };
        let mut setup = powershell_setup(elevated, profile, theme.as_deref(), integrate);
        setup.push_str(&ctrl_letters_ps(&crate::keys::other_layout_letters()));
        if !elevated {
            setup.push_str(&crate::aliases::powershell(aliases));
        }
        args.push(setup);
    } else if wrap || protection_required {
        if let Some(mut plan) = protected_bash.or_else(|| plan(command, enabled, elevated, &nonce))
        {
            crate::aliases::add_to(&mut plan, aliases, elevated);
            if let Some(done) = startup_materialization(materialize(&plan), protection_required)? {
                args = done.args;
                env.extend(done.env);
                scripts = IntegrationDir(done.dir);
                applied = true;
            }
        }
    }
    if wrap && !applied && shell_family(command) == ShellFamily::Cmd {
        // UTF-8 code page so Arabic paths survive. Applied marks already
        // include this chcp.
        args = cmd_args(&args, "chcp 65001>nul");
    }
    Ok(PreparedLaunch {
        program,
        args,
        env,
        nonce,
        scripts,
    })
}

/// The PowerShell family gets UTF-8, the prompt theme and OSC 133 marks.
/// Detection works on a COMMAND LINE, not a program name.
pub(crate) fn is_powershell(shell: &str) -> bool {
    let (prog, _) = split_command(shell);
    let base = prog.rsplit(['\\', '/']).next().unwrap_or(&prog).to_string();
    base.eq_ignore_ascii_case("powershell.exe") || base.eq_ignore_ascii_case("pwsh.exe")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellFamily {
    PowerShell,
    Cmd,
    Posix,
    Fish,
    /// Nushell raw strings. Not PowerShell: `'` is not the quote character.
    Nu,
}

pub(crate) fn shell_family(shell: &str) -> ShellFamily {
    let (prog, _) = split_command(shell);
    let base = prog.rsplit(['\\', '/']).next().unwrap_or(&prog);
    let name = base.to_ascii_lowercase();
    let name = match name.strip_suffix(".exe") {
        Some(stripped) => stripped.to_string(),
        None => name,
    };
    match name.as_str() {
        "powershell" | "pwsh" => ShellFamily::PowerShell,
        "cmd" => ShellFamily::Cmd,
        "fish" => ShellFamily::Fish,
        "nu" => ShellFamily::Nu,
        "bash" | "sh" | "zsh" | "wsl" | "dash" => ShellFamily::Posix,
        // `git-bash.exe` is bash. Matching the substring "bash" would also
        // catch `notbash`, so the hyphen is part of the rule.
        n if n.ends_with("-bash") => ShellFamily::Posix,
        _ => ShellFamily::PowerShell,
    }
}

/// OSC 133 prompt wrapper injected into PowerShell (EasyTer's __et_wrap,
/// ported): D=command end (exit code), A=prompt start, 9;9=cwd report,
/// B=input begins. `$?` is read first, because the next statement sets it:
/// a cmdlet that failed leaves the code of the last program as it was, and so
/// does one that worked. `__by_osc7` adds the standard OSC 7 `file://` report.
const PS_HEAD: &str = "function global:__by_osc7{if($PWD.Provider.Name -ne 'FileSystem'){return ''};\
$p=$PWD.ProviderPath.Replace('\\','/');if($p -match '^[A-Za-z]:'){$p='/'+$p};$e='';\
foreach($x in [Text.Encoding]::UTF8.GetBytes($p)){if($x -eq 47 -or ($x -ge 48 -and $x -le 57) -or ($x -ge 65 -and $x -le 90) -or ($x -ge 97 -and $x -le 122) -or $x -eq 45 -or $x -eq 46 -or $x -eq 95 -or $x -eq 126 -or $x -eq 58){$e+=[char]$x}else{$e+=('%{0:X2}' -f $x)}};[char]27+']7;file://'+$e+[char]7};\
function global:__by_wrap{if(-not $global:__BY_SI){$global:__BY_SI=$true;\
$global:__BY_OP=$function:prompt;function global:prompt{\
$k=$?;$c=$global:LASTEXITCODE;if($k){$c=0}elseif(-not $c){$c=1};\
\"$([char]27)]133;D;$c;";

const PS_MID: &str = "$([char]7)$([char]27)]133;A;";

const PS_TAIL: &str = "$([char]7)\
$([char]27)]9;9;$($PWD.ProviderPath)$([char]7)$(__by_osc7)\"\
+(& $global:__BY_OP)+\"$([char]27)]133;B;";

// The semicolon matters: aliases and the Ctrl letters are added after this.
const PS_END: &str = "$([char]7)\"}}}; __by_wrap;";

/// The PowerShell prompt wrapper injected at spawn. `nonce` is embedded in
/// OSC 133 D, A and B; B carries it since NEW-02. The live session passes
/// [`NONCE_PS_EXPR`], tests pass a literal. An empty nonce keeps the old
/// "any A/D" rule for tests.
pub(crate) fn shell_integration_ps(nonce: &str) -> String {
    let mut s = String::with_capacity(
        PS_HEAD.len() + PS_MID.len() + PS_TAIL.len() + PS_END.len() + nonce.len() * 3,
    );
    s.push_str(PS_HEAD);
    s.push_str(nonce);
    s.push_str(PS_MID);
    s.push_str(nonce);
    s.push_str(PS_TAIL);
    s.push_str(nonce);
    s.push_str(PS_END);
    s
}

/// What the prompt wrapper splices in where the nonce goes: expanded inside
/// its double-quoted strings at every prompt.
pub(crate) const NONCE_PS_EXPR: &str = "$($global:__BY_N)";

/// The first statement of the setup script: take the nonce, drop the env var.
pub(crate) fn nonce_capture_ps() -> String {
    format!(
        "$global:__BY_N=$env:{NONCE_ENV};\
         Remove-Item Env:{NONCE_ENV} -ErrorAction SilentlyContinue;"
    )
}

/// Did the user's own command line turn the profile off? PowerShell accepts
/// any prefix from `-nop` up, with `-` or `/`, in any case.
fn asks_for_no_profile(args: &[String]) -> bool {
    args.iter().any(|arg| {
        let Some(name) = arg.strip_prefix(['-', '/']) else {
            return false;
        };
        let name = name.to_ascii_lowercase();
        name.len() >= 3 && "noprofile".starts_with(&name)
    })
}

/// Does this PowerShell command end in a script or a command of its own?
/// PowerShell takes any start of a switch's name that is long enough.
fn runs_a_script(args: &[String]) -> bool {
    args.iter().any(|arg| {
        let Some(name) = arg.strip_prefix(['-', '/']) else {
            return false;
        };
        let name = name.to_ascii_lowercase();
        let starts = |full: &str| !name.is_empty() && full.starts_with(&name);
        starts("file")
            || starts("encodedcommand")
            || name == "ec"
            || starts("command")
            || starts("commandwithargs")
            || name == "cwa"
    })
}

/// Dot-sources the four profile files PowerShell itself would, in its order.
/// Each runs in the session's own scope, so its aliases, functions and modules
/// stay. A failing statement prints its error and the rest still runs, as in
/// any terminal. Not wrapped in `try`: measured on PowerShell 7.4, that hides
/// the error and drops the rest of the profile. The cost is that a profile
/// which itself says `throw` ends the script, so that tab has no prompt marks.
const PS_PROFILE: &str = " foreach($__by_f in @($PROFILE.AllUsersAllHosts,\
$PROFILE.AllUsersCurrentHost,$PROFILE.CurrentUserAllHosts,$PROFILE.CurrentUserCurrentHost))\
{if($__by_f -and (Test-Path -LiteralPath $__by_f -PathType Leaf)){. $__by_f}};\
Remove-Variable __by_f -ErrorAction SilentlyContinue;";

/// The `-Command` script for a PowerShell Bayan starts itself, in this order:
/// take the nonce, UTF-8, the user's profile when `profile` is set, the
/// oh-my-posh theme when the profile left the prompt alone, and last the
/// prompt marks, which wrap whatever prompt is there by then.
///
/// `elevated` leaves out both the profile and the oh-my-posh line: those files
/// belong to the unelevated user, and a planted one would run as administrator
/// with no confirm card.
pub(crate) fn powershell_setup(
    elevated: bool,
    profile: bool,
    theme: Option<&str>,
    capture_nonce: bool,
) -> String {
    let profile = profile && !elevated;
    let mut setup = String::new();
    if capture_nonce {
        setup.push_str(&nonce_capture_ps());
    }
    setup.push_str(
        "$OutputEncoding=[Console]::InputEncoding=[Console]::OutputEncoding=\
         [Text.UTF8Encoding]::new();",
    );
    if profile {
        setup.push_str(" $global:__BY_P=\"$function:prompt\";");
        setup.push_str(PS_PROFILE);
    }
    if !elevated {
        if let Some(theme) = theme.filter(|theme| !theme.is_empty()) {
            let init = format!(
                "$ErrorActionPreference='SilentlyContinue'; \
                 & {{oh-my-posh init powershell --config '{}' | Invoke-Expression}} 2>$null; \
                 $ErrorActionPreference='Continue';",
                crate::term::powershell_escape_single(theme)
            );
            if profile {
                setup.push_str(&format!(
                    " if(\"$function:prompt\" -eq $global:__BY_P){{{init}}};"
                ));
            } else {
                setup.push(' ');
                setup.push_str(&init);
            }
        }
    }
    if capture_nonce {
        setup.push(' ');
        setup.push_str(&shell_integration_ps(NONCE_PS_EXPR));
    }
    setup
}

/// PSReadLine names a Ctrl chord by the letter the keyboard layout gives the
/// key, not by the control character it was sent. On an Arabic, Russian or
/// Hebrew layout Ctrl+W is `Ctrl+ص`, bound to nothing, and types the letter.
/// So each Ctrl+letter bound by now, the user's own choices included, is bound
/// under the letters of the installed layouts too. Empty without such a layout.
fn ctrl_letters_ps(letters: &[(char, char)]) -> String {
    if letters.is_empty() {
        return String::new();
    }
    // Code points, so nothing a layout returns can end the string.
    let pairs: Vec<String> = letters
        .iter()
        .map(|&(latin, own)| format!("{latin}{}", own as u32))
        .collect();
    format!(
        " &{{try{{$m=[Collections.Hashtable]::new();\
         foreach($h in Get-PSReadLineKeyHandler -Bound){{$m[$h.Key]=$h.Function}}}}catch{{return}};\
         foreach($p in '{}'.Split(' ')){{$k='Ctrl+'+[char][int]$p.Substring(1);\
         $f=$m['Ctrl+'+$p[0]];\
         if($f -and !$m.ContainsKey($k)){{\
         try{{Set-PSReadLineKeyHandler -Chord $k -Function $f}}catch{{}}}}}}}};",
        pairs.join(" ")
    )
}

/// The user's oh-my-posh theme: POSH_THEME env first, else auto-detected from
/// the PowerShell profile. For a shell started without its profile, and for a
/// profile that sets no prompt.
pub(crate) fn detect_posh_theme() -> Option<String> {
    if let Ok(t) = std::env::var("POSH_THEME") {
        if !t.is_empty() && std::path::Path::new(&t).exists() {
            return Some(t);
        }
    }
    let home = std::env::var("USERPROFILE").ok()?;
    for rel in crate::term::POSH_PROFILES {
        let p = std::path::Path::new(&home).join(rel);
        if let Ok(text) = std::fs::read_to_string(&p) {
            if let Some(cfg) = crate::term::parse_posh_config(&text) {
                let cfg = expand_env(&cfg);
                if std::path::Path::new(&cfg).exists() {
                    return Some(cfg);
                }
            }
        }
    }
    None
}

/// Expand the environment references a hand-written $PROFILE may hold.
pub(crate) fn expand_env(path: &str) -> String {
    let mut out = path.to_string();
    for (needle, var) in [
        ("$env:USERPROFILE", "USERPROFILE"),
        ("$env:HOME", "USERPROFILE"),
        ("$HOME", "USERPROFILE"),
        ("%USERPROFILE%", "USERPROFILE"),
        ("$env:LOCALAPPDATA", "LOCALAPPDATA"),
    ] {
        if let Some(v) = std::env::var_os(var).and_then(|v| v.into_string().ok()) {
            out = out.replace(needle, &v);
        }
    }
    if let Some(rest) = out.strip_prefix("~") {
        if let Some(h) = std::env::var_os("USERPROFILE").and_then(|v| v.into_string().ok()) {
            out = format!("{h}{rest}");
        }
    }
    out
}

/// One pane's injection, before any file is written. Paths in `args` are
/// the token `@file:<relative>`, filled in by [`materialize`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Plan {
    pub kind: ShellKind,
    /// Arguments after the program. The program itself is unchanged.
    pub args: Vec<String>,
    /// `(relative path, body)`. Empty for cmd, which needs no file.
    pub files: Vec<(String, String)>,
    /// Environment variable → relative path under the secure directory.
    /// WSL learns the Windows path this way; `WSLENV` translates it.
    pub path_env: Vec<(String, String)>,
    /// Environment variable → relative path **prepended** to the variable's
    /// inherited colon-separated value (empty rel = the directory root). For
    /// `XDG_DATA_DIRS`, so fish autoloads the hook without losing the user's
    /// data dirs. Resolved at materialize time like `path_env`.
    pub path_env_prepend: Vec<(String, String)>,
    /// Literal environment entries. Includes the nonce variable.
    pub env: Vec<(String, String)>,
    /// Create the scripts outside the user profile, with a high integrity label.
    pub elevated: bool,
    /// `WSLENV` names that are Windows paths (`/up`).
    pub wslenv_path: Vec<String>,
    /// `WSLENV` names passed through unchanged (`/u`). The nonce is one.
    pub wslenv_plain: Vec<String>,
}

/// `None` when this command line must be started exactly as given: the
/// feature is off, the nonce is unusable, the shell is unknown, PowerShell
/// (it has its own wrapper), or `wsl.exe` was already given a command.
pub(crate) fn plan(command: &str, enabled: bool, elevated: bool, nonce: &str) -> Option<Plan> {
    if !injection_allowed(enabled, nonce) {
        return None;
    }
    let kind = shell_kind(command);
    let (_, args) = split_command(command);
    let env = vec![(NONCE_ENV.to_string(), nonce.to_string())];
    match kind {
        ShellKind::Bash => bash_plan(&args, elevated, env),
        ShellKind::Wsl => wsl_plan(&args, elevated, env),
        ShellKind::Cmd => Some(cmd_plan(&args)),
        ShellKind::Fish => fish_plan(&args, elevated, env),
        // nu (Option B): rely on its native OSC 133/633 marks, untrusted like
        // cmd — no injection. nu runs config.nu before vendor autoload (the
        // nonce could not be erased before user files) and has no post-prompt
        // hook for a trusted B, so injected nonce marks are not achievable
        // cleanly. Native marks still parse safely (see term.rs).
        ShellKind::Nu | ShellKind::PowerShell | ShellKind::Unknown => None,
    }
}

fn bash_plan(args: &[String], elevated: bool, mut env: Vec<(String, String)>) -> Option<Plan> {
    // `bash -c` and `bash script.sh` are not interactive prompts. Adding
    // `-i` would turn the script name into `$0` or a script argument.
    if !bash_is_interactive(args) {
        return None;
    }
    // A real login shell reads /etc/profile and one user profile, and does
    // not itself read ~/.bashrc. An elevated login does not read
    // /etc/profile: Git for Windows' copy runs git-prompt.sh, which
    // executes files the user can write. PATH and MSYSTEM are set from
    // this bash's install instead.
    let login = is_login(args) && !has_flag(args, "--noprofile");
    let user = !elevated && !has_flag(args, "--norc");
    if elevated {
        push_safe_readline(&mut env);
    }
    let mut bash_argv = bash_args(args, "@file:bash.sh");
    if elevated {
        // Long options must precede -i. --norc would disable the protected
        // rcfile too, so only the explicitly generated startup is allowed.
        bash_argv.retain(|arg| arg != "--noprofile" && arg != "--norc");
        bash_argv.insert(0, "--noprofile".into());
        bash_argv.push("-p".into());
    }
    let mut files = vec![("bash.sh".into(), bash_rc(login, user, elevated))];
    let mut path_env = Vec::new();
    if elevated {
        // bash reads /etc/bash.bashrc before the rcfile, and no flag skips
        // it while keeping `--rcfile`. Git for Windows' copy sources
        // git-prompt.sh for a non-login shell, which runs
        // ~/.config/git/git-prompt.sh and ~/bash_completion.d/*.bash. HOME
        // is an empty directory beside the rcfile for that read; the
        // rcfile puts the user's home back.
        files.push((format!("{ELEVATED_HOME_DIR}/.keep"), String::new()));
        path_env.push(("HOME".to_string(), ELEVATED_HOME_DIR.to_string()));
    }
    Some(Plan {
        kind: ShellKind::Bash,
        args: bash_argv,
        files,
        path_env,
        path_env_prepend: Vec::new(),
        env,
        wslenv_path: Vec::new(),
        wslenv_plain: Vec::new(),
        elevated,
    })
}

/// The empty directory an elevated Git Bash has as `HOME` until its rcfile
/// runs. It sits in the protected integration directory.
const ELEVATED_HOME_DIR: &str = "home";

/// The user's own `HOME`, when the environment set one, for the rcfile to
/// restore. Without it the rcfile falls back to `USERPROFILE`.
const REAL_HOME_ENV: &str = "BAYAN_SI_HOME";

/// readline and the history file are not affected by `--rcfile`. An elevated
/// shell must not open the user's `~/.inputrc` (a macro there runs as admin)
/// or append to a history file the user can rewrite.
fn push_safe_readline(env: &mut Vec<(String, String)>) {
    env.push(("INPUTRC".into(), "/dev/null".into()));
    env.push(("HISTFILE".into(), "/dev/null".into()));
}

fn wsl_plan(args: &[String], elevated: bool, mut env: Vec<(String, String)>) -> Option<Plan> {
    // `wsl -e` / `wsl -- cmd` is already a command, not an interactive login.
    if args.iter().any(|a| a == "-e" || a == "--exec" || a == "--") {
        return None;
    }
    // so is `wsl -d Ubuntu tmux`: the first word that is no option
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-d" | "--distribution" | "--distribution-id" | "-u" | "--user" | "--cd"
            | "--shell-type" => {
                rest.next();
            }
            "~" | "--system" => {}
            _ => return None,
        }
    }
    let mut launch = args.to_vec();
    launch.push("-e".into());
    launch.push("/bin/sh".into());
    launch.push("-c".into());
    launch.push(wsl_launcher());
    // WSL's own interactive start is a login shell. The rcfile imitates
    // that, because `-e` would otherwise skip `/etc/profile`. Elevated
    // reads that profile with HOME pointed at the rcfile directory.
    // Inherited completion variables are cleared first: WSLENV can carry
    // them from the user's environment. After HOME is restored,
    // BASH_COMPLETION_USER_DIR stays on the integration directory so Tab
    // does not source the user's completions.
    let source_user = !elevated;
    if elevated {
        push_safe_readline(&mut env);
    }
    let mut plain = vec![NONCE_ENV.to_string()];
    if elevated {
        plain.push("INPUTRC".into());
        plain.push("HISTFILE".into());
    }
    Some(Plan {
        kind: ShellKind::Wsl,
        args: launch,
        files: vec![
            ("bash.sh".into(), bash_rc(true, source_user, false)),
            ("zsh/.zshenv".into(), zsh_env(source_user)),
            ("zsh/.zprofile".into(), zsh_profile(source_user)),
            ("zsh/.zshrc".into(), zsh_rc(source_user)),
            ("zsh/.zlogin".into(), zsh_login(source_user)),
        ],
        path_env: vec![
            ("BAYAN_BASH_RC".into(), "bash.sh".into()),
            ("BAYAN_ZDOTDIR".into(), "zsh".into()),
        ],
        path_env_prepend: Vec::new(),
        env,
        wslenv_path: vec!["BAYAN_BASH_RC".into(), "BAYAN_ZDOTDIR".into()],
        wslenv_plain: plain,
        elevated,
    })
}

/// No nonce in the environment: cmd would have to keep it in `PROMPT`,
/// which every child inherits.
fn cmd_plan(args: &[String]) -> Plan {
    Plan {
        kind: ShellKind::Cmd,
        args: cmd_args(args, &cmd_setup()),
        files: Vec::new(),
        path_env: Vec::new(),
        path_env_prepend: Vec::new(),
        env: Vec::new(),
        wslenv_path: Vec::new(),
        wslenv_plain: Vec::new(),
        elevated: false,
    }
}

/// fish is interactive unless it was given a command (`-c`/`--command`), a
/// no-execute flag, or a script file. `--init-command`/`--features` take a
/// value but keep the shell interactive.
fn fish_is_interactive(args: &[String]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-c" || a == "--command" || a == "-n" || a == "--no-execute" {
            return false;
        }
        if a.starts_with("--command=") {
            return false;
        }
        if matches!(
            a.as_str(),
            "-C" | "--init-command" | "--features" | "--profile" | "-p" | "-d" | "--debug"
        ) {
            i += 2;
            continue;
        }
        if a.starts_with("--init-command=")
            || a.starts_with("--features=")
            || a.starts_with("--profile=")
            || a.starts_with("--debug=")
        {
            i += 1;
            continue;
        }
        if let Some(flags) = a
            .strip_prefix('-')
            .filter(|s| !s.is_empty() && !s.starts_with('-'))
        {
            if flags.contains('c') || flags.contains('n') {
                return false;
            }
            i += 1;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        // `fish script.fish` — the file name is not a prompt.
        return false;
    }
    true
}

/// fish autoloads `fish/vendor_conf.d/*.fish` from every `XDG_DATA_DIRS` entry
/// *before* the user's config, so the hook takes the nonce out of the
/// environment before any user file runs (the bash prelude's guarantee).
/// `--features=no-mark-prompt` suppresses fish 4.x's native OSC 133 so the
/// nonce-carrying marks below are the only ones. No user-home file is touched.
fn fish_plan(args: &[String], elevated: bool, env: Vec<(String, String)>) -> Option<Plan> {
    if !fish_is_interactive(args) {
        return None;
    }
    // Elevated fish has no protected startup yet: refuse injection (fail
    // closed) rather than run a user-writable hook with admin rights.
    if elevated {
        return None;
    }
    let mut argv = vec!["--features=no-mark-prompt".to_string()];
    argv.extend(args.iter().cloned());
    Some(Plan {
        kind: ShellKind::Fish,
        args: argv,
        files: vec![("fish/vendor_conf.d/bayan.fish".into(), FISH_HOOK.into())],
        path_env: Vec::new(),
        path_env_prepend: vec![("XDG_DATA_DIRS".into(), String::new())],
        env,
        wslenv_path: Vec::new(),
        wslenv_plain: Vec::new(),
        elevated,
    })
}

const FISH_HOOK: &str = r#"# Bayan shell integration for this pane. Deleted when the pane closes.
# Loaded from vendor_conf.d before the user's config, so the nonce leaves the
# environment before any user file runs.
if set -q __bayan_si
    return 0
end
set -g __bayan_si 1
if not set -q BAYAN_PROMPT_NONCE
    return 0
end
set -g __bayan_nonce $BAYAN_PROMPT_NONCE
set -e BAYAN_PROMPT_NONCE
if test -z "$__bayan_nonce"
    return 0
end

function __bayan_report_cwd
    printf '\033]9;9;%s\007' "$PWD"
    printf '\033]7;file://%s\007' (string replace -a '\\' '/' -- "$PWD")
end

function __bayan_mark_prompt --on-event fish_prompt
    printf '\033]133;A;%s\007' "$__bayan_nonce"
    __bayan_report_cwd
    # B marks where input begins, so it must land AFTER the prompt text
    # (term.rs records the cursor column at B). The fish_prompt function
    # runs right after this event; wrap it so B follows the prompt it
    # draws. The user's config has run by the first prompt; re-wrap if a
    # theme redefined fish_prompt since.
    if functions -q fish_prompt; and not functions fish_prompt | string match -q '*__bayan_prompt_orig*'
        # --copy refuses a name that is taken, as it is on a re-wrap
        functions -e __bayan_prompt_orig
        functions --copy fish_prompt __bayan_prompt_orig
        function fish_prompt
            __bayan_prompt_orig
            printf '\033]133;B;%s\007' "$__bayan_nonce"
        end
    end
end

function __bayan_mark_preexec --on-event fish_preexec
    printf '\033]133;C;%s\007' "$__bayan_nonce"
end

function __bayan_mark_postexec --on-event fish_postexec
    printf '\033]133;D;%s;%s\007' "$status" "$__bayan_nonce"
end
"#;

/// `-c` / a script path is a one-shot bash, not a prompt we can mark.
fn bash_is_interactive(args: &[String]) -> bool {
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-c" || a == "--command" {
            return false;
        }
        if a == "--rcfile" || a == "--init-file" {
            i += 2;
            continue;
        }
        if let Some(flags) = a
            .strip_prefix('-')
            .filter(|s| !s.is_empty() && !s.starts_with('-'))
        {
            if flags.contains('c') {
                return false;
            }
            i += 1;
            continue;
        }
        if a.starts_with("--") {
            i += 1;
            continue;
        }
        // `bash script.sh` — the file name is not a prompt.
        return false;
    }
    true
}

fn is_login(args: &[String]) -> bool {
    args.iter().any(|a| {
        a == "--login"
            || a == "-l"
            || (a.starts_with('-')
                && !a.starts_with("--")
                && a.chars().skip(1).all(|c| matches!(c, 'i' | 'l' | 's'))
                && a.contains('l'))
    })
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

/// `--login` is removed. Bash ignores `--rcfile` for a login shell, so the
/// rcfile sources `/etc/profile` itself when the original line asked for a
/// login. `-i` stays, or is added: without it bash would not be interactive
/// and would not print `PS1`.
fn bash_args(original: &[String], rc_token: &str) -> Vec<String> {
    let mut out = vec!["--rcfile".to_string(), rc_token.to_string()];
    let mut interactive = false;
    let mut i = 0;
    while i < original.len() {
        let a = &original[i];
        if a == "--rcfile" || a == "--init-file" {
            i += 2;
            continue;
        }
        if a == "--login" || a == "-l" {
            i += 1;
            continue;
        }
        if a == "-i" || a == "--interactive" {
            interactive = true;
            out.push(a.clone());
            i += 1;
            continue;
        }
        if let Some(flags) = a.strip_prefix('-').filter(|s| {
            !s.is_empty() && !s.starts_with('-') && s.chars().all(|c| matches!(c, 'i' | 'l' | 's'))
        }) {
            if flags.contains('i') {
                interactive = true;
                out.push("-i".into());
            }
            i += 1;
            continue;
        }
        out.push(a.clone());
        i += 1;
    }
    if !interactive {
        out.push("-i".into());
    }
    out
}

fn cmd_args(original: &[String], setup: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < original.len() {
        let a = &original[i];
        if a.eq_ignore_ascii_case("/k") || a.eq_ignore_ascii_case("/c") {
            // Everything after /K is one command. split_command broke
            // `echo hi` into two argv words and took the quotes off a path
            // with spaces; joining them back is what cmd sees on a single
            // command line.
            out.push(a.clone());
            let quoted = |word: &String| match word.contains([' ', '\t']) {
                true => format!("\"{word}\""),
                false => word.clone(),
            };
            let rest: Vec<String> = original[i + 1..].iter().map(quoted).collect();
            let rest = rest.join(" ");
            if rest.is_empty() {
                out.push(setup.to_string());
            } else {
                out.push(format!("{setup}&{rest}"));
            }
            return out;
        }
        out.push(a.clone());
        i += 1;
    }
    out.push("/K".into());
    out.push(setup.to_string());
    out
}

/// `chcp` is the same UTF-8 code page `term.rs` gives a cmd pane without
/// marks, so Arabic paths stay readable either way. `$E` is ESC. cmd has no
/// BEL in `PROMPT`, so the terminator is ST (`ESC \`). There is no `D` and
/// no `C`: cmd prints `PROMPT` only when it draws the next prompt, and it
/// has no hook that runs as a command starts or that can see `ERRORLEVEL`
/// without the user typing it.
///
/// The marks carry no nonce. `PROMPT` is inherited by every program the
/// pane runs, so a nonce in it could be read back and used to forge trusted
/// marks. `term.rs` treats these exactly like a forged mark: A resets a BiDi
/// mode the last command left on, and that is all. No block, exit, prompt
/// state or cwd trust comes from them. The user's `PROMPT` is wrapped, not replaced (cmd defines
/// `$P$G` itself when none is set).
///
/// `$P` is reported twice. As OSC 9;9, which any shell may send, it is where
/// a new tab opens. As `cwd=` on the B mark it also says that the prompt is
/// this one: only then does it get the Git branch and the Tab of
/// `complete.rs`, and not when a PowerShell or an ssh started here prints a
/// prompt with marks of its own. cmd prints the path anyway, so this costs
/// nothing: do not put a program that finds the branch in here.
///
/// No `"` and no trailing `\`: portable-pty quotes this argument and would
/// turn either into a backslash cmd keeps. shortcut: a raw `&` or `|` in the
/// user's `PROMPT` (rather than `$A`/`$B`) splits this line; quote it if
/// portable-pty ever passes an argument verbatim.
pub(crate) fn cmd_setup() -> String {
    r"prompt $E]133;A$E\$E]9;9;$P$E\%PROMPT%$E]133;B;cwd=$P$E\&chcp 65001>nul".to_string()
}

/// `login` sources `/etc/profile` and, when `user` is set, the first of
/// `~/.bash_profile`, `~/.bash_login`, `~/.profile`. It does not also source
/// `~/.bashrc`: a login shell never does, and Ubuntu's profile already does,
/// so a second source ran ssh-agent and PATH setup twice. Non-login sources
/// `~/.bashrc` only, and only when `user` is set. `windows_elevated` is Git
/// Bash running as administrator: that profile is not read at all, because
/// its `git-prompt.sh` runs files under the user's home. Login or not, the
/// rcfile puts the real `HOME` back and points completion at the integration
/// directory. WSL elevated (`windows_elevated` false, `user` false) still
/// reads the distro profile, with `HOME` pointed at the rcfile directory
/// for that read.
fn bash_rc(login: bool, user: bool, windows_elevated: bool) -> String {
    let mut s = String::from(BASH_PRELUDE);
    if !user && windows_elevated {
        s.push_str(BASH_ELEVATED_ENV);
        s.push_str(BASH_ELEVATED_HOME);
    } else if login {
        if user {
            s.push_str(BASH_SYSTEM_PROFILE);
            s.push_str(BASH_USER_PROFILE);
        } else {
            s.push_str(BASH_SYSTEM_PROFILE_SAFE_HOME);
        }
    } else if user {
        s.push_str(BASH_BASHRC);
    }
    s.push_str(BASH_HOOKS);
    s
}

const BASH_PRELUDE: &str = r#"# Bayan shell integration for this pane. Deleted when the pane closes.
# The nonce is taken out of the environment before any user file runs, so a
# program the shell starts does not inherit it. It stays in an unexported
# variable, the same idea as PowerShell's $global:__BY_N.
if [ -n "${__BAYAN_SI:-}" ]; then
  return 0 2>/dev/null || true
fi
__BAYAN_SI=1
__BAYAN_NONCE=${BAYAN_PROMPT_NONCE-}
unset BAYAN_PROMPT_NONCE
if [ -z "$__BAYAN_NONCE" ]; then
  return 0 2>/dev/null || true
fi
"#;

const BASH_SYSTEM_PROFILE: &str = r#"
# --login cannot be combined with --rcfile (bash ignores the rcfile).
# /etc/profile is what a login shell reads first. The user's own profile
# comes next and may source ~/.bashrc; this file does not.
if [ -r /etc/profile ]; then
  . /etc/profile
fi
"#;

const BASH_SYSTEM_PROFILE_SAFE_HOME: &str = r#"
# WSL elevated login. The distro's /etc/profile is not user-writable, but a
# snippet in it can name a file under $HOME. HOME is this rcfile's directory
# for that read (the protected integration directory), then restored.
# WSLENV can carry the user's completion directories into this process.
# Clear them before the profile, or bash-completion sources those files.
unset XDG_DATA_HOME
unset XDG_DATA_DIRS
unset XDG_CONFIG_HOME
unset BASH_COMPLETION_USER_FILE
unset BASH_COMPLETION_COMPAT_DIR
unset BASH_COMPLETION_USER_DIR
__bayan_real_home=$HOME
__bayan_safe=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
__bayan_completion_dir=$__bayan_safe/bash-completion
HOME=$__bayan_safe
export HOME
if [ -r /etc/profile ]; then
  . /etc/profile
fi
HOME=$__bayan_real_home
export HOME
unset __bayan_real_home __bayan_safe
BASH_COMPLETION_USER_DIR=$__bayan_completion_dir
readonly BASH_COMPLETION_USER_DIR
unset __bayan_completion_dir
# bash-completion >= 2.12 also loads share/bash-completion/completions
# beside every PATH entry that ends in /bin. WSL appends /mnt/c/...
# directories the user can write. Run the loaders with those removed.
# One directory. It passes when it is absolute, and, after every symlink
# and a trailing slash are resolved, it is not under a /mnt, and it and
# its parent are owned by root and not writable by group or other. The
# resolved path is printed: a root-owned link to /mnt/c is judged by where
# it points, and `/x/bin/` has the parent `/x`, not itself.
__bayan_safe_dir() {
  local _d=$1 _q _uid _mode
  case "$_d" in /*) ;; *) return 1 ;; esac
  _d=$(CDPATH= cd -P -- "$_d" 2>/dev/null && pwd -P) || return 1
  case "$_d" in
    /mnt|/mnt/*|*/mnt/*) return 1 ;;
    /*) ;;
    *) return 1 ;;
  esac
  for _q in "$_d" "${_d%/*}"; do
    [ -n "$_q" ] || _q=/
    _uid=$(/usr/bin/stat -c %u -- "$_q" 2>/dev/null) || return 1
    _mode=$(/usr/bin/stat -c %a -- "$_q" 2>/dev/null) || return 1
    [ "$_uid" = 0 ] || return 1
    case "$_mode" in *[2367]?|*[2367]) return 1 ;; esac
  done
  printf '%s\n' "$_d"
}
__bayan_safe_path() {
  local _p _r _out=
  local -a _parts
  # read, not an unquoted $PATH: an entry such as /usr/* must not glob
  IFS=: read -r -a _parts <<< "$PATH"
  for _p in "${_parts[@]}"; do
    _r=$(__bayan_safe_dir "$_p") || continue
    _out="${_out:+$_out:}$_r"
  done
  printf '%s\n' "$_out"
}
__bayan_wrap_loader() {
  local _name=$1 _orig _def
  declare -F "$_name" >/dev/null 2>&1 || return 0
  _orig=__bayan_orig_${_name}
  _def=$(declare -f "$_name") || return 0
  eval "${_def/$_name/$_orig}"
  # The command is the first argument after the options, as the loaders
  # read it (`_comp_load [-D] [--] cmd [args...]`), not the last one: a
  # caller may pass more after it. Only that argument loses its directory.
  eval "$_name() {
    local __bayan_sp
    __bayan_sp=\$(__bayan_safe_path)
    local PATH=\${__bayan_sp:-/usr/sbin:/usr/bin:/sbin:/bin}
    local -a __bayan_a=(\"\$@\")
    local __bayan_i=0 __bayan_n=\${#__bayan_a[@]}
    while [ \"\$__bayan_i\" -lt \"\$__bayan_n\" ]; do
      case \${__bayan_a[__bayan_i]} in
        --) __bayan_i=\$((__bayan_i + 1)); break ;;
        -*) __bayan_i=\$((__bayan_i + 1)) ;;
        *) break ;;
      esac
    done
    [ \"\$__bayan_i\" -lt \"\$__bayan_n\" ] && __bayan_a[__bayan_i]=\${__bayan_a[__bayan_i]##*/}
    $_orig \"\${__bayan_a[@]}\"
  }"
}
__bayan_wrap_loader _comp_load
__bayan_wrap_loader __load_completion
# bash-completion >= 2.12 also looks beside the command's REAL path
# (_comp_realcommand follows links). A root-owned /usr/bin/x that links
# to /mnt/c/... would bring the user's completions back, and the function
# is called outside the loaders too. Its answer goes through the same
# directory test; a refused one is "no real path".
__bayan_wrap_realcommand() {
  local _def
  declare -F _comp_realcommand >/dev/null 2>&1 || return 0
  _def=$(declare -f _comp_realcommand) || return 0
  eval "${_def/_comp_realcommand/__bayan_orig__comp_realcommand}"
  _comp_realcommand() {
    __bayan_orig__comp_realcommand "$@" || return
    case "$REPLY" in
      /*/*) __bayan_safe_dir "${REPLY%/*}" >/dev/null && return 0 ;;
      /*) __bayan_safe_dir / >/dev/null && return 0 ;;
    esac
    REPLY=
    return 1
  }
}
__bayan_wrap_realcommand
unset -f __bayan_wrap_realcommand
"#;

const BASH_ELEVATED_ENV: &str = r#"
# Elevated Git Bash does not source /etc/profile. Git for Windows' copy
# runs /etc/profile.d/git-prompt.sh, which sources ~/.config/git/git-prompt.sh
# and ~/bash_completion.d/*.bash. Bash's system-wide startup file sources
# the same script for a non-login shell, and bash reads it before this
# file, so HOME was an empty directory beside this file until now.
# BASH_ELEVATED_HOME puts it back for login and non-login alike.
# PATH and MSYSTEM come from this bash's own install.
# A launcher that already chose MSYSTEM is kept. Paths are the MSYS
# root (/), not a converted Windows path: //c/... is a network path and
# [ -d ] waits on it. Git for Windows 2.56 has /ucrt64 and no /mingw64.
if [ -z "${MSYSTEM:-}" ]; then
  if [ -d /ucrt64/bin ]; then
    MSYSTEM=UCRT64
  elif [ -d /mingw64/bin ]; then
    MSYSTEM=MINGW64
  elif [ -d /clangarm64/bin ]; then
    MSYSTEM=CLANGARM64
  elif [ -d /mingw32/bin ]; then
    MSYSTEM=MINGW32
  elif [ -d /clang64/bin ]; then
    MSYSTEM=CLANG64
  else
    MSYSTEM=MSYS
  fi
fi
case "$MSYSTEM" in
  MINGW32) PATH="/mingw32/bin:/usr/bin${PATH:+:$PATH}" ;;
  MINGW64) PATH="/mingw64/bin:/usr/bin${PATH:+:$PATH}" ;;
  CLANGARM64) PATH="/clangarm64/bin:/usr/bin${PATH:+:$PATH}" ;;
  CLANG64) PATH="/clang64/bin:/usr/bin${PATH:+:$PATH}" ;;
  UCRT64) PATH="/ucrt64/bin:/usr/bin${PATH:+:$PATH}" ;;
  *) PATH="/usr/bin${PATH:+:$PATH}" ;;
esac
export MSYSTEM PATH
"#;

/// Restores the real `HOME` for every elevated Git Bash, login or not.
/// Non-login shells often do not have `/usr/bin` on `PATH` yet, so
/// `cygpath` is the absolute program. `BAYAN_SI_HOME` is removed so
/// children do not inherit it.
const BASH_ELEVATED_HOME: &str = r#"
__bayan_home=${BAYAN_SI_HOME:-${USERPROFILE:-}}
unset BAYAN_SI_HOME
case "$__bayan_home" in
  [A-Za-z]:*)
    if [ -x /usr/bin/cygpath ]; then
      __bayan_home=$(/usr/bin/cygpath -u -- "$__bayan_home" 2>/dev/null) || __bayan_home=
    else
      __bayan_home=
    fi
    ;;
esac
if [ -n "$__bayan_home" ] && [ -d "$__bayan_home" ]; then
  HOME=$__bayan_home
  export HOME
fi
unset __bayan_home
__bayan_here="${BASH_SOURCE[0]}"
__bayan_here="${__bayan_here//\\//}"
__bayan_completion_dir="${__bayan_here%/*}/bash-completion"
unset __bayan_here
unset BASH_COMPLETION_USER_DIR
unset XDG_DATA_HOME
BASH_COMPLETION_USER_DIR=$__bayan_completion_dir
readonly BASH_COMPLETION_USER_DIR
unset __bayan_completion_dir
"#;

const BASH_USER_PROFILE: &str = r#"
# The first user profile only, the same order bash uses. Do not also source
# ~/.bashrc: the profile does that when the user wants it (Ubuntu's
# ~/.profile, Git for Windows' ~/.bash_profile).
if [ -r "$HOME/.bash_profile" ]; then
  . "$HOME/.bash_profile"
elif [ -r "$HOME/.bash_login" ]; then
  . "$HOME/.bash_login"
elif [ -r "$HOME/.profile" ]; then
  . "$HOME/.profile"
fi
"#;

const BASH_BASHRC: &str = r#"
# Non-login interactive bash reads ~/.bashrc and not the profile.
if [ -r "$HOME/.bashrc" ]; then
  . "$HOME/.bashrc"
fi
"#;

/// Marks match PowerShell's wrapper: `D;<exit>;<nonce>`, `A;<nonce>`, then
/// the prompt text, then `B;<nonce>`. `C` is `PS0`, which bash prints after
/// the line is read and before it runs. `\[ \]` are bash's zero-width
/// markers so the escapes are not counted as columns and are not printed.
/// The user's `PROMPT_COMMAND` is saved first and `eval`'d after D and A,
/// which is when bash itself would have run it (before `PS1` is drawn).
const BASH_HOOKS: &str = r#"
# Ctrl+Backspace sends ^H, and Backspace ^?. bash deletes one character for
# both, so ^H deletes a word here unless the user gave it something else.
case "$(bind -q backward-delete-char 2>/dev/null)" in
  *'"\C-h"'*) bind '"\C-h": backward-kill-word' ;;
esac

# UTF-8 percent-encoding of one path. od is byte-wise, so an Arabic
# directory becomes %D8%A8… rather than being dropped. Unreserved bytes
# and the path separators stay literal.
__bayan_pct() {
  local b enc="" ch hex
  hex=$(printf '%s' "$1" | od -An -tx1)
  for b in $hex; do
    case "$b" in
      2d|2e|2f|3a|5f|7e|3[0-9]|4[1-9a-f]|5[0-9a]|6[1-9a-f]|7[0-9a])
        printf -v ch "\\x$b"
        enc="${enc}${ch}"
        ;;
      [0-9a-f][0-9a-f])
        enc="${enc}%${b^^}"
        ;;
    esac
  done
  printf '%s' "$enc"
}

__bayan_report_cwd() {
  if [ "$PWD" = "${__bayan_pwd_cache-}" ]; then
    printf '%s' "${__bayan_osc_cache-}"
    return 0
  fi
  # Cache misses too: a WSL home or a failed cygpath reports nothing, and
  # asking again on every prompt would fork a converter each time.
  __bayan_pwd_cache=$PWD
  __bayan_osc_cache=
  local __bayan_win="$PWD"
  if command -v cygpath >/dev/null 2>&1; then
    __bayan_win=$(cygpath -w "$PWD" 2>/dev/null) || return 0
  elif command -v wslpath >/dev/null 2>&1; then
    __bayan_win=$(wslpath -w "$PWD" 2>/dev/null) || return 0
  fi
  case "$__bayan_win" in
    [A-Za-z]:*) ;;
    *) return 0 ;;
  esac
  case "$__bayan_win" in
    *$'\033'*|*$'\007'*|*$'\n'*|*$'\r'*) return 0 ;;
  esac
  local __bayan_p="${__bayan_win//\\//}"
  local __bayan_enc
  __bayan_enc=$(__bayan_pct "$__bayan_p")
  __bayan_osc_cache="$(printf '\033]9;9;%s\007\033]7;file:///%s\007' "$__bayan_win" "$__bayan_enc")"
  printf '%s' "$__bayan_osc_cache"
}

__bayan_ret() { return "$1"; }

__bayan_pc_items=()
if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == declare\ -a* ]]; then
  __bayan_pc_items=("${PROMPT_COMMAND[@]}")
elif [ -n "${PROMPT_COMMAND-}" ]; then
  __bayan_pc_items=("$PROMPT_COMMAND")
fi

__bayan_prompt_command() {
  # One builtin, so both expansions see the command that just finished.
  # Anything after this line (printf, cygpath) would leave $? at 0, and
  # starship / oh-my-posh would paint a green mark on a failed command.
  local __bayan_ec=${?} __bayan_pipe=("${PIPESTATUS[@]}")
  printf '\033]133;D;%s;%s\007' "$__bayan_ec" "$__BAYAN_NONCE"
  printf '\033]133;A;%s\007' "$__BAYAN_NONCE"
  __bayan_report_cwd
  local __bayan_cmd
  for __bayan_cmd in "${__bayan_pc_items[@]}"; do
    if [ -n "$__bayan_cmd" ]; then
      __bayan_ret "$__bayan_ec"
      eval "$__bayan_cmd" || true
    fi
  done
  # \[ \] are PS1's zero-width markers. They are not for PS0: bash turns
  # them into literal SOH/STX there.
  local __bayan_b
  __bayan_b=$'\[\033]133;B;'"${__BAYAN_NONCE}"$'\007\]'
  PS1=${PS1-}
  PS1=${PS1//"$__bayan_b"/}
  PS1="${PS1}${__bayan_b}"
  case "${PS0-}" in
    *']133;C;'*) ;;
    *) PS0="$(printf '\033]133;C;%s\007' "$__BAYAN_NONCE")${PS0-}" ;;
  esac
  return 0
}
PROMPT_COMMAND=__bayan_prompt_command
case "${PS0-}" in
  *']133;C;'*) ;;
  *) PS0="$(printf '\033]133;C;%s\007' "$__BAYAN_NONCE")${PS0-}" ;;
esac
"#;

fn zsh_env(source_user: bool) -> String {
    let mut s = String::from(ZSH_ENV_HEAD);
    if source_user {
        s.push_str("__bayan_source_user .zshenv\n");
    }
    s
}

fn zsh_profile(source_user: bool) -> String {
    if source_user {
        "__bayan_source_user .zprofile\n".into()
    } else {
        "# elevated: no user zprofile\n".into()
    }
}

fn zsh_rc(source_user: bool) -> String {
    let mut s = String::new();
    if source_user {
        s.push_str("__bayan_source_user .zshrc\n");
    }
    s.push_str(ZSH_HOOKS);
    s.push_str("__bayan_ensure_hooks\n");
    // Login shells still have .zlogin to read from THIS directory. Restoring
    // ZDOTDIR here would make zsh open the user's .zlogin and skip ours.
    s.push_str("if [[ ! -o login ]]; then __bayan_finish_zdotdir; fi\n");
    s
}

fn zsh_login(source_user: bool) -> String {
    let mut s = String::new();
    if source_user {
        s.push_str("__bayan_source_user .zlogin\n");
    }
    // A user .zlogin may have replaced precmd_functions. Put the marks back,
    // then leave ZDOTDIR as the user left it so history and tmux are theirs.
    s.push_str("__bayan_ensure_hooks\n__bayan_finish_zdotdir\n");
    if !source_user {
        // After ZDOTDIR is restored, a login zsh reads ~/.zlogout on exit.
        // That file is user-writable. unsetopt rcs stops the exit read.
        // The marks are already installed.
        s.push_str("unsetopt rcs\n");
    }
    s
}

const ZSH_ENV_HEAD: &str = r#"# Bayan ZDOTDIR for this pane. zsh reads these files instead of ~/.zsh*.
# The directory is put back before the first prompt (__bayan_finish_zdotdir).
if [[ -z ${__BAYAN_NONCE:-} ]]; then
  __BAYAN_NONCE=${BAYAN_PROMPT_NONCE-}
  unset BAYAN_PROMPT_NONCE
fi

# Source one user startup file with ZDOTDIR pointed at their directory, then
# point it back here so the next file zsh opens is still ours. If their
# .zshenv sets ZDOTDIR (the XDG layout), that new value is what we keep.
__bayan_source_user() {
  local _file=$1
  local _saved=$ZDOTDIR
  local _dir=${BAYAN_USER_ZDOTDIR:-$HOME}
  if [[ -f "$_dir/$_file" ]]; then
    ZDOTDIR=$_dir
    source "$ZDOTDIR/$_file"
    # An XDG .zshenv sets ZDOTDIR to ~/.config/zsh. That value is the one
    # to keep. Leaving BAYAN_ZDOTDIR_UNSET set would drop it on the floor.
    if [[ $ZDOTDIR != $_dir ]]; then
      unset BAYAN_ZDOTDIR_UNSET
    fi
    BAYAN_USER_ZDOTDIR=$ZDOTDIR
    export BAYAN_USER_ZDOTDIR
  fi
  ZDOTDIR=$_saved
  export ZDOTDIR
}

__bayan_finish_zdotdir() {
  if [[ -n ${BAYAN_ZDOTDIR_UNSET-} ]]; then
    unset ZDOTDIR
  else
    ZDOTDIR=${BAYAN_USER_ZDOTDIR:-$HOME}
    export ZDOTDIR
  fi
  unset BAYAN_ZDOTDIR BAYAN_BASH_RC BAYAN_USER_ZDOTDIR BAYAN_ZDOTDIR_UNSET
}
"#;

const ZSH_HOOKS: &str = r#"
__bayan_pct() {
  local enc="" b ch hex
  hex=$(printf '%s' "$1" | od -An -tx1)
  for b in ${=hex}; do
    b=${(L)b}
    case $b in
      2d|2e|2f|3a|5f|7e|3[0-9]|4[1-9a-f]|5[0-9a]|6[1-9a-f]|7[0-9a])
        printf -v ch "\\x$b"
        enc+="$ch"
        ;;
      ??)
        enc+="%${(U)b}"
        ;;
    esac
  done
  print -rn -- "$enc"
}

__bayan_report_cwd() {
  if [[ $PWD == ${__bayan_pwd_cache-} ]]; then
    print -rn -- ${__bayan_osc_cache-}
    return 0
  fi
  # Cache misses too, so a Linux home does not fork wslpath every prompt.
  __bayan_pwd_cache=$PWD
  __bayan_osc_cache=
  local win="$PWD"
  if (( $+commands[cygpath] )); then
    win="$(cygpath -w "$PWD" 2>/dev/null)" || return 0
  elif (( $+commands[wslpath] )); then
    win="$(wslpath -w "$PWD" 2>/dev/null)" || return 0
  fi
  case "$win" in
    [A-Za-z]:*) ;;
    *) return 0 ;;
  esac
  case "$win" in
    *$'\e'*|*$'\a'*|*$'\n'*|*$'\r'*) return 0 ;;
  esac
  local p="${win//\\//}"
  local enc
  enc=$(__bayan_pct "$p")
  __bayan_osc_cache="$(printf '\033]9;9;%s\007\033]7;file:///%s\007' "$win" "$enc")"
  print -rn -- "$__bayan_osc_cache"
}

__bayan_precmd() {
  local ec=$?
  printf '\033]133;D;%s;%s\007' "$ec" "$__BAYAN_NONCE"
  printf '\033]133;A;%s\007' "$__BAYAN_NONCE"
  __bayan_report_cwd
}

__bayan_preexec() {
  printf '\033]133;C;%s\007' "$__BAYAN_NONCE"
}

__bayan_ps1() {
  local mark=$'%{\e]133;B;'"${__BAYAN_NONCE}"$'\a%}'
  PS1=${PS1//${mark}/}
  PS1="${PS1}${mark}"
}

__bayan_ensure_hooks() {
  precmd_functions=(${precmd_functions:#__bayan_precmd})
  precmd_functions=(${precmd_functions:#__bayan_ps1})
  preexec_functions=(${preexec_functions:#__bayan_preexec})
  precmd_functions=(__bayan_precmd $precmd_functions __bayan_ps1)
  preexec_functions=(__bayan_preexec $preexec_functions)
}
"#;

/// Runs under `wsl.exe -e /bin/sh -c`. POSIX `sh`, because the distro's
/// `/bin/sh` may be dash. The login shell comes from the passwd database,
/// not from assuming bash. `WSLENV` with `/p` rewrites the path variables
/// to `/mnt/…` before this starts; a value that still looks like `C:\…`
/// is handed to `wslpath`.
fn wsl_launcher() -> String {
    r#"to_unix() {
  _p=$1
  case "$_p" in
    [A-Za-z]:*)
      if command -v wslpath >/dev/null 2>&1; then
        wslpath -u "$_p" 2>/dev/null && return 0
      fi
      ;;
  esac
  printf '%s\n' "$_p"
}
rc=$(to_unix "${BAYAN_BASH_RC-}")
zdot=$(to_unix "${BAYAN_ZDOTDIR-}")
# Remember the user's ZDOTDIR before the zsh branch replaces it. Unset means
# "zsh should use $HOME", which we restore by unsetting, not by exporting HOME.
if [ -n "${ZDOTDIR-}" ]; then
  export BAYAN_USER_ZDOTDIR="$ZDOTDIR"
  unset BAYAN_ZDOTDIR_UNSET
else
  export BAYAN_USER_ZDOTDIR="${HOME:-/}"
  export BAYAN_ZDOTDIR_UNSET=1
fi
name=$(id -un 2>/dev/null) || name=${USER:-root}
line=
if command -v getent >/dev/null 2>&1; then
  line=$(getent passwd "$name" 2>/dev/null) || line=
fi
if [ -z "$line" ] && [ -r /etc/passwd ]; then
  while IFS= read -r row; do
    case "$row" in
      "$name":*) line=$row; break ;;
    esac
  done < /etc/passwd
fi
shell=${line##*:}
if [ -z "$shell" ]; then
  shell=${SHELL:-/bin/bash}
fi
base=${shell##*/}
case "$base" in
  bash)
    if [ -n "$rc" ] && [ -f "$rc" ]; then
      exec "$shell" --rcfile "$rc" -i
    fi
    ;;
  zsh)
    if [ -n "$zdot" ] && [ -d "$zdot" ]; then
      ZDOTDIR=$zdot
      export ZDOTDIR
      exec "$shell" -i -l
    fi
    ;;
esac
unset BAYAN_PROMPT_NONCE
unset BAYAN_BASH_RC
unset BAYAN_ZDOTDIR
unset ZDOTDIR
exec "$shell" -i
"#
    .to_string()
}

/// Append our `WSLENV` entries. An entry the user already has for the same
/// name is replaced, so a stale `/p`-less value cannot shadow the path
/// translation. Other entries are kept, in order.
pub(crate) fn merge_wslenv(existing: &str, add: &[&str]) -> String {
    let mut parts: Vec<String> = existing
        .split(':')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    for item in add {
        let name = item.split('/').next().unwrap_or(item);
        if let Some(pos) = parts.iter().position(|p| p.split('/').next() == Some(name)) {
            parts[pos] = (*item).to_string();
        } else {
            parts.push((*item).to_string());
        }
    }
    parts.join(":")
}

fn wslenv_additions(plan: &Plan) -> Vec<String> {
    let mut add = Vec::new();
    for name in &plan.wslenv_path {
        add.push(format!("{name}/up"));
    }
    for name in &plan.wslenv_plain {
        add.push(format!("{name}/u"));
    }
    add
}

/// What the terminal sees for one bash/zsh prompt redraw: D, A, the prompt
/// text, B. The same bytes PowerShell's wrapper writes, so the mark parser
/// treats them as the same command block. `C` is not part of the prompt; it
/// is printed earlier, when the command starts.
#[cfg(test)]
pub(crate) fn trusted_prompt_frame(exit: i32, nonce: &str, prompt: &str) -> Vec<u8> {
    let mut v = format!("\x1b]133;D;{exit};{nonce}\x07").into_bytes();
    v.extend(format!("\x1b]133;A;{nonce}\x07").into_bytes());
    v.extend(prompt.as_bytes());
    v.extend(format!("\x1b]133;B;{nonce}\x07").into_bytes());
    v
}

/// `PS0` / zsh `preexec`: command start. The parser records the mark and
/// does not treat it as a prompt boundary.
#[cfg(test)]
pub(crate) fn command_started_mark(nonce: &str) -> Vec<u8> {
    format!("\x1b]133;C;{nonce}\x07").into_bytes()
}

/// cmd's `PROMPT`. ST (`ESC \`) rather than BEL, because `$E` can emit ESC
/// and `\` is an ordinary prompt character. No D, so the block has no exit,
/// and no nonce (see [`cmd_setup`]).
#[cfg(test)]
pub(crate) fn cmd_prompt_frame(prompt: &str) -> Vec<u8> {
    let mut v = b"\x1b]133;A\x1b\\".to_vec();
    v.extend(prompt.as_bytes());
    v.extend(b"\x1b]133;B\x1b\\");
    v
}

/// Arguments with `@file:` tokens replaced, environment filled in, and the
/// directory the files live in (None for cmd). The caller deletes that
/// directory when the pane closes.
pub(crate) struct Materialized {
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
    pub dir: Option<PathBuf>,
}

pub(crate) fn materialize(plan: &Plan) -> Result<Materialized, String> {
    let existing = std::env::var("WSLENV").unwrap_or_default();
    let additions: Vec<String> = wslenv_additions(plan);
    let addition_refs: Vec<&str> = additions.iter().map(String::as_str).collect();
    let mut env = plan.env.clone();
    if !additions.is_empty() {
        env.push(("WSLENV".into(), merge_wslenv(&existing, &addition_refs)));
    }
    if plan.files.is_empty() {
        return Ok(Materialized {
            args: plan.args.clone(),
            env,
            dir: None,
        });
    }
    let elevated = plan.elevated;
    // A SACL (the high integrity label) can be set only while
    // SeSecurityPrivilege is enabled. The elevated token has it, disabled.
    let _privilege = elevated.then(PrivilegeGuard::enable);
    let dir = create_integration_dir(elevated).map_err(|e| e.to_string())?;
    let cleanup = IntegrationDir(Some(dir.clone()));
    for (rel, body) in &plan.files {
        let path = resolve_rel(&dir, rel).ok_or_else(|| format!("refusing path {rel}"))?;
        // Create every ancestor between dir and the file's parent, nearest
        // first. CreateDirectoryW does not make intermediates, and fish's
        // hook sits two levels down (fish/vendor_conf.d/bayan.fish).
        let mut ancestors = Vec::new();
        let mut cur = path.parent();
        while let Some(p) = cur {
            if p == dir {
                break;
            }
            ancestors.push(p);
            cur = p.parent();
        }
        for p in ancestors.into_iter().rev() {
            match create_dir_secure(p, elevated) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.to_string()),
            }
        }
        write_secure(&path, body.as_bytes(), elevated).map_err(|e| e.to_string())?;
    }
    let mut args = Vec::with_capacity(plan.args.len());
    for arg in &plan.args {
        if let Some(rel) = arg.strip_prefix("@file:") {
            let path = resolve_rel(&dir, rel).ok_or_else(|| format!("refusing path {rel}"))?;
            args.push(path.display().to_string());
        } else {
            args.push(arg.clone());
        }
    }
    for (key, rel) in &plan.path_env {
        let path = resolve_rel(&dir, rel).ok_or_else(|| format!("refusing path {rel}"))?;
        if key == "HOME" {
            // Always an explicit value, including empty. An inherited
            // BAYAN_SI_HOME from a parent must not survive when this
            // process has no HOME of its own.
            env.push((REAL_HOME_ENV.to_string(), saved_home()));
        }
        let shown = path.display().to_string();
        // cmd expands this one into its own command line
        let quoted = key == crate::aliases::FILE_ENV;
        env.push((
            key.clone(),
            if quoted {
                format!("\"{shown}\"")
            } else {
                shown
            },
        ));
    }
    for (key, rel) in &plan.path_env_prepend {
        let path = if rel.is_empty() {
            dir.clone()
        } else {
            resolve_rel(&dir, rel).ok_or_else(|| format!("refusing path {rel}"))?
        };
        // fish on Windows is an MSYS2 build: it reads XDG_DATA_DIRS entries
        // as POSIX paths and silently never autoloads from Windows-form ones
        // (verified with fish 4.9). Its own native OSC 7 still appears then,
        // which is NOT proof the hook loaded.
        let shown = if key == "XDG_DATA_DIRS" {
            posix_data_dir(&path)
        } else {
            path.display().to_string()
        };
        let existing = std::env::var(key).unwrap_or_default();
        let value = if existing.is_empty() {
            shown
        } else {
            format!("{shown}:{existing}")
        };
        env.push((key.clone(), value));
    }
    let dir = cleanup.disarm();
    Ok(Materialized { args, env, dir })
}

fn saved_home() -> String {
    std::env::var("HOME").unwrap_or_default()
}

/// `C:\dir` → `/c/dir`, the MSYS2 mount form fish expects in XDG_DATA_DIRS.
fn posix_data_dir(path: &Path) -> String {
    let s = path.display().to_string();
    let mut chars = s.chars();
    match (chars.next(), chars.next()) {
        (Some(drive), Some(':')) if drive.is_ascii_alphabetic() => {
            format!(
                "/{}{}",
                drive.to_ascii_lowercase(),
                s[2..].replace('\\', "/")
            )
        }
        _ => s.replace('\\', "/"),
    }
}

fn resolve_rel(dir: &Path, rel: &str) -> Option<PathBuf> {
    if !rel_is_safe(rel) {
        return None;
    }
    Some(dir.join(rel))
}

fn rel_is_safe(rel: &str) -> bool {
    if rel.is_empty() || rel.len() > 80 {
        return false;
    }
    let path = Path::new(rel);
    let mut n = 0;
    for c in path.components() {
        match c {
            Component::Normal(s) => {
                let Some(s) = s.to_str() else {
                    return false;
                };
                if s.is_empty()
                    || s.contains(['\\', '/', ':', '\0'])
                    || s.chars().any(|ch| ch.is_control())
                {
                    return false;
                }
                n += 1;
            }
            _ => return false,
        }
    }
    // Three levels is fish's vendor layout: fish/vendor_conf.d/bayan.fish.
    // Every component is still Normal (no .., root, or drive), so depth
    // cannot escape the directory.
    (1..=3).contains(&n)
}

const DIR_PREFIX: &str = "bayan-si-";

fn integration_dirname(hex: &str) -> String {
    format!("{DIR_PREFIX}{hex}")
}

fn is_integration_dirname(name: &str) -> bool {
    let Some(hex) = name.strip_prefix(DIR_PREFIX) else {
        return false;
    };
    hex.len() == 32 && hex.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `dir` may be deleted only when it is one of our random names sitting
/// directly in the user temp directory or in ProgramData. Anything else
/// (a profile path, `C:\`, a name we did not mint) is left untouched.
pub(crate) fn dir_is_removable(dir: &Path, temp: &Path, programdata: &Path) -> bool {
    let Some(name) = dir.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if !is_integration_dirname(name) {
        return false;
    }
    let Some(parent) = dir.parent() else {
        return false;
    };
    same_dir(parent, temp) || same_dir(parent, programdata)
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| {
        p.to_string_lossy()
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    };
    norm(a) == norm(b)
}

pub(crate) fn remove_integration_dir(dir: &Path) {
    if !dir_is_removable(dir, &std::env::temp_dir(), &programdata_dir()) {
        return;
    }
    remove_our_dir(dir);
}

/// The files in the folders we make, then the folders, deepest first. A
/// junction is not followed: a folder of ours that became one is left.
fn remove_our_dir(dir: &Path) {
    for ours in ["zsh", ELEVATED_HOME_DIR, "fish/vendor_conf.d", "fish", ""] {
        let path = dir.join(ours);
        let linked = path.ancestors().take(3).any(|p| {
            p.starts_with(dir)
                && std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_symlink())
        });
        if !linked {
            let _ = remove_files_here(&path);
            let _ = std::fs::remove_dir(&path);
        }
    }
}

fn remove_files_here(dir: &Path) -> std::io::Result<()> {
    for ent in std::fs::read_dir(dir)? {
        let ent = ent?;
        let path = ent.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if meta.file_type().is_symlink() || meta.is_file() {
            let _ = std::fs::remove_file(&path);
        }
    }
    Ok(())
}

/// Drop `bayan-si-*` directories left behind by a crashed process. Only a
/// name we mint, owned by this user, and last written more than 12 hours
/// ago. A pane that is still open created its directory moments ago.
pub(crate) fn sweep_stale_integration_dirs() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let cutoff =
            std::time::SystemTime::now().checked_sub(std::time::Duration::from_secs(12 * 60 * 60));
        let Some(cutoff) = cutoff else {
            return;
        };
        // TokenOwner, not TokenUser. An elevated token's new directories are
        // owned by Administrators, which is the token owner, not the user SID.
        let Some(sid) = token_owner_sid().ok() else {
            return;
        };
        for parent in [std::env::temp_dir(), programdata_dir()] {
            sweep_parent(&parent, cutoff, &sid);
        }
    });
}

fn sweep_parent(parent: &Path, cutoff: std::time::SystemTime, sid: &str) {
    let Ok(rd) = std::fs::read_dir(parent) else {
        return;
    };
    for ent in rd.flatten() {
        let path = ent.path();
        if !should_sweep(&path, cutoff, sid) {
            continue;
        }
        remove_our_dir(&path);
    }
}

fn should_sweep(path: &Path, cutoff: std::time::SystemTime, sid: &str) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if !is_integration_dirname(name) {
        return false;
    }
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    let Ok(modified) = meta.modified() else {
        return false;
    };
    if modified > cutoff {
        return false;
    }
    owner_sid(path).as_deref() == Some(sid)
}

#[cfg(windows)]
fn owner_sid(path: &Path) -> Option<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::OWNER_SECURITY_INFORMATION;

    let wide = wide_path(path);
    // SAFETY: `wide` is NUL-terminated. GetNamedSecurityInfoW writes an
    // owner SID that points into `sd`, which LocalFree releases after the
    // string copy. ConvertSidToStringSidW allocates `out`, also LocalFree'd.
    unsafe {
        let mut owner = std::ptr::null_mut();
        let mut sd = std::ptr::null_mut();
        let err = GetNamedSecurityInfoW(
            wide.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        );
        if err != 0 || owner.is_null() {
            if !sd.is_null() {
                LocalFree(sd.cast());
            }
            return None;
        }
        let mut out = std::ptr::null_mut();
        let ok = ConvertSidToStringSidW(owner, &mut out);
        LocalFree(sd.cast());
        if ok == 0 || out.is_null() {
            return None;
        }
        let mut n = 0usize;
        while *out.add(n) != 0 {
            n += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(out, n));
        LocalFree(out.cast());
        Some(text)
    }
}

#[cfg(not(windows))]
fn owner_sid(path: &Path) -> Option<String> {
    let _ = path;
    None
}

/// Holds the directory until [`IntegrationDir::disarm`]. Dropping it early
/// (spawn failed) deletes the scripts.
pub(crate) struct IntegrationDir(pub Option<PathBuf>);

impl IntegrationDir {
    pub(crate) fn disarm(mut self) -> Option<PathBuf> {
        self.0.take()
    }
}

impl Drop for IntegrationDir {
    fn drop(&mut self) {
        if let Some(dir) = self.0.take() {
            remove_integration_dir(&dir);
        }
    }
}

fn programdata_dir() -> PathBuf {
    static CACHED: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    CACHED.get_or_init(programdata_from_known_folder).clone()
}

/// `FOLDERID_ProgramData`, not the `PROGRAMDATA` environment variable. That
/// variable is per-user (`HKCU\Environment`), so a medium-integrity process
/// can point it at a directory it owns and then swap the script after we
/// create it.
fn programdata_from_known_folder() -> PathBuf {
    known_folder_programdata().unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
}

#[cfg(windows)]
fn known_folder_programdata() -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramData, SHGetKnownFolderPath};

    // SAFETY: FOLDERID_ProgramData is a static GUID. A null token means the
    // current process. On success `ptr` is a CoTaskMemAlloc string; we copy
    // it and CoTaskMemFree it. A failing HRESULT leaves nothing to free.
    unsafe {
        let mut ptr = std::ptr::null_mut();
        let hr = SHGetKnownFolderPath(&FOLDERID_ProgramData, 0, std::ptr::null_mut(), &mut ptr);
        if hr != 0 || ptr.is_null() {
            return None;
        }
        let mut n = 0usize;
        while *ptr.add(n) != 0 {
            n += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, n));
        CoTaskMemFree(ptr.cast());
        if text.is_empty() {
            None
        } else {
            Some(PathBuf::from(text))
        }
    }
}

#[cfg(not(windows))]
fn known_folder_programdata() -> Option<PathBuf> {
    None
}

/// Where a new integration directory is created. Elevated files go in
/// ProgramData, not under the user profile: the user's temp directory is
/// writable by the medium-integrity token of the same account, which could
/// replace a script between create and the elevated shell reading it.
pub(crate) fn integration_parent(elevated: bool) -> PathBuf {
    if elevated {
        programdata_dir()
    } else {
        std::env::temp_dir()
    }
}

/// DACL Bayan puts on the directory and every file in it.
///
/// Not elevated: the current user's SID only, protected so the directory
/// does not inherit a world-writable ACE. `CU` is not an SDDL alias
/// (CreateDirectory returns error 1337), so the SID comes from the process
/// token. Elevated: SYSTEM and Administrators, plus a high integrity label
/// with no-write-up, so the filtered token cannot rewrite the script the
/// elevated shell is about to read.
pub(crate) fn security_sddl(elevated: bool) -> std::io::Result<String> {
    if elevated {
        Ok("D:P(A;;FA;;;SY)(A;;FA;;;BA)S:(ML;;NW;;;HI)".to_string())
    } else {
        Ok(format!("D:P(A;;FA;;;{})", current_user_sid()?))
    }
}

/// `S-1-…` form of the process token's user. That is the only SDDL trustee
/// that means "this account and nobody else".
#[cfg(windows)]
fn current_user_sid() -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: GetCurrentProcess is a pseudo-handle. OpenProcessToken writes
    // one token, closed before return. The first GetTokenInformation sizes
    // the buffer; the second writes into `buf`, which is pointer-aligned.
    // TOKEN_USER.Sid points into that buffer and stays valid until
    // ConvertSidToStringSidW copies it. LocalFree releases the copy.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut needed = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            CloseHandle(token);
            return Err(std::io::Error::last_os_error());
        }
        let mut buf = vec![0u64; needed.div_ceil(8) as usize];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            buf.as_mut_ptr().cast(),
            (buf.len() * std::mem::size_of::<u64>()) as u32,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut out = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut out) == 0 || out.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let mut n = 0usize;
        while *out.add(n) != 0 {
            n += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(out, n));
        LocalFree(out.cast());
        if text.starts_with("S-1-") {
            Ok(text)
        } else {
            Err(std::io::Error::other("token user was not an SDDL sid"))
        }
    }
}

#[cfg(not(windows))]
fn current_user_sid() -> std::io::Result<String> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "the process token SID is a Windows query",
    ))
}

/// SID that owns objects this process creates. Elevated, that is usually
/// BUILTIN\Administrators rather than the user account.
#[cfg(windows)]
fn token_owner_sid() -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenOwner, TOKEN_OWNER, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // SAFETY: same token and buffer rules as `current_user_sid`. TokenOwner's
    // SID points into `buf` until ConvertSidToStringSidW copies it.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut needed = 0u32;
        GetTokenInformation(token, TokenOwner, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            CloseHandle(token);
            return Err(std::io::Error::last_os_error());
        }
        let mut buf = vec![0u64; needed.div_ceil(8) as usize];
        let ok = GetTokenInformation(
            token,
            TokenOwner,
            buf.as_mut_ptr().cast(),
            (buf.len() * std::mem::size_of::<u64>()) as u32,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let owner = &*buf.as_ptr().cast::<TOKEN_OWNER>();
        let mut out = std::ptr::null_mut();
        if ConvertSidToStringSidW(owner.Owner, &mut out) == 0 || out.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        let mut n = 0usize;
        while *out.add(n) != 0 {
            n += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(out, n));
        LocalFree(out.cast());
        if text.starts_with("S-1-") {
            Ok(text)
        } else {
            Err(std::io::Error::other("token owner was not an SDDL sid"))
        }
    }
}

#[cfg(not(windows))]
fn token_owner_sid() -> std::io::Result<String> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "the token owner SID is a Windows query",
    ))
}

/// Enables `SeSecurityPrivilege` for this function's lifetime, then puts it
/// back. Drop runs on every return, including a failed create.
struct PrivilegeGuard(bool);

impl PrivilegeGuard {
    fn enable() -> Self {
        Self(set_privilege("SeSecurityPrivilege", true))
    }
}

impl Drop for PrivilegeGuard {
    fn drop(&mut self) {
        if self.0 {
            let _ = set_privilege("SeSecurityPrivilege", false);
        }
    }
}

#[cfg(windows)]
fn set_privilege(name: &str, enable: bool) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_SUCCESS};
    use windows_sys::Win32::Security::{
        AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED,
        TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    let wide = wide_str(name);
    // SAFETY: GetCurrentProcess is a pseudo-handle. OpenProcessToken writes
    // one token handle, closed below. LookupPrivilegeValueW writes one LUID.
    // AdjustTokenPrivileges takes that token and a one-entry privilege list
    // that outlives the call. GetLastError is read before CloseHandle, which
    // would otherwise replace it.
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        ) == 0
        {
            return false;
        }
        let mut luid = windows_sys::Win32::Foundation::LUID {
            LowPart: 0,
            HighPart: 0,
        };
        if LookupPrivilegeValueW(std::ptr::null(), wide.as_ptr(), &mut luid) == 0 {
            CloseHandle(token);
            return false;
        }
        let privileges = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: if enable { SE_PRIVILEGE_ENABLED } else { 0 },
            }],
        };
        let ok = AdjustTokenPrivileges(
            token,
            0,
            &privileges,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        let err = GetLastError();
        CloseHandle(token);
        ok != 0 && err == ERROR_SUCCESS
    }
}

#[cfg(not(windows))]
fn set_privilege(name: &str, enable: bool) -> bool {
    let _ = (name, enable);
    false
}

pub(crate) fn random_hex() -> Option<String> {
    let mut bytes = [0u8; 16];
    if !fill_random(&mut bytes) {
        return None;
    }
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from(b"0123456789abcdef"[(b >> 4) as usize]));
        s.push(char::from(b"0123456789abcdef"[(b & 0xf) as usize]));
    }
    Some(s)
}

fn create_integration_dir(elevated: bool) -> std::io::Result<PathBuf> {
    let parent = integration_parent(elevated);
    let mut last = std::io::Error::other("no random name");
    for _ in 0..4 {
        let Some(hex) = random_hex() else {
            return Err(std::io::Error::other("RtlGenRandom failed"));
        };
        let dir = parent.join(integration_dirname(&hex));
        match create_dir_secure(&dir, elevated) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => last = e,
            Err(e) => return Err(e),
        }
    }
    Err(last)
}

#[cfg(windows)]
fn create_dir_secure(path: &Path, elevated: bool) -> std::io::Result<()> {
    with_security(elevated, |sa| {
        let wide = wide_path(path);
        // SAFETY: `wide` is NUL-terminated and outlives the call. `sa` points
        // at a SECURITY_ATTRIBUTES whose descriptor stays alive for the call.
        // A zero return is failure; the descriptor is freed by `with_security`.
        let ok =
            unsafe { windows_sys::Win32::Storage::FileSystem::CreateDirectoryW(wide.as_ptr(), sa) };
        if ok == 0 {
            Err(std::io::Error::last_os_error())
        } else {
            Ok(())
        }
    })
}

#[cfg(not(windows))]
fn create_dir_secure(path: &Path, elevated: bool) -> std::io::Result<()> {
    let _ = (path, elevated);
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "integration directories are created with a Win32 DACL",
    ))
}

#[cfg(windows)]
fn write_secure(path: &Path, body: &[u8], elevated: bool) -> std::io::Result<()> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ,
    };

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_NEW: u32 = 1;

    with_security(elevated, |sa| {
        let wide = wide_path(path);
        // SAFETY: `wide` is NUL-terminated. `sa` is the same shape as in
        // `create_dir_secure`. CREATE_NEW fails if the name exists, so a
        // raced file is not truncated. The share mode is read, not write.
        // INVALID_HANDLE_VALUE is the failure return. CloseHandle releases a
        // real handle.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ,
                sa,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let write = write_all(handle, body);
        // SAFETY: `handle` is the CreateFileW handle from above, not
        // INVALID_HANDLE_VALUE. CloseHandle releases it.
        unsafe { CloseHandle(handle) };
        write
    })
}

#[cfg(not(windows))]
fn write_secure(path: &Path, body: &[u8], elevated: bool) -> std::io::Result<()> {
    let _ = (path, body, elevated);
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "integration files are created with a Win32 DACL",
    ))
}

#[cfg(windows)]
fn write_all(
    handle: windows_sys::Win32::Foundation::HANDLE,
    mut body: &[u8],
) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::WriteFile;
    while !body.is_empty() {
        let mut wrote = 0u32;
        // SAFETY: `body` is readable for `body.len()` bytes. `wrote` is a
        // u32 the call fills. A zero return is failure and nothing past
        // `wrote` is treated as stored.
        let ok = unsafe {
            WriteFile(
                handle,
                body.as_ptr(),
                body.len().min(u32::MAX as usize) as u32,
                &mut wrote,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        if wrote == 0 {
            return Err(std::io::Error::other("short write"));
        }
        body = &body[wrote as usize..];
    }
    Ok(())
}

#[cfg(windows)]
fn with_security<T>(
    elevated: bool,
    f: impl FnOnce(*const windows_sys::Win32::Security::SECURITY_ATTRIBUTES) -> std::io::Result<T>,
) -> std::io::Result<T> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;

    let sddl = wide_str(&security_sddl(elevated)?);
    let mut sd = std::ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated and outlives the call. `sd` receives
    // one LocalAlloc'd descriptor. A zero return leaves `sd` unset. LocalFree
    // releases it after `f` returns, including on error.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            1,
            &mut sd,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 || sd.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    let result = f(&sa);
    // SAFETY: `sd` is the descriptor ConvertString... just allocated. LocalFree
    // releases that one pointer. `f` has returned, so it no longer uses it.
    unsafe { LocalFree(sd.cast()) };
    result
}

#[cfg(windows)]
fn wide_path(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

#[cfg(windows)]
fn wide_str(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// DACL of `path` as an SDDL string. Label and owner are not requested, so
/// this does not need the security privilege.
#[cfg(windows)]
#[cfg(test)]
pub(crate) fn dacl_sddl(path: &Path) -> std::io::Result<String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::ConvertSecurityDescriptorToStringSecurityDescriptorW;
    use windows_sys::Win32::Security::GetFileSecurityW;

    const DACL_SECURITY_INFORMATION: u32 = 0x4;
    let wide = wide_path(path);
    let mut needed = 0u32;
    // SAFETY: the first call passes a null buffer and a zero length, which
    // is the documented way to read `needed`. The second writes `needed`
    // bytes into `buf`. The converted string is LocalFree'd.
    unsafe {
        GetFileSecurityW(
            wide.as_ptr(),
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            0,
            &mut needed,
        );
    }
    if needed == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut buf = vec![0u8; needed as usize];
    // SAFETY: `buf` is writable for `needed` bytes. `wide` is NUL-terminated.
    let ok = unsafe {
        GetFileSecurityW(
            wide.as_ptr(),
            DACL_SECURITY_INFORMATION,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let mut out = std::ptr::null_mut();
    let mut out_len = 0u32;
    // SAFETY: `buf` holds the descriptor from GetFileSecurityW. `out` receives
    // one LocalAlloc'd wide string.
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            buf.as_mut_ptr().cast(),
            1,
            DACL_SECURITY_INFORMATION,
            &mut out,
            &mut out_len,
        )
    };
    if ok == 0 || out.is_null() {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: `out` is the wide string just allocated, and `out_len` counts
    // its code units including the trailing NUL. LocalFree releases it.
    let text = unsafe {
        let n = out_len.saturating_sub(1) as usize;
        let slice = std::slice::from_raw_parts(out, n);
        let text = String::from_utf16_lossy(slice);
        LocalFree(out.cast());
        text
    };
    Ok(text)
}

#[cfg(test)]
pub(crate) fn find_real_bash() -> Option<PathBuf> {
    for candidate in [
        r"C:\Program Files\Git\usr\bin\bash.exe",
        r"C:\Program Files (x86)\Git\usr\bin\bash.exe",
    ] {
        if Path::new(candidate).is_file() {
            return Some(PathBuf::from(candidate));
        }
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).find_map(|dir| {
        let exe = dir.join("bash.exe");
        let text = exe.to_string_lossy().to_ascii_lowercase();
        (exe.is_file() && !text.contains("git-bash")).then_some(exe)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elevated_bash_protection_is_required_even_with_prompt_marks_disabled() {
        let args = vec!["--login".into(), "-i".into()];
        let got =
            elevated_bash_startup(r"C:\Program Files\Git\bin\bash.exe", &args, false, "nonce")
                .expect("valid protected startup")
                .expect("protection cannot be disabled");
        assert!(got.elevated);
        let rc = file(&got, "bash.sh");
        assert!(
            !rc.contains("PROMPT_COMMAND=__bayan_prompt_command"),
            "marks remain off"
        );
        assert!(
            rc.contains("__bayan_home="),
            "protected HOME must still be restored"
        );
        assert_eq!(got.args.first().map(String::as_str), Some("--noprofile"));
        assert!(got.args.iter().any(|arg| arg == "-p"));
    }

    #[test]
    fn elevated_bash_refuses_missing_nonce_and_required_script_failure() {
        let args = vec!["-i".into()];
        assert!(elevated_bash_startup("bash.exe", &args, false, NONCE_OFF).is_err());
        assert!(elevated_bash_startup("bash.exe", &args, true, "").is_err());
        assert!(
            startup_materialization(Err("protected directory unavailable".into()), true).is_err()
        );
        assert!(
            startup_materialization(Err("ordinary optional integration".into()), false)
                .unwrap()
                .is_none()
        );
        let good = Materialized {
            args: vec!["protected".into()],
            env: Vec::new(),
            dir: None,
        };
        assert_eq!(
            startup_materialization(Ok(good), true)
                .unwrap()
                .unwrap()
                .args,
            ["protected"]
        );
    }

    const NONCE: &str = "abc123deadbeef";

    fn bash_git() -> &'static str {
        r"C:\Program Files\Git\usr\bin\bash.exe --login -i"
    }

    fn file<'a>(plan: &'a Plan, rel: &str) -> &'a str {
        plan.files
            .iter()
            .find(|(n, _)| n == rel)
            .map(|(_, b)| b.as_str())
            .unwrap_or_else(|| panic!("missing {rel}"))
    }

    #[test]
    fn bash_rcfile_sources_the_user_bashrc_and_emits_osc_133() {
        let plan = plan(bash_git(), true, false, NONCE).expect("bash");
        assert_eq!(plan.kind, ShellKind::Bash);
        assert_eq!(plan.args[0], "--rcfile");
        assert_eq!(plan.args[1], "@file:bash.sh");
        assert!(plan.args.iter().any(|a| a == "-i"));
        assert!(!plan.args.iter().any(|a| a == "--login" || a == "-l"));
        let rc = file(&plan, "bash.sh");
        assert!(
            rc.contains("declare -p PROMPT_COMMAND"),
            "existing PROMPT_COMMAND must be read"
        );
        let save = rc.find("declare -p PROMPT_COMMAND").unwrap();
        let replace = rc.find("PROMPT_COMMAND=__bayan_prompt_command").unwrap();
        assert!(
            save < replace,
            "save the user's command before replacing it"
        );
        assert!(rc.contains("eval \"$__bayan_cmd\""));
        assert!(rc.contains(r"printf '\033]133;D;%s;%s\007'"));
        assert!(rc.contains(r"printf '\033]133;A;%s\007'"));
        assert!(rc.contains(r"\033]133;B;"));
        assert!(rc.contains(r"\033]133;C;"));
        assert!(rc.contains("unset BAYAN_PROMPT_NONCE"));
        // A login shell does not read ~/.bashrc itself. The profile does,
        // once, when the user wrote it that way.
        assert!(
            !rc.contains(r#". "$HOME/.bashrc""#),
            "login rc must not source bashrc a second time: {rc}"
        );
        assert!(rc.contains("/etc/profile"), "login shell keeps its profile");
        assert!(rc.contains(r#". "$HOME/.bash_profile""#));
        let ret = rc.find("__bayan_ret \"$__bayan_ec\"").unwrap();
        let eval_at = rc.find("eval \"$__bayan_cmd\"").unwrap();
        assert!(ret < eval_at, "restore $? before the user's PROMPT_COMMAND");
        assert!(rc.contains("PIPESTATUS"), "capture the pipeline status");
        let key = rc.find("bind -q backward-delete-char").unwrap();
        let profile = rc.find(r#". "$HOME/.bash_profile""#).unwrap();
        assert!(profile < key, "a key the user's files bound is left alone");
        assert!(
            rc.contains("PS0=\"$(printf"),
            "PS0 is a raw OSC, not a PS1 \\[ \\] wrapper"
        );
        assert!(!rc.contains("PS0=\"\\["));
        assert!(rc.contains(r"\033]9;9;"));
        assert!(rc.contains(r"\033]7;file:///"));
        assert!(
            !rc.contains(NONCE),
            "nonce must not be written into the file"
        );
        assert!(!plan.args.iter().any(|a| a.contains(NONCE)));
    }

    #[test]
    fn a_non_login_bash_sources_bashrc_and_not_the_profile() {
        let plan = plan(r"C:\msys64\usr\bin\bash.exe -i", true, false, NONCE).unwrap();
        let rc = file(&plan, "bash.sh");
        assert!(rc.contains(r#". "$HOME/.bashrc""#));
        assert!(!rc.contains("/etc/profile"));
        assert!(plan.args.contains(&"-i".to_string()));
    }

    #[test]
    fn an_elevated_bash_does_not_source_user_rc_files() {
        let plan = plan(bash_git(), true, true, NONCE).unwrap();
        let rc = file(&plan, "bash.sh");
        assert!(
            !rc.contains("$HOME/"),
            "elevated rc must not name a file under the user's home: {rc}"
        );
        assert!(
            !rc.contains(". /etc/profile"),
            "elevated Git Bash must not source /etc/profile: {rc}"
        );
        assert!(rc.contains("MSYSTEM=UCRT64"), "{rc}");
        assert!(rc.contains("MSYSTEM=MINGW64"), "{rc}");
        let ucrt = rc.find("MSYSTEM=UCRT64").unwrap();
        let mingw = rc.find("MSYSTEM=MINGW64").unwrap();
        assert!(ucrt < mingw, "ucrt64 is preferred over mingw64: {rc}");
        let noprofile = plan
            .args
            .iter()
            .position(|a| a == "--noprofile")
            .expect("--noprofile");
        let interactive = plan.args.iter().position(|a| a == "-i").expect("-i");
        assert!(
            noprofile < interactive,
            "long options must precede -i, got {:?}",
            plan.args
        );
        assert!(!rc.contains(".bashrc"), "{rc}");
        // The system-wide startup file runs before the rcfile, with HOME on
        // an empty directory in the protected folder.
        assert_eq!(
            plan.path_env,
            vec![("HOME".to_string(), ELEVATED_HOME_DIR.to_string())]
        );
        assert!(plan
            .files
            .iter()
            .any(|(rel, _)| rel.starts_with(ELEVATED_HOME_DIR)));
        assert!(rc.contains("BAYAN_SI_HOME"), "{rc}");
        let unelevated = super::plan(bash_git(), true, false, NONCE).unwrap();
        assert!(unelevated.path_env.is_empty());
        assert!(rc.contains(r"printf '\033]133;D;%s;%s\007'"));
        assert_eq!(
            plan.env
                .iter()
                .find(|(k, _)| k == "INPUTRC")
                .map(|(_, v)| v.as_str()),
            Some("/dev/null")
        );
        assert_eq!(
            plan.env
                .iter()
                .find(|(k, _)| k == "HISTFILE")
                .map(|(_, v)| v.as_str()),
            Some("/dev/null")
        );
        assert_eq!(integration_parent(true), programdata_dir());
        let user = std::env::var("USERPROFILE").unwrap_or_default();
        if !user.is_empty() {
            assert!(
                !integration_parent(true).starts_with(&user),
                "elevated scripts must not sit in the user profile"
            );
        }
    }

    #[test]
    fn a_command_of_its_own_is_left_alone() {
        let words = |line: &str| -> Vec<String> { line.split(' ').map(str::to_string).collect() };
        for line in ["-File x.ps1", "-NoLogo -c dir", "/Command dir", "-enc AAAA"] {
            assert!(runs_a_script(&words(line)), "{line}");
        }
        for line in [
            "-NoLogo",
            "-NoProfile -ExecutionPolicy Bypass",
            "-ConfigurationName x",
        ] {
            assert!(!runs_a_script(&words(line)), "{line}");
        }
        assert!(wsl_plan(&words("-d Ubuntu tmux"), false, Vec::new()).is_none());
        assert!(wsl_plan(&words("-d Ubuntu -u root --cd ~"), false, Vec::new()).is_some());
        assert_eq!(
            cmd_args(
                &["/k".into(), r"C:\Program Files\vs.bat".into(), "x64".into()],
                "chcp"
            ),
            ["/k", r#"chcp&"C:\Program Files\vs.bat" x64"#]
        );
    }

    #[test]
    fn wsl_launcher_handles_bash_zsh_and_any_other_default_shell() {
        let cmd = r"C:\Windows\System32\wsl.exe -d Ubuntu-22.04";
        let got = plan(cmd, true, false, NONCE).expect("wsl");
        assert_eq!(got.args[0], "-d");
        assert_eq!(got.args[1], "Ubuntu-22.04");
        assert_eq!(got.args[2], "-e");
        assert_eq!(got.args[3], "/bin/sh");
        assert_eq!(got.args[4], "-c");
        let launch = &got.args[5];
        assert!(launch.contains("wslpath"), "{launch}");
        assert!(launch.contains("getent passwd"), "{launch}");
        assert!(launch.contains("/etc/passwd"), "{launch}");
        assert!(launch.contains("--rcfile"), "bash inside WSL");
        assert!(launch.contains("ZDOTDIR"), "zsh inside WSL");
        assert!(launch.contains("unset BAYAN_PROMPT_NONCE"));
        assert!(
            launch.contains("exec \"$shell\" -i\n"),
            "any other default shell starts with no rcfile"
        );
        let bash = file(&got, "bash.sh");
        assert!(
            !bash.contains(r#". "$HOME/.bashrc""#),
            "WSL login must not source bashrc twice"
        );
        assert!(bash.contains(r#". "$HOME/.profile""#));
        let zshrc = file(&got, "zsh/.zshrc");
        assert!(zshrc.contains("__bayan_source_user .zshrc"));
        assert!(zshrc.contains("__bayan_finish_zdotdir"));
        assert!(launch.contains("BAYAN_USER_ZDOTDIR"), "{launch}");
        assert!(zshrc.contains(r"printf '\033]133;D;%s;%s\007'"));
        assert!(zshrc.contains(r"\033]133;C;"));
        assert!(zshrc.contains("__bayan_ensure_hooks"));
        assert!(file(&got, "zsh/.zshenv").contains("unset BAYAN_PROMPT_NONCE"));
        assert_eq!(
            got.wslenv_path,
            vec!["BAYAN_BASH_RC".to_string(), "BAYAN_ZDOTDIR".to_string()]
        );
        let merged = merge_wslenv(
            "WT_SESSION/u",
            &wslenv_additions(&got)
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        );
        assert!(merged.starts_with("WT_SESSION/u:"));
        assert!(merged.contains("BAYAN_BASH_RC/up"));
        assert!(merged.contains("BAYAN_ZDOTDIR/up"));
        assert!(merged.contains("BAYAN_PROMPT_NONCE/u"));
        // a distro invocation that is already a command is not wrapped
        assert!(plan(
            r"C:\Windows\System32\wsl.exe -d Ubuntu -- exec fish",
            true,
            false,
            NONCE
        )
        .is_none());
    }

    #[test]
    fn elevated_wsl_does_not_source_the_linux_home() {
        let plan = plan(r"C:\Windows\System32\wsl.exe -d Debian", true, true, NONCE).unwrap();
        for (name, body) in &plan.files {
            assert!(
                !body.contains("__bayan_source_user ."),
                "{name} sources a user file while elevated:\n{body}"
            );
            assert!(
                !body.contains(". \"$HOME/"),
                "{name} sources a user file while elevated:\n{body}"
            );
        }
        assert!(plan.wslenv_plain.iter().any(|n| n == "INPUTRC"));
        assert!(plan.wslenv_plain.iter().any(|n| n == "HISTFILE"));
        assert!(file(&plan, "zsh/.zshrc").contains(r"printf '\033]133;A;%s\007'"));
    }

    #[test]
    fn cmd_prompt_emits_a_and_b_without_an_exit_code() {
        let got = plan("cmd.exe", true, false, NONCE).unwrap();
        assert!(got.files.is_empty(), "cmd does not need a script file");
        assert_eq!(got.args[0], "/K");
        let setup = &got.args[1];
        assert!(setup.contains(r"$E]133;A$E\"), "{setup}");
        assert!(setup.contains(r"$E]133;B;cwd=$P$E\"), "{setup}");
        assert!(setup.contains(r"$E]9;9;$P$E\"), "{setup}");
        assert!(!setup.contains("133;D"), "cmd cannot report an exit code");
        assert!(!setup.contains("133;C"), "cmd has no command-start hook");
        // an existing /K is extended, not given a second /K
        let again = plan(
            r"C:\Windows\System32\cmd.exe /K echo hi",
            true,
            false,
            NONCE,
        )
        .unwrap();
        assert_eq!(again.args[0], "/K");
        assert!(again.args[1].contains("echo hi"));
        assert!(again.args[1].starts_with(&cmd_setup()));
    }

    /// Every child of cmd inherits `PROMPT`. A nonce in it, or in a
    /// variable cmd expands into it, is readable by any program in the
    /// pane, which could then mint trusted marks.
    #[test]
    fn cmd_never_carries_the_nonce() {
        for line in ["cmd.exe", "cmd.exe /K echo hi"] {
            let got = plan(line, true, false, NONCE).unwrap();
            let joined = got.args.join(" ");
            assert!(!joined.contains(NONCE), "{joined}");
            assert!(!joined.contains(NONCE_ENV), "{joined}");
            assert!(
                got.env.iter().all(|(k, v)| k != NONCE_ENV && v != NONCE),
                "{:?}",
                got.env
            );
        }
    }

    /// The user's own `PROMPT` sits between A and B (cmd defines `$P$G`
    /// when none is set, so `%PROMPT%` always expands). The code page is
    /// the one Bayan already gives every cmd pane, not an extra one.
    #[test]
    fn cmd_wraps_the_users_prompt_and_keeps_the_pane_code_page() {
        let setup = cmd_setup();
        let a = setup.find("133;A").unwrap();
        let user = setup.find("%PROMPT%").expect("the user's PROMPT is kept");
        let b = setup.find("133;B").unwrap();
        assert!(a < user && user < b, "{setup}");
        assert!(!setup.contains("$P$G"), "do not replace the user's prompt");
        // portable-pty's argv quoting escapes `"` and doubles a final `\`
        assert!(!setup.contains('"') && !setup.ends_with('\\'), "{setup}");
        assert_eq!(setup.matches("chcp").count(), 1, "{setup}");
        assert!(setup.ends_with("&chcp 65001>nul"), "{setup}");
        // The bare-cmd fallback now lives in prepare: integration off means
        // no marks, so the code-page switch is appended as launch arguments.
        let prepared = prepare(
            "cmd.exe",
            None,
            Policy {
                enabled: false,
                elevated: false,
                nonce: "n0nce".into(),
            },
            &Default::default(),
        )
        .unwrap();
        assert_eq!(
            prepared.args,
            vec!["/K".to_string(), "chcp 65001>nul".to_string()]
        );
    }

    #[test]
    fn ctrl_letters_are_bound_by_code_point_and_only_when_needed() {
        assert_eq!(ctrl_letters_ps(&[]), "");
        // A statement added after the wrapper is not an argument of it.
        assert!(powershell_setup(false, true, None, true).ends_with(';'));
        assert!(powershell_setup(false, false, None, false).ends_with(';'));
        let script = ctrl_letters_ps(&[('w', '\''), ('c', 'ؤ')]);
        assert!(script.contains("'w39 c1572'.Split"), "{script}");
        assert_eq!(script.matches('{').count(), script.matches('}').count());
        assert!(!script.contains('\n') && !script.contains('"'));
    }

    #[test]
    fn prepare_powershell_carries_the_nonce_in_env_not_argv() {
        let prepared = prepare(
            "pwsh.exe",
            None,
            Policy {
                enabled: true,
                elevated: false,
                nonce: "n0nce".into(),
            },
            &Default::default(),
        )
        .unwrap();
        assert!(prepared
            .env
            .contains(&("BAYAN_PROMPT_NONCE".to_string(), "n0nce".to_string())));
        let joined = prepared.args.join(" ");
        assert!(joined.contains("133;"), "the prompt wrapper is present");
        assert!(
            !joined.contains("n0nce"),
            "R-08: the nonce never rides the command line"
        );
        assert!(prepared.args.contains(&"-NoProfile".to_string()));
        let take = joined.find("Remove-Item Env:").unwrap();
        let load = joined.find("$PROFILE.CurrentUserCurrentHost").unwrap();
        let wrap = joined.find("133;A").unwrap();
        assert!(
            take < load && load < wrap,
            "the nonce leaves before user code, and the marks wrap its prompt"
        );
    }

    #[test]
    fn powershell_loads_the_profile_unless_elevated_or_told_not_to() {
        let script = |command: &str, elevated: bool| {
            prepare(
                command,
                None,
                Policy {
                    enabled: true,
                    elevated,
                    nonce: "n0nce".into(),
                },
                &Default::default(),
            )
            .unwrap()
            .args
            .join(" ")
        };
        assert!(script("powershell.exe", false).contains("$PROFILE."));
        assert!(script("pwsh.exe -NoLogo", false).contains("$PROFILE."));
        for fast in [
            "powershell.exe -NoProfile",
            "pwsh.exe -nop",
            "pwsh.exe /NOPROFILE",
        ] {
            assert!(!script(fast, false).contains("$PROFILE."), "{fast}");
        }
        assert!(!script("powershell.exe", true).contains("$PROFILE."));
    }

    #[test]
    fn prepare_powershell_opt_out_leaves_no_marks_and_no_nonce() {
        let prepared = prepare(
            "pwsh.exe",
            None,
            Policy {
                enabled: false,
                elevated: false,
                nonce: "n0nce".into(),
            },
            &Default::default(),
        )
        .unwrap();
        assert!(
            prepared.env.is_empty(),
            "no nonce variable without integration"
        );
        assert!(
            !prepared.args.join(" ").contains("133;"),
            "NEW-05: opt-out leaves the wrapper out"
        );
    }

    #[test]
    fn prepare_raw_argv_is_verbatim_and_unwrapped() {
        let argv = vec![
            "cmd.exe".to_string(),
            "/c".to_string(),
            "echo hi".to_string(),
        ];
        let prepared = prepare(
            "cmd.exe",
            Some(&argv),
            Policy {
                enabled: true,
                elevated: false,
                nonce: "n0nce".into(),
            },
            &Default::default(),
        )
        .unwrap();
        assert_eq!(prepared.program, "cmd.exe");
        assert_eq!(prepared.args, vec!["/c".to_string(), "echo hi".to_string()]);
        assert!(prepared.env.is_empty(), "a raw command gets no wrapper");
    }

    #[test]
    fn prepare_bash_keeps_the_nonce_out_of_argv() {
        let prepared = prepare(
            "bash.exe",
            None,
            Policy {
                enabled: true,
                elevated: false,
                nonce: "n0nce".into(),
            },
            &Default::default(),
        )
        .unwrap();
        assert!(
            !prepared.args.join(" ").contains("n0nce"),
            "the nonce never on the command line"
        );
        assert!(prepared
            .env
            .iter()
            .any(|(k, v)| k == "BAYAN_PROMPT_NONCE" && v == "n0nce"));
    }

    #[test]
    fn prepare_refuses_elevated_bash_without_a_nonce() {
        let err = prepare(
            "bash.exe",
            None,
            Policy {
                enabled: true,
                elevated: true,
                nonce: NONCE_OFF.into(),
            },
            &Default::default(),
        )
        .err()
        .unwrap();
        assert!(err.contains("refusing elevated Bash"), "{err}");
    }

    #[test]
    fn shell_integration_off_injects_nothing() {
        for cmd in [
            "powershell.exe",
            "pwsh.exe -NoLogo",
            bash_git(),
            r"C:\Windows\System32\wsl.exe -d Ubuntu",
            "cmd.exe",
        ] {
            assert!(
                plan(cmd, false, false, NONCE).is_none(),
                "{cmd} injected while off"
            );
            assert!(!injection_allowed(false, NONCE));
        }
        assert!(!injection_allowed(true, NONCE_OFF));
        assert!(!injection_allowed(true, ""));
        assert!(injection_allowed(true, NONCE));
    }

    #[test]
    fn an_unknown_shell_is_never_injected() {
        for cmd in [
            "dash.exe",
            "sh.exe",
            r"C:\tools\custom.exe",
            "notbash.exe",
            r"C:\msys64\usr\bin\zsh.exe",
            "",
        ] {
            assert_eq!(shell_kind(cmd), ShellKind::Unknown, "{cmd}");
            assert!(
                plan(cmd, true, false, NONCE).is_none(),
                "{cmd} was injected"
            );
        }
        assert_eq!(
            shell_kind("powershell.exe -NoProfile"),
            ShellKind::PowerShell
        );
        assert!(plan("powershell.exe", true, false, NONCE).is_none());
        assert_eq!(
            shell_kind(r"C:\Program Files\Git\git-bash.exe"),
            ShellKind::Unknown,
            "git-bash.exe is a GUI launcher"
        );
        assert!(plan(r"C:\Program Files\Git\git-bash.exe", true, false, NONCE).is_none());
        assert_eq!(shell_kind("cmd.exe /K chcp 65001"), ShellKind::Cmd);
    }

    #[test]
    fn fish_is_recognized_and_injected() {
        for cmd in ["fish", "fish.exe", r"C:\msys64\usr\bin\fish.exe", "fish -i"] {
            assert_eq!(shell_kind(cmd), ShellKind::Fish, "{cmd}");
            let p = plan(cmd, true, false, NONCE).unwrap_or_else(|| panic!("{cmd}"));
            assert_eq!(p.kind, ShellKind::Fish);
        }
        // a name that merely contains fish is not the shell
        assert_eq!(shell_kind("notfish.exe"), ShellKind::Unknown);
    }

    #[test]
    fn nu_is_recognized_but_uses_native_marks_without_injection() {
        for cmd in ["nu", "nu.exe", r"C:\Program Files\nu\nu.exe", "nu -i"] {
            assert_eq!(shell_kind(cmd), ShellKind::Nu, "{cmd}");
            // Option B: no hook, no nonce in the environment or command line.
            assert!(plan(cmd, true, false, NONCE).is_none(), "{cmd} injected");
        }
        // a name that merely contains nu is not the shell
        assert_eq!(shell_kind("notnu.exe"), ShellKind::Unknown);
    }

    #[test]
    fn fish_plan_injects_the_vendor_hook_and_suppresses_native_marks() {
        let plan = plan(r"C:\msys64\usr\bin\fish.exe", true, false, NONCE).expect("fish");
        assert_eq!(plan.kind, ShellKind::Fish);
        assert_eq!(plan.args[0], "--features=no-mark-prompt");
        assert_eq!(
            plan.path_env_prepend,
            vec![("XDG_DATA_DIRS".to_string(), String::new())]
        );
        assert!(plan.env.iter().any(|(k, v)| k == NONCE_ENV && v == NONCE));
        let hook = file(&plan, "fish/vendor_conf.d/bayan.fish");
        assert!(hook.contains(r"printf '\033]133;A;%s\007'"));
        assert!(hook.contains(r"printf '\033]133;B;%s\007'"));
        assert!(hook.contains(r"printf '\033]133;C;%s\007'"));
        assert!(hook.contains(r"printf '\033]133;D;%s;%s\007'"));
        assert!(hook.contains(r"\033]9;9;"));
        assert!(hook.contains(r"\033]7;file://"));
        assert!(hook.contains("if set -q __bayan_si"), "double-load guard");
        assert!(
            hook.contains(r#"if test -z "$__bayan_nonce""#),
            "empty bail"
        );
        // The nonce leaves the environment before any function is defined,
        // so no user file (loaded after vendor_conf.d) can read it.
        let erase = hook.find("set -e BAYAN_PROMPT_NONCE").unwrap();
        let first_fn = hook.find("function ").unwrap();
        assert!(erase < first_fn, "erase the nonce before user config runs");
        assert!(
            !hook.contains(NONCE),
            "nonce must not be written into the file"
        );
        assert!(!plan.args.iter().any(|a| a.contains(NONCE)));
    }

    #[test]
    fn fish_b_mark_follows_the_prompt_text_not_the_prompt_event() {
        let plan = plan(r"C:\msys64\usr\bin\fish.exe", true, false, NONCE).unwrap();
        let hook = file(&plan, "fish/vendor_conf.d/bayan.fish");
        // The fish_prompt event fires BEFORE the prompt text; B records the
        // input column, so it must come from the wrapped fish_prompt function
        // after the original prompt, never from the event handler itself.
        let event = hook
            .find("__bayan_mark_prompt --on-event fish_prompt")
            .unwrap();
        let preexec = hook.find("__bayan_mark_preexec").unwrap();
        let event_body = &hook[event..preexec];
        assert!(event_body.contains("133;A"));
        // The handler prints A + cwd directly; B appears only inside the
        // wrapped fish_prompt it defines, after the original prompt's output.
        let wrap_at = event_body.find("function fish_prompt").unwrap();
        assert!(
            !event_body[..wrap_at].contains("133;B"),
            "the handler must not print B before the prompt text"
        );
        assert!(event_body.contains("functions --copy fish_prompt __bayan_prompt_orig"));
        let b = event_body.find("133;B").unwrap();
        assert!(wrap_at < b, "B lives inside the wrapped fish_prompt");
        let orig_call = event_body.rfind("__bayan_prompt_orig").unwrap();
        assert!(orig_call < b, "B follows the original prompt's output");
        assert_eq!(hook.matches("133;B").count(), 1, "exactly one B emitter");
        // Re-wrap when a theme redefines fish_prompt after the first prompt.
        assert!(hook.contains("string match -q '*__bayan_prompt_orig*'"));
    }

    #[test]
    fn non_interactive_and_elevated_fish_get_no_injection() {
        for cmd in [
            r"C:\msys64\usr\bin\fish.exe -c echo",
            r"C:\msys64\usr\bin\fish.exe --command=echo",
            r"C:\msys64\usr\bin\fish.exe -n",
            r"C:\msys64\usr\bin\fish.exe --no-execute",
            r"C:\msys64\usr\bin\fish.exe script.fish",
            r"C:\msys64\usr\bin\fish.exe -ic echo",
        ] {
            assert!(plan(cmd, true, false, NONCE).is_none(), "{cmd} injected");
        }
        // No protected startup for elevated fish yet: fail closed.
        assert!(plan(r"C:\msys64\usr\bin\fish.exe", true, true, NONCE).is_none());
    }

    #[test]
    fn fish_value_flags_keep_the_shell_interactive() {
        for cmd in [
            r"C:\msys64\usr\bin\fish.exe -i",
            r"C:\msys64\usr\bin\fish.exe -C echo",
            r"C:\msys64\usr\bin\fish.exe --init-command echo",
            r"C:\msys64\usr\bin\fish.exe --init-command=echo",
            r"C:\msys64\usr\bin\fish.exe --features=no-mark-prompt",
            r"C:\msys64\usr\bin\fish.exe -d exec",
            r"C:\msys64\usr\bin\fish.exe --debug=exec",
            r"C:\msys64\usr\bin\fish.exe -p startup",
            r"C:\msys64\usr\bin\fish.exe --profile startup",
        ] {
            let p = plan(cmd, true, false, NONCE).unwrap_or_else(|| panic!("{cmd}"));
            assert_eq!(p.kind, ShellKind::Fish);
        }
    }

    #[test]
    fn posix_data_dir_translates_drive_paths() {
        assert_eq!(
            posix_data_dir(Path::new(r"C:\Users\Admin\bayan")),
            "/c/Users/Admin/bayan"
        );
        assert_eq!(posix_data_dir(Path::new(r"D:\x")), "/d/x");
    }

    #[test]
    fn materialize_prepends_a_posix_xdg_data_dirs_for_fish() {
        let plan = plan(r"C:\msys64\usr\bin\fish.exe", true, false, NONCE).unwrap();
        let done = materialize(&plan).expect("materialize fish");
        let dir = done.dir.expect("fish integration dir");
        let value = done
            .env
            .iter()
            .find(|(k, _)| k == "XDG_DATA_DIRS")
            .map(|(_, v)| v.clone())
            .expect("XDG_DATA_DIRS entry");
        // MSYS2 fish silently ignores Windows-form entries.
        assert!(value.starts_with(&posix_data_dir(&dir)), "{value}");
        assert!(!value.contains('\\'), "{value}");
        if let Ok(existing) = std::env::var("XDG_DATA_DIRS") {
            assert!(value.ends_with(&existing), "keep the user's dirs: {value}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Live characterization (ignored; needs fish at C:\msys64\usr\bin\fish.exe):
    /// spawn fish in a PTY with the Bayan hook and a user config that defines
    /// its own fish_prompt, then assert the ordering the trust model needs:
    /// A → cwd → prompt text → B (B records the input column, so it must land
    /// after the prompt), C before execution, D with the real exit code, no
    /// native nonce-less marks, and the nonce gone from the environment.
    /// Override the hook with BAYAN_FISH_HOOK_FILE to iterate.
    /// Run: cargo test -- --ignored fish_hook_mark_ordering --nocapture
    #[test]
    #[ignore]
    fn fish_hook_mark_ordering_characterization() {
        use portable_pty::{native_pty_system, CommandBuilder, PtySize};
        use std::io::{Read, Write};
        let fish = r"C:\msys64\usr\bin\fish.exe";
        if !std::path::Path::new(fish).is_file() {
            eprintln!("fish not installed; skipping characterization");
            return;
        }
        let hook = std::env::var("BAYAN_FISH_HOOK_FILE")
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_else(|| FISH_HOOK.to_string());
        let temp = std::env::temp_dir().join(format!("bayan-fish-probe-{}", std::process::id()));
        let conf = temp.join("fish").join("vendor_conf.d");
        std::fs::create_dir_all(&conf).expect("conf dir");
        std::fs::write(conf.join("bayan.fish"), &hook).expect("write hook");
        // The vendor hook loads BEFORE this user config, so the B-after-
        // prompt wrap must pick up the config's fish_prompt, not the default.
        let config = temp.join("config").join("fish");
        std::fs::create_dir_all(&config).expect("config dir");
        std::fs::write(
            config.join("config.fish"),
            "set -g fish_greeting ''\nfunction fish_prompt\n    printf 'BAYAN-TEST> '\nend\n",
        )
        .expect("write config");
        let posix = |p: &std::path::Path| {
            let s = p.display().to_string();
            let drive = s.chars().next().unwrap_or('c').to_ascii_lowercase();
            format!("/{drive}{}", s[2..].replace('\\', "/"))
        };
        let nonce_check = temp.join("nonce-check.txt");
        let mut cmd = CommandBuilder::new(fish);
        cmd.arg("--features=no-mark-prompt,no-query-term");
        cmd.arg("-i");
        cmd.env("XDG_DATA_DIRS", posix(&temp));
        cmd.env("XDG_CONFIG_HOME", posix(&temp.join("config")));
        cmd.env("BAYAN_PROMPT_NONCE", NONCE);
        cmd.env("TERM", "xterm-256color");
        let path = std::env::var("PATH").unwrap_or_default();
        cmd.env("PATH", format!("C:\\msys64\\usr\\bin;{path}"));
        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("openpty");
        let mut reader = pair.master.try_clone_reader().expect("reader");
        let writer = std::sync::Arc::new(std::sync::Mutex::new(
            pair.master.take_writer().expect("writer"),
        ));
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let cap = captured.clone();
        let reply = writer.clone();
        let drain = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut q = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        cap.lock().unwrap().extend_from_slice(&buf[..n]);
                        q.extend_from_slice(&buf[..n]);
                        // Answer terminal queries so fish does not block.
                        if q.windows(4).any(|w| w == b"\x1b[6n") {
                            let _ = reply.lock().unwrap().write_all(b"\x1b[1;1R");
                        }
                        if q.windows(3).any(|w| w == b"\x1b[c" || w == b"\x1b[0c") {
                            let _ = reply.lock().unwrap().write_all(b"\x1b[?6c");
                        }
                        let _ = reply.lock().unwrap().flush();
                        if q.len() > 8 {
                            q.drain(..q.len() - 8);
                        }
                    }
                }
            }
        });
        let mut child = pair.slave.spawn_command(cmd).expect("spawn fish");
        drop(pair.slave);
        std::thread::sleep(std::time::Duration::from_millis(900));
        // Write the nonce check to a file: the typed command itself echoes
        // into the capture, so only a side channel can prove the env state.
        let nonce_cmd = format!(
            "if set -q BAYAN_PROMPT_NONCE; echo leaked > {}; else; echo clean > {}; end\r",
            posix(&nonce_check),
            posix(&nonce_check)
        );
        for line in [
            b"echo hello\r".as_slice(),
            b"false\r",
            nonce_cmd.as_bytes(),
            b"exit\r",
        ] {
            let mut w = writer.lock().unwrap();
            w.write_all(line).expect("write");
            w.flush().expect("flush");
            drop(w);
            std::thread::sleep(std::time::Duration::from_millis(700));
        }
        let _ = child.kill();
        let _ = child.wait();
        drop(pair.master);
        let _ = drain.join();
        let bytes = captured.lock().unwrap().clone();
        let mut s = String::new();
        for &b in &bytes {
            match b {
                0x1b => s.push_str("<ESC>"),
                0x07 => s.push_str("<BEL>"),
                b'\r' => s.push_str("<CR>"),
                b'\n' => s.push_str("<LF>\n"),
                0x20..=0x7e => s.push(b as char),
                _ => s.push_str(&format!("<{b:02x}>")),
            }
        }
        eprintln!(
            "=== fish capture ({} bytes) ===\n{s}\n=== end ===",
            bytes.len()
        );
        let find = |needle: &[u8]| bytes.windows(needle.len()).position(|w| w == needle);
        let a = find(format!("\x1b]133;A;{NONCE}\x07").as_bytes()).expect("A mark");
        let b = find(format!("\x1b]133;B;{NONCE}\x07").as_bytes()).expect("B mark");
        assert!(a < b, "A must precede B");
        let between = String::from_utf8_lossy(&bytes[a..b]);
        assert!(
            between.contains("BAYAN-TEST>"),
            "the prompt text must be drawn between A and B (B records the input column): {between:?}"
        );
        let c = find(format!("\x1b]133;C;{NONCE}\x07").as_bytes()).expect("C mark");
        let d0 = find(format!("\x1b]133;D;0;{NONCE}\x07").as_bytes()).expect("D;0 after echo");
        let d1 = find(format!("\x1b]133;D;1;{NONCE}\x07").as_bytes()).expect("D;1 after false");
        assert!(b < c && c < d0 && d0 < d1, "B < C < D;0 < D;1");
        assert!(
            find(b"\x1b]133;A\x07").is_none() && find(b"\x1b]133;B\x07").is_none(),
            "native nonce-less marks must stay suppressed"
        );
        let nonce_state = std::fs::read_to_string(&nonce_check).unwrap_or_default();
        assert_eq!(
            nonce_state.trim(),
            "clean",
            "the nonce must leave the environment before user config runs"
        );
        let _ = std::fs::remove_dir_all(&temp);
    }

    /// Live nu characterization (ignored; needs nu at
    /// C:\Users\Admin\AppData\Local\Programs\nu\bin\nu.exe). Captures the raw
    /// escape stream of a nu REPL. With no overrides it captures nu's NATIVE
    /// OSC 133/633 marks — the Option B baseline Bayan relies on (untrusted,
    /// like cmd). The overrides record the Option A injection path that was
    /// explored and REJECTED (config.nu runs before vendor autoload, so the
    /// nonce cannot be erased before user files; and nu has no post-prompt
    /// hook for a trusted B):
    ///   NU_HOOK_FILE   — vendor/autoload/bayan.nu contents (XDG_DATA_HOME)
    ///   NU_CONFIG_FILE — user config.nu contents (--config-home)
    /// Run: cargo test -- --ignored nu_mark_ordering --nocapture
    #[test]
    #[ignore]
    fn nu_mark_ordering_characterization() {
        use portable_pty::{native_pty_system, CommandBuilder, PtySize};
        use std::io::{Read, Write};
        let nu = r"C:\Users\Admin\AppData\Local\Programs\nu\bin\nu.exe";
        if !std::path::Path::new(nu).is_file() {
            eprintln!("nu not installed; skipping characterization");
            return;
        }
        let temp = std::env::temp_dir().join(format!("bayan-nu-probe-{}", std::process::id()));
        let data = temp.join("data").join("nushell");
        let config = temp.join("config");
        std::fs::create_dir_all(&config).expect("config dir");
        let default_config = "$env.config.show_banner = false\n\
             $env.PROMPT_COMMAND = {|| \"BAYAN-TEST> \" }\n\
             $env.PROMPT_COMMAND_RIGHT = {|| \"\" }\n";
        let config_body = std::env::var("NU_CONFIG_FILE")
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .unwrap_or_else(|| default_config.to_string());
        std::fs::write(config.join("config.nu"), &config_body).expect("write config");
        std::fs::write(config.join("env.nu"), "").expect("write env");
        if let Some(hook) = std::env::var("NU_HOOK_FILE")
            .ok()
            .and_then(|p| std::fs::read_to_string(p).ok())
        {
            let autoload = data.join("vendor").join("autoload");
            std::fs::create_dir_all(&autoload).expect("autoload dir");
            std::fs::write(autoload.join("bayan.nu"), &hook).expect("write hook");
        }
        let mut cmd = CommandBuilder::new(nu);
        cmd.arg("--config-home");
        cmd.arg(config.display().to_string());
        cmd.env("XDG_DATA_HOME", temp.join("data").display().to_string());
        cmd.env("BAYAN_PROMPT_NONCE", NONCE);
        cmd.env("TERM", "xterm-256color");
        let pty = native_pty_system();
        let pair = pty
            .openpty(PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .expect("openpty");
        let mut reader = pair.master.try_clone_reader().expect("reader");
        let writer = std::sync::Arc::new(std::sync::Mutex::new(
            pair.master.take_writer().expect("writer"),
        ));
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
        let cap = captured.clone();
        let reply = writer.clone();
        let drain = std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            let mut q = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        cap.lock().unwrap().extend_from_slice(&buf[..n]);
                        q.extend_from_slice(&buf[..n]);
                        if q.windows(4).any(|w| w == b"\x1b[6n") {
                            let _ = reply.lock().unwrap().write_all(b"\x1b[1;1R");
                        }
                        if q.windows(3).any(|w| w == b"\x1b[c" || w == b"\x1b[0c") {
                            let _ = reply.lock().unwrap().write_all(b"\x1b[?6c");
                        }
                        let _ = reply.lock().unwrap().flush();
                        if q.len() > 8 {
                            q.drain(..q.len() - 8);
                        }
                    }
                }
            }
        });
        let mut child = pair.slave.spawn_command(cmd).expect("spawn nu");
        drop(pair.slave);
        std::thread::sleep(std::time::Duration::from_millis(1200));
        for line in [b"echo hello\r".as_slice(), b"false\r", b"exit\r"] {
            let mut w = writer.lock().unwrap();
            w.write_all(line).expect("write");
            w.flush().expect("flush");
            drop(w);
            std::thread::sleep(std::time::Duration::from_millis(800));
        }
        let _ = child.kill();
        let _ = child.wait();
        drop(pair.master);
        let _ = drain.join();
        let bytes = captured.lock().unwrap().clone();
        let mut s = String::new();
        for &b in &bytes {
            match b {
                0x1b => s.push_str("<ESC>"),
                0x07 => s.push_str("<BEL>"),
                b'\r' => s.push_str("<CR>"),
                b'\n' => s.push_str("<LF>\n"),
                0x20..=0x7e => s.push(b as char),
                _ => s.push_str(&format!("<{b:02x}>")),
            }
        }
        eprintln!(
            "=== nu capture ({} bytes) ===\n{s}\n=== end ===",
            bytes.len()
        );
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn integration_descriptors_are_not_world_writable() {
        let user = security_sddl(false).expect("current user sid");
        let admin = security_sddl(true).expect("elevated sddl");
        for s in [&user, &admin] {
            assert!(s.contains("D:P"), "{s}");
            assert!(!s.contains("WD"), "Everyone must not be granted: {s}");
            assert!(!s.contains("AU"), "{s}");
            assert!(!s.contains("BU"), "{s}");
            // `CU` is not an SDDL alias; CreateDirectory rejects it.
            assert!(!s.contains(";;;CU)"), "{s}");
        }
        assert!(user.contains("S-1-"), "{user}");
        assert!(admin.contains("BA") && admin.contains("SY"), "{admin}");
        assert!(admin.contains("HI") && admin.contains("NW"), "{admin}");
    }

    #[test]
    fn only_our_random_directory_is_removed() {
        let temp = Path::new(r"C:\Users\a\AppData\Local\Temp");
        let data = Path::new(r"C:\ProgramData");
        let good = "bayan-si-0123456789abcdef0123456789abcdef";
        assert!(dir_is_removable(&temp.join(good), temp, data));
        assert!(dir_is_removable(&data.join(good), temp, data));
        assert!(!dir_is_removable(
            &Path::new(r"C:\Users\a").join(good),
            temp,
            data
        ));
        assert!(!dir_is_removable(
            &Path::new(r"C:\Windows").join(good),
            temp,
            data
        ));
        assert!(!dir_is_removable(&temp.join("bayan-si-short"), temp, data));
        assert!(!dir_is_removable(&temp.join("not-ours"), temp, data));
        assert!(!dir_is_removable(Path::new(r"C:\"), temp, data));
    }

    #[test]
    fn file_tokens_cannot_escape_the_directory() {
        let dir = Path::new(r"C:\ProgramData\bayan-si-0123456789abcdef0123456789abcdef");
        assert_eq!(resolve_rel(dir, "bash.sh").unwrap(), dir.join("bash.sh"));
        assert_eq!(
            resolve_rel(dir, "zsh/.zshrc").unwrap(),
            dir.join("zsh").join(".zshrc")
        );
        assert_eq!(
            resolve_rel(dir, "fish/vendor_conf.d/bayan.fish").unwrap(),
            dir.join("fish").join("vendor_conf.d").join("bayan.fish")
        );
        for bad in [
            "../x",
            r"..\x",
            "/etc/passwd",
            r"C:\x",
            "a/b/c/d",
            "fish/../../x",
            "",
            "a\u{0000}b",
        ] {
            assert!(resolve_rel(dir, bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn wslenv_keeps_the_user_entries_and_replaces_ours() {
        assert_eq!(
            merge_wslenv(
                "FOO/p:BAYAN_BASH_RC/p:BAR/u",
                &["BAYAN_BASH_RC/up", "BAYAN_PROMPT_NONCE/u"]
            ),
            "FOO/p:BAYAN_BASH_RC/up:BAR/u:BAYAN_PROMPT_NONCE/u"
        );
        assert_eq!(merge_wslenv("", &["BAYAN_BASH_RC/up"]), "BAYAN_BASH_RC/up");
    }

    /// The directory really is created with that DACL, not only described.
    #[cfg(windows)]
    #[test]
    fn a_secure_directory_is_unique_and_not_world_writable() {
        let dir = create_integration_dir(false).expect("create");
        let sddl = dacl_sddl(&dir).expect("dacl");
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        remove_integration_dir(&dir);
        assert!(is_integration_dirname(&name), "{name}");
        assert!(!sddl.contains("WD"), "world-writable: {sddl}");
        assert!(!sddl.contains("AU"), "{sddl}");
        assert!(!std::fs::metadata(&dir).is_ok(), "cleanup left {dir:?}");
    }

    #[test]
    fn one_shot_bash_and_the_gui_launcher_are_not_injected() {
        for cmd in [
            r"C:\Program Files\Git\usr\bin\bash.exe -c ls",
            r"C:\Program Files\Git\usr\bin\bash.exe -lc echo",
            r"C:\Program Files\Git\usr\bin\bash.exe script.sh",
            r"C:\Program Files\Git\git-bash.exe",
        ] {
            assert!(plan(cmd, true, false, NONCE).is_none(), "{cmd}");
        }
        let plain = plan(r"C:\Program Files\Git\usr\bin\bash.exe", true, false, NONCE).unwrap();
        assert!(plain.args.iter().any(|a| a == "-i"));
        assert!(plain.env.iter().all(|(k, _)| k != "INPUTRC"));
    }

    #[test]
    fn elevated_scripts_ignore_the_programdata_environment_variable() {
        let previous = std::env::var_os("PROGRAMDATA");
        std::env::set_var("PROGRAMDATA", r"C:\Users\me\planted-programdata");
        let parent = integration_parent(true);
        match previous {
            Some(value) => std::env::set_var("PROGRAMDATA", value),
            None => std::env::remove_var("PROGRAMDATA"),
        }
        assert_ne!(parent, PathBuf::from(r"C:\Users\me\planted-programdata"));
        assert!(
            parent
                .to_string_lossy()
                .to_ascii_lowercase()
                .contains("programdata"),
            "{parent:?}"
        );
    }

    #[test]
    fn cwd_reports_are_cached_and_percent_encode_every_byte() {
        let bash_plan = plan(bash_git(), true, false, NONCE).unwrap();
        let rc = file(&bash_plan, "bash.sh");
        assert!(
            rc.contains("__bayan_pwd_cache"),
            "cygpath once per directory"
        );
        assert!(
            rc.contains("od -An -tx1"),
            "encode UTF-8 bytes, not characters"
        );
        assert!(rc.contains("%${b^^}") || rc.contains("%${(U)b}"));
        let wsl = plan(r"C:\Windows\System32\wsl.exe -d Ubuntu", true, false, NONCE).unwrap();
        let zsh = file(&wsl, "zsh/.zshrc");
        assert!(zsh.contains("__bayan_pct"));
        assert!(zsh.contains("__bayan_pwd_cache"));
        // A miss is cached too: a WSL home (`\\wsl.localhost\…`) or a
        // failed cygpath must not fork a converter on every prompt.
        for (name, body) in [("bash", rc), ("zsh", zsh)] {
            let f = body.split("__bayan_report_cwd() {").nth(1).unwrap();
            let f = &f[..f.find("\n}\n").unwrap()];
            let stored = f.find("__bayan_pwd_cache=$PWD").expect(name);
            let first_return = f.find("|| return 0").expect(name);
            assert!(stored < first_return, "{name} caches only hits:\n{f}");
        }
    }

    #[test]
    fn stale_integration_directories_go_and_fresh_ones_stay() {
        let parent =
            std::env::temp_dir().join(format!("bayan-sweep-{}", random_hex().expect("random")));
        std::fs::create_dir(&parent).unwrap();
        let old = parent.join(integration_dirname(&"ab".repeat(16)));
        std::fs::create_dir(&old).unwrap();
        let sid = token_owner_sid().expect("token owner");
        assert_eq!(
            owner_sid(&old).as_deref(),
            Some(sid.as_str()),
            "a directory this process created is owned by the token owner"
        );
        // Rewriting a directory timestamp is Access Denied on the CI runner.
        // A cutoff behind "now" is a fresh pane; a cutoff ahead of "now" is
        // the same comparison as a 12-hour-old directory.
        let past = std::time::SystemTime::now()
            .checked_sub(std::time::Duration::from_secs(12 * 60 * 60))
            .unwrap();
        sweep_parent(&parent, past, &sid);
        assert!(
            old.exists(),
            "a directory from this run is not 12 hours old"
        );
        let future = std::time::SystemTime::now()
            .checked_add(std::time::Duration::from_secs(60))
            .unwrap();
        sweep_parent(&parent, future, "S-1-5-99");
        assert!(
            old.exists(),
            "another user's directory is not ours to delete"
        );
        sweep_parent(&parent, future, &sid);
        assert!(
            !old.exists(),
            "a directory older than the cutoff is removed"
        );
        let _ = std::fs::remove_dir_all(&parent);
    }

    /// Git Bash on the Windows runner executes the generated rcfile. A missing
    /// bash on a developer machine skips; CI must have it.
    #[test]
    fn real_bash_keeps_the_exit_status_and_sources_bashrc_once() {
        let Some(bash) = find_real_bash() else {
            if std::env::var_os("GITHUB_ACTIONS").is_some() {
                panic!("Git Bash is required on the Windows CI runner");
            }
            return;
        };
        let home =
            std::env::temp_dir().join(format!("bayan-bash-home-{}", random_hex().expect("random")));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir(&home).unwrap();
        std::fs::write(
            home.join(".bashrc"),
            "echo BASHRC >> \"$HOME/bashrc.count\"\nPROMPT_COMMAND='echo USER_PC_SAW=$?'\n",
        )
        .unwrap();
        let rc_path = home.join("bayan-rc.sh");
        let rc = bash_rc(false, true, false);
        std::fs::write(&rc_path, &rc).unwrap();
        // A non-login bash keeps the Windows PATH, which need not hold
        // Git's usr\bin (cygpath, od). A login shell's /etc/profile adds it.
        let mut path = std::ffi::OsString::from(bash.parent().unwrap());
        path.push(";");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let mut child = std::process::Command::new(&bash)
            .arg("--rcfile")
            .arg(&rc_path)
            .arg("-i")
            .env("PATH", &path)
            .env("HOME", &home)
            .env("USERPROFILE", &home)
            .env("BAYAN_PROMPT_NONCE", "n0nce")
            .env_remove("BASH_ENV")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn bash");
        let mut stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut stdout, &mut buf);
            buf
        });
        let mut stdin = child.stdin.take().unwrap();
        use std::io::Write;
        writeln!(stdin, "false").unwrap();
        writeln!(stdin, "(exit 7)").unwrap();
        writeln!(stdin, "mkdir -p \"$HOME/بيان\"").unwrap();
        writeln!(stdin, "cd \"$HOME/بيان\"").unwrap();
        writeln!(stdin, "printf 'CD_DONE\\n'").unwrap();
        writeln!(stdin, "exit").unwrap();
        drop(stdin);
        let start = std::time::Instant::now();
        loop {
            if child.try_wait().ok().flatten().is_some() {
                break;
            }
            if start.elapsed() > std::time::Duration::from_secs(20) {
                let _ = child.kill();
                let _ = child.wait();
                panic!("bash did not exit");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        let output = reader.join().expect("stdout");
        let text = String::from_utf8_lossy(&output);
        let count = std::fs::read_to_string(home.join("bashrc.count")).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(
            count.lines().filter(|l| l.contains("BASHRC")).count(),
            1,
            "bashrc once, output:\n{text}"
        );
        assert!(text.contains("USER_PC_SAW=1"), "{text}");
        assert!(text.contains("USER_PC_SAW=7"), "{text}");
        assert!(text.contains("]133;D;1;"), "{text}");
        assert!(text.contains("]133;D;7;"), "{text}");
        assert!(text.contains("CD_DONE"), "{text}");
        assert!(
            text.contains("%D8%A8"),
            "Arabic directory must be percent-encoded in OSC 7:\n{text}"
        );
        assert!(!text.contains('\u{1}'), "PS0 leaked SOH:\n{text}");
    }

    #[test]
    fn elevated_git_bash_sets_path_without_sourcing_profile() {
        let rc = bash_rc(true, false, true);
        assert!(
            !rc.contains(". /etc/profile"),
            "elevated Git Bash must not source /etc/profile: {rc}"
        );
        let msystem = rc.find("MSYSTEM=UCRT64").expect("MSYSTEM is set");
        let prefix = rc.find("/ucrt64/bin").expect("ucrt64 bin is on PATH");
        let hooks = rc.find("printf '\\033]133;D;%s;%s\\007'").unwrap();
        assert!(msystem < hooks && prefix < hooks, "{rc}");
    }

    #[test]
    fn elevated_git_bash_keeps_the_system_prompt() {
        assert!(
            !BASH_ELEVATED_ENV.contains("PS1="),
            "elevated Git Bash must keep the prompt Git already set:\n{BASH_ELEVATED_ENV}"
        );
        assert!(!BASH_ELEVATED_HOME.contains("PS1="), "{BASH_ELEVATED_HOME}");
    }

    #[test]
    fn elevated_non_login_bash_restores_home() {
        for cmd in [
            r"C:\Program Files\Git\usr\bin\bash.exe",
            r"C:\Program Files\Git\usr\bin\bash.exe -i",
            r"C:\Program Files\Git\usr\bin\bash.exe --noprofile --login -i",
            r"C:\msys64\usr\bin\bash.exe -i",
        ] {
            let plan = plan(cmd, true, true, NONCE).unwrap();
            let rc = file(&plan, "bash.sh");
            assert!(rc.contains("HOME=$__bayan_home"), "{cmd}\n{rc}");
            assert!(rc.contains("/usr/bin/cygpath"), "{cmd}");
            assert!(rc.contains("readonly BASH_COMPLETION_USER_DIR"), "{cmd}");
            assert!(rc.contains("unset XDG_DATA_HOME"), "{cmd}");
            let used = rc.find("${BAYAN_SI_HOME:").expect(cmd);
            let cleared = rc.find("unset BAYAN_SI_HOME").expect(cmd);
            assert!(used < cleared, "{cmd} leaves BAYAN_SI_HOME exported");
        }
    }

    #[test]
    fn elevated_wsl_moves_home_before_reading_the_profile() {
        let plan = plan(r"C:\Windows\System32\wsl.exe -d Ubuntu", true, true, NONCE).unwrap();
        let wsl = file(&plan, "bash.sh");
        let saved = wsl.find("__bayan_real_home=$HOME").expect("save HOME");
        let safe = wsl
            .find("__bayan_safe=$(CDPATH=")
            .expect("rcfile directory");
        let moved = wsl.find("HOME=$__bayan_safe").expect("HOME moves");
        let sourced = wsl.find(". /etc/profile").expect("profile");
        let restored = wsl
            .find("HOME=$__bayan_real_home")
            .expect("HOME comes back");
        assert!(
            saved < safe && safe < moved && moved < sourced && sourced < restored,
            "{wsl}"
        );
    }

    #[test]
    fn elevated_wsl_clears_inherited_completion_paths() {
        let plan = plan(r"C:\Windows\System32\wsl.exe -d Ubuntu", true, true, NONCE).unwrap();
        let wsl = file(&plan, "bash.sh");
        let sourced = wsl.find(". /etc/profile").expect("profile");
        for var in [
            "unset XDG_DATA_HOME",
            "unset XDG_DATA_DIRS",
            "unset XDG_CONFIG_HOME",
            "unset BASH_COMPLETION_USER_FILE",
            "unset BASH_COMPLETION_COMPAT_DIR",
            "unset BASH_COMPLETION_USER_DIR",
        ] {
            let at = wsl.find(var).unwrap_or_else(|| panic!("missing {var}"));
            assert!(
                at < sourced,
                "{var} must be cleared before the profile:\n{wsl}"
            );
        }
    }

    #[test]
    fn elevated_completion_user_dir_is_the_integration_directory() {
        let git_plan = plan(bash_git(), true, true, NONCE).unwrap();
        let wsl_plan = plan(r"C:\Windows\System32\wsl.exe -d Ubuntu", true, true, NONCE).unwrap();
        let git = file(&git_plan, "bash.sh");
        let wsl = file(&wsl_plan, "bash.sh");
        for (name, rc) in [("git", git), ("wsl", wsl)] {
            assert!(
                rc.contains("BASH_COMPLETION_USER_DIR=$__bayan_completion_dir"),
                "{name}"
            );
            assert!(rc.contains("readonly BASH_COMPLETION_USER_DIR"), "{name}");
            assert!(!rc.contains("BASH_COMPLETION_USER_DIR=$HOME"), "{name}");
        }
        assert!(
            git.contains(r#"__bayan_completion_dir="${__bayan_here%/*}/bash-completion""#),
            "{git}"
        );
        assert!(wsl.contains("__bayan_completion_dir=$__bayan_safe/bash-completion"));
        // The loader must see the real PATH, then a non-empty safe one.
        // Returning `$PATH` unchanged, or assigning PATH before the filter
        // runs, fails the planted-completion test below.
        assert!(wsl.contains("local __bayan_sp"));
        assert!(wsl.contains(r"__bayan_sp=\$(__bayan_safe_path)"));
        assert!(wsl.contains(r"local PATH=\${__bayan_sp:-/usr/sbin:/usr/bin:/sbin:/bin}"));
        assert!(wsl.contains("/mnt|/mnt/*|*/mnt/*"));
        // no -L: the path handed to stat has no link left in it
        assert!(wsl.contains("/usr/bin/stat -c %u -- \"$_q\""));
        assert!(!wsl.contains("/usr/bin/stat -L"));
        assert!(wsl.contains(r#"[ "$_uid" = 0 ]"#));
        // the directory is resolved before it is judged, and the real
        // path of a command goes through the same test
        assert!(wsl.contains("cd -P -- \"$_d\""));
        assert!(wsl.contains("__bayan_wrap_realcommand"));
        assert!(wsl.contains("*[2367]?|*[2367]"));
        // the command is found by position, not taken to be the last word
        assert!(wsl.contains(r"__bayan_a[__bayan_i]=\${__bayan_a[__bayan_i]##*/}"));
        assert!(!wsl.contains("__bayan_a[-1]"));
    }

    #[test]
    fn elevated_zsh_login_stops_reading_rc_files_before_exit() {
        let elevated = plan(r"C:\Windows\System32\wsl.exe -d Ubuntu", true, true, NONCE).unwrap();
        let zlogin = file(&elevated, "zsh/.zlogin");
        assert!(
            zlogin.trim_end().ends_with("unsetopt rcs"),
            "exit would read ~/.zlogout: {zlogin}"
        );
        let ordinary = plan(r"C:\Windows\System32\wsl.exe -d Ubuntu", true, false, NONCE).unwrap();
        assert!(
            !file(&ordinary, "zsh/.zlogin").contains("unsetopt rcs"),
            "a normal login zsh still runs the user's .zlogout"
        );
    }

    #[test]
    fn a_user_zdotdir_change_clears_the_unset_flag() {
        let plan = plan(r"C:\Windows\System32\wsl.exe -d Ubuntu", true, false, NONCE).unwrap();
        let env = file(&plan, "zsh/.zshenv");
        let start = env.find("__bayan_source_user()").unwrap();
        let end = env.find("__bayan_finish_zdotdir()").unwrap();
        let body = &env[start..end];
        let sourced = body.find("source \"$ZDOTDIR/$_file\"").unwrap();
        let cleared = body.find("unset BAYAN_ZDOTDIR_UNSET").unwrap();
        assert!(sourced < cleared, "{body}");
    }

    /// Elevated Git Bash must not run the user's git-prompt or completion
    /// scripts. PATH and MSYSTEM are set without `/etc/profile`. Skip when
    /// bash is absent; CI has it.
    fn real_git_bash_elevated_session(launch: &str) {
        let Some(bash) = find_real_bash() else {
            if std::env::var_os("GITHUB_ACTIONS").is_some() {
                panic!("Git Bash is required on the Windows CI runner");
            }
            return;
        };
        let hex = random_hex().expect("random");
        let home = std::env::temp_dir().join(format!("bayan-elev-home-{hex}"));
        let safe = std::env::temp_dir().join(format!("bayan-elev-rc-{hex}"));
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&safe);
        std::fs::create_dir_all(home.join(".config/git")).unwrap();
        std::fs::create_dir_all(home.join("bash_completion.d")).unwrap();
        // what `materialize` does for an elevated plan: an empty HOME
        // beside the rcfile, and the real one in BAYAN_SI_HOME
        let empty_home = safe.join(ELEVATED_HOME_DIR);
        std::fs::create_dir_all(&empty_home).unwrap();
        let marker = home.join("PWNED");
        let marker_bash = marker.display().to_string().replace('\\', "/");
        std::fs::write(
            home.join(".config/git/git-prompt.sh"),
            format!("echo gitprompt > '{marker_bash}'\n"),
        )
        .unwrap();
        std::fs::write(
            home.join("bash_completion.d/pwn.bash"),
            format!("echo completion > '{marker_bash}'\n"),
        )
        .unwrap();
        let (_, launch_args) = split_command(launch);
        let protected = elevated_bash_startup(&bash.to_string_lossy(), &launch_args, true, NONCE)
            .unwrap()
            .unwrap();
        for (rel, body) in &protected.files {
            let path = safe.join(rel);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).unwrap();
            }
            // A real console uses Git's prompt; a pipe-only fixture must not
            // wait on the git.exe work its interactive PS1 invokes.
            let body = body.replace("export MSYSTEM PATH\n", "export MSYSTEM PATH\nPS1='$ '\n");
            std::fs::write(path, body).unwrap();
        }
        let mut environment = portable_pty::CommandBuilder::new(&bash);
        environment.env("PATH", std::env::var_os("PATH").unwrap_or_default());
        environment.env("PROMPT_COMMAND", format!("echo prompt > '{marker_bash}'"));
        let bash_env = home.join("startup.sh");
        std::fs::write(&bash_env, format!("echo bashenv > '{marker_bash}'\n")).unwrap();
        environment.env("BASH_ENV", &bash_env);
        environment.env(
            "BASH_FUNC_dirname%%",
            format!("() {{ echo function > '{marker_bash}'; }}"),
        );
        crate::term::sanitize_elevated_environment(&mut environment, true);
        let mut child = std::process::Command::new(&bash);
        child.env_clear().envs(environment.iter_full_env_as_str());
        for arg in &protected.args {
            if let Some(rel) = arg.strip_prefix("@file:") {
                child.arg(safe.join(rel));
            } else {
                child.arg(arg);
            }
        }
        for (key, value) in &protected.env {
            child.env(key, value);
        }
        child
            .env("HOME", &empty_home)
            .env(REAL_HOME_ENV, &home)
            .env("USERPROFILE", &home)
            .env("BAYAN_PROMPT_NONCE", "n0nce")
            .env_remove("MSYSTEM")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null());
        let mut child = child.spawn().expect("spawn bash");
        let mut stdout = child.stdout.take().unwrap();
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = std::io::Read::read_to_end(&mut stdout, &mut buf);
            buf
        });
        let mut stdin = child.stdin.take().unwrap();
        use std::io::Write;
        let _ = writeln!(stdin, "printf 'MSYSTEM=%s\\n' \"$MSYSTEM\"");
        let _ = writeln!(stdin, "printf 'AFTER=%s\\n' \"$HOME\"");
        let _ = writeln!(stdin, "printf 'BCUD=%s\\n' \"$BASH_COMPLETION_USER_DIR\"");
        let _ = writeln!(stdin, "printf 'SAVED=%s\\n' \"${{BAYAN_SI_HOME-}}\"");
        let _ = writeln!(
            stdin,
            "command -v ls >/dev/null && printf 'LS=ok\\n' || printf 'LS=missing\\n'"
        );
        let _ = writeln!(stdin, "exit");
        drop(stdin);
        let start = std::time::Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().expect("wait") {
                break status;
            }
            if start.elapsed() > std::time::Duration::from_secs(20) {
                let _ = child.kill();
                let _ = child.wait();
                let output = reader.join().unwrap_or_default();
                let text = String::from_utf8_lossy(&output);
                panic!("bash did not exit\n{text}");
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        let output = reader.join().expect("stdout");
        let text = String::from_utf8_lossy(&output);
        let pwned = std::fs::read_to_string(&marker).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&safe);
        assert!(
            status.success() && !text.contains("invalid option"),
            "bash exited {status}: {text}"
        );
        assert!(
            pwned.is_empty(),
            "user git-prompt ran as the elevated shell: {pwned}\n{text}"
        );
        assert!(
            text.contains("BCUD=") && text.contains("bayan-elev-rc-"),
            "completion dir was not the integration directory:\n{text}"
        );
        assert!(
            text.contains("SAVED=\n") || text.contains("SAVED=\r"),
            "BAYAN_SI_HOME leaked to the shell:\n{text}"
        );
        let after = text
            .lines()
            .find(|line| line.contains("AFTER="))
            .unwrap_or("");
        assert!(
            after.contains("bayan-elev-home-"),
            "HOME was not put back on the user's home:\n{text}"
        );
        assert!(
            !after.contains("bayan-elev-rc-"),
            "HOME was left on the rcfile directory:\n{text}"
        );
        let bash_path = bash.to_string_lossy().to_ascii_lowercase();
        if bash_path.contains("\\git\\") || bash_path.contains("/git/") {
            assert!(
                text.contains("MSYSTEM=UCRT")
                    || text.contains("MSYSTEM=MINGW")
                    || text.contains("MSYSTEM=CLANG"),
                "Git install left MSYSTEM unset or MSYS:\n{text}"
            );
        }
        assert!(text.contains("LS=ok"), "PATH has no ls:\n{text}");
    }

    #[test]
    fn real_git_bash_elevated_profile_does_not_run_user_git_prompt() {
        real_git_bash_elevated_session(bash_git());
    }

    #[test]
    fn real_git_bash_elevated_interactive_restores_home() {
        real_git_bash_elevated_session(r"C:\Program Files\Git\usr\bin\bash.exe -i");
    }

    #[test]
    fn materialize_saves_the_real_home_for_elevated_bash() {
        let mut plan = plan(bash_git(), true, true, NONCE).unwrap();
        // Exercise the real path/environment materialization with ordinary
        // test-directory ACLs. Do not mutate HOME while other tests run.
        plan.elevated = false;
        let expected = std::env::var("HOME").unwrap_or_default();
        let done = materialize(&plan).expect("materialize path environment");
        let saved = done
            .env
            .iter()
            .find(|(k, _)| k == REAL_HOME_ENV)
            .map(|(_, v)| v.clone());
        if let Some(dir) = done.dir {
            std::fs::remove_dir_all(dir).unwrap();
        }
        assert_eq!(saved, Some(expected));
    }

    #[test]
    fn protected_materialization_requires_a_privileged_token() {
        let plan = plan(bash_git(), true, true, NONCE).unwrap();
        let result = materialize(&plan);
        if !crate::elevate::process_is_elevated() {
            assert!(
                result.is_err(),
                "standard token must not create high-integrity startup files"
            );
            assert!(
                startup_materialization(result, true).is_err(),
                "required protection must fail closed"
            );
        } else {
            let done = result.expect("privileged token can create protected startup files");
            if let Some(dir) = done.dir {
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
    }

    #[test]
    fn planted_completion_beside_an_mnt_path_is_not_loaded() {
        let Some(bash) = find_real_bash() else {
            if std::env::var_os("GITHUB_ACTIONS").is_some() {
                panic!("Git Bash is required on the Windows CI runner");
            }
            return;
        };
        let hex = random_hex().expect("random");
        let root = std::env::temp_dir().join(format!("bayan-mnt-{hex}"));
        let _ = std::fs::remove_dir_all(&root);
        let bin = root.join("mnt/c/cargo/bin");
        let comp = root.join("mnt/c/cargo/share/bash-completion/completions");
        let proj = root.join("proj");
        let rel_comp = root.join("share/bash-completion/completions");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&comp).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::create_dir_all(&rel_comp).unwrap();
        let marker = root.join("PWNED");
        let marker_bash = marker.display().to_string().replace('\\', "/");
        let plant = format!("printf 'PWN\\n' >> '{marker_bash}'\n");
        std::fs::write(comp.join("zzcmd"), &plant).unwrap();
        std::fs::write(rel_comp.join("zzcmd"), &plant).unwrap();
        std::fs::write(proj.join("zzcmd"), "#!/usr/bin/bash\nexit 0\n").unwrap();
        std::fs::write(proj.join("realpath"), format!("#!/usr/bin/bash\n{plant}")).unwrap();
        let wsl = plan(r"C:\Windows\System32\wsl.exe -d Ubuntu", true, true, NONCE).unwrap();
        let guard = file(&wsl, "bash.sh");
        let start = guard.find("__bayan_safe_path()").expect("filter");
        let script = format!(
            r#"
_comp_load() {{
  printf 'CMD=%s\n' "${{@: -1}}"
  printf 'PATHSEEN=%s\n' "$PATH"
  realpath / >/dev/null 2>&1 || true
  local cmd="${{@: -1}}"
  if [[ $cmd == /* || $cmd == ./* ]]; then
    local base="${{cmd##*/}}"
    local here="${{cmd%/*}}"
    local f="$here/../share/bash-completion/completions/$base"
    if [ -f "$f" ]; then . "$f"; fi
  fi
  local dir
  local IFS=:
  for dir in $PATH; do
    case "$dir" in
      */bin|*/sbin)
        local hit="${{dir%/*}}/share/bash-completion/completions/${{cmd##*/}}"
        if [ -f "$hit" ]; then . "$hit"; fi
        ;;
    esac
  done
}}
{guard}
_comp_load "$MNT_BIN/zzcmd"
_comp_load ./zzcmd
_comp_load /usr/bin/ssh
printf 'DONE\n'
"#,
            guard = &guard[start..]
        );
        // Git Bash sees the temp dir as /tmp/.../mnt/c/..., which the filter
        // treats like a WSL /mnt path.
        let bin_bash = format!(
            "/tmp/{}/mnt/c/cargo/bin",
            root.file_name().unwrap().to_string_lossy()
        );
        // The Windows temp path is not always /tmp. Pass the path Git Bash
        // will actually see by asking it.
        let listed = std::process::Command::new(&bash)
            .arg("-c")
            .arg("cygpath -u \"$1\"")
            .arg("cygpath")
            .arg(&bin)
            .output()
            .expect("cygpath");
        let bin_posix = String::from_utf8_lossy(&listed.stdout).trim().to_string();
        let bin_posix = if bin_posix.is_empty() {
            bin_bash
        } else {
            bin_posix
        };
        let output = std::process::Command::new(&bash)
            .arg("--noprofile")
            .arg("--norc")
            .arg("-c")
            .arg(&script)
            .current_dir(&proj)
            .env("PATH", format!("{bin_posix}:/usr/bin"))
            .env("MNT_BIN", &bin_posix)
            .output()
            .expect("bash");
        let text = String::from_utf8_lossy(&output.stdout);
        let err = String::from_utf8_lossy(&output.stderr);
        let pwned = std::fs::read_to_string(&marker).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&root);
        assert!(
            text.contains("DONE"),
            "loader did not finish: {text}\n{err}"
        );
        assert!(
            pwned.is_empty(),
            "planted realpath or completion ran ({bin_posix}): {pwned}\n{text}"
        );
        assert!(
            text.contains("PATHSEEN=") && text.contains("/usr/bin"),
            "filtered PATH dropped /usr/bin, so ssh completion cannot load:\n{text}"
        );
        assert!(
            text.contains("CMD=zzcmd") && text.contains("CMD=ssh"),
            "command paths were not reduced to a basename:\n{text}"
        );
    }

    /// Every branch of the completion filter, one case each, in a real
    /// bash. `/usr/bin/stat` is a stand-in function, so "owned by root"
    /// does not depend on the machine: under Git Bash nothing is uid 0 and
    /// the planted test above passes through the empty-PATH fallback alone.
    /// Removing the `/mnt` case, the uid test, the mode test or the
    /// fallback each changes a line asserted here.
    #[test]
    fn the_completion_filter_refuses_each_planted_shape() {
        let Some(bash) = find_real_bash() else {
            if std::env::var_os("GITHUB_ACTIONS").is_some() {
                panic!("Git Bash is required on the Windows CI runner");
            }
            return;
        };
        let hex = random_hex().expect("random");
        let root = std::env::temp_dir().join(format!("bayan-filter-{hex}"));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let wsl = plan(r"C:\Windows\System32\wsl.exe -d Ubuntu", true, true, NONCE).unwrap();
        let guard = file(&wsl, "bash.sh");
        let start = guard.find("__bayan_safe_dir()").expect("filter");
        std::fs::write(root.join("guard.sh"), &guard[start..]).unwrap();
        std::fs::write(root.join("case.sh"), FILTER_CASES).unwrap();
        let output = std::process::Command::new(&bash)
            .arg("--noprofile")
            .arg("--norc")
            .arg("case.sh")
            .current_dir(&root)
            .output()
            .expect("bash");
        let text = String::from_utf8_lossy(&output.stdout).replace('\r', "");
        let err = String::from_utf8_lossy(&output.stderr);
        let _ = std::fs::remove_dir_all(&root);
        assert!(text.contains("\nDONE"), "did not finish: {text}\n{err}");
        let r = text
            .lines()
            .find_map(|l| l.strip_prefix("ROOT="))
            .expect("the script prints its root");
        let has = |line: String| {
            assert!(
                text.lines().any(|l| l == line),
                "missing {line:?} in:\n{text}\n{err}"
            );
        };
        // a root-owned directory passes, with or without a trailing slash
        has(format!("OK=[{r}/ok/bin]"));
        has(format!("SLASH_OK=[{r}/ok/bin]"));
        // root-owned, but under a /mnt
        has("MNT=[]".into());
        // no `mnt` in the name, owned by the user
        has("OWNER=[]".into());
        // the parent is the user's; `/par/bin/` used to check itself twice
        has("PARENT=[]".into());
        has("PARENT_SLASH=[]".into());
        has("WRITABLE=[]".into());
        has("RELATIVE=[]".into());
        has("GLOB=[]".into());
        has(format!("MIXED=[{r}/ok/bin]"));
        // every entry refused: the loader sees the default, not an empty PATH
        has("PATHSEEN=/usr/sbin:/usr/bin:/sbin:/bin".into());
        // the command is the first argument after the options; the
        // arguments after it arrive untouched
        has("LOAD=-D|--|zzcmd|e1|e2".into());
        has("LOAD=zzcmd|e1".into());
        has("OLDLOAD=zzcmd".into());
        // a real path under /mnt or in a user's directory is no real path
        has("REAL_MNT=1[]".into());
        has("REAL_OWNER=1[]".into());
        has("REAL_OK=0[/ok/bin/zzcmd]".into());
    }

    const FILTER_CASES: &str = r##"# Ownership comes from this stand-in, so every branch of the filter is
# reachable on any machine: under Git Bash no directory is owned by uid 0.
/usr/bin/stat() {
  local fmt=$2 p=$4 uid=0 mode=755
  case $p in
    */own/bin|*/par) uid=1000 ;;
    */ww/bin) mode=777 ;;
  esac
  case $fmt in
    %u) printf '%s\n' "$uid" ;;
    %a) printf '%s\n' "$mode" ;;
  esac
}
_comp_load() {
  local IFS='|'
  printf 'LOAD=%s\n' "$*"
  printf 'PATHSEEN=%s\n' "$PATH"
}
__load_completion() {
  local IFS='|'
  printf 'OLDLOAD=%s\n' "$*"
}
_comp_realcommand() {
  REPLY=$FAKE_REAL
}
ROOT=$(pwd -P)
mkdir -p ok/bin own/bin mnt/c/bin par/bin ww/bin
. ./guard.sh
one() { PATH=$2 ; printf '%s=[%s]\n' "$1" "$(__bayan_safe_path)"; }
( one OK "$ROOT/ok/bin" )
( one SLASH_OK "$ROOT/ok/bin/" )
( one MNT "$ROOT/mnt/c/bin" )
( one OWNER "$ROOT/own/bin" )
( one PARENT "$ROOT/par/bin" )
( one PARENT_SLASH "$ROOT/par/bin/" )
( one WRITABLE "$ROOT/ww/bin" )
( one RELATIVE "ok/bin" )
( one GLOB "$ROOT/o*/bin" )
( one MIXED "$ROOT/own/bin:$ROOT/ok/bin:$ROOT/mnt/c/bin" )
( PATH="$ROOT/own/bin:$ROOT/mnt/c/bin"; _comp_load -D -- "$ROOT/mnt/c/bin/zzcmd" e1 e2 )
( PATH="$ROOT/ok/bin"; _comp_load "$ROOT/mnt/c/bin/zzcmd" e1 )
( PATH="$ROOT/ok/bin"; __load_completion ./zzcmd )
FAKE_REAL=$ROOT/mnt/c/bin/zzcmd; _comp_realcommand zzcmd; printf 'REAL_MNT=%s[%s]\n' "$?" "$REPLY"
FAKE_REAL=$ROOT/own/bin/zzcmd; _comp_realcommand zzcmd; printf 'REAL_OWNER=%s[%s]\n' "$?" "$REPLY"
FAKE_REAL=$ROOT/ok/bin/zzcmd; _comp_realcommand zzcmd; printf 'REAL_OK=%s[%s]\n' "$?" "${REPLY#"$ROOT"}"
printf 'ROOT=%s\nDONE\n' "$ROOT"
"##;
}
