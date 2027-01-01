//! Optional user config at ~/.bayan/config.json — Bayan runs perfectly
//! without it (Ghostty's philosophy: sane defaults, config for the willing).
//!
//! ```json
//! { "font_family": "JetBrains Mono", "font_size": 17.0 }
//! ```

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct UserConfig {
    /// Interface language: `"en"` for English (left to right); anything
    /// else, or nothing, is Arabic. The settings header switches it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// Restore saved tabs and panes on launch. Default off: start one fresh tab.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore_tabs: Option<bool>,
    /// Named built-in theme, or a mode word: `"system"` follows the Windows
    /// app theme, `"dark"` and `"light"` lock that pair. Absent means
    /// `"system"`. A named scheme is never replaced when Windows changes.
    /// Explicit bg/fg/palette below still override the colours and, like a
    /// named scheme, stop the live follow.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Last `AppsUseLightTheme` sample (`Some(true)` is light). Not saved.
    /// `None` means the value could not be read, which resolves like dark.
    #[serde(skip)]
    pub system_apps_light: Option<bool>,
    /// Keys this version does not know: a newer one's, or the user's notes.
    /// Kept so that saving a setting does not delete them. Not a password:
    /// Bayan writes none to a file, whoever put it there.
    #[serde(flatten, deserialize_with = "unknown_keys")]
    pub other: serde_json::Map<String, serde_json::Value>,
    /// Primary font family; must be installed. Falls back to the built-in
    /// Nerd-Font-first candidate list when absent or not found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_family: Option<String>,
    /// The font Arabic text in the terminal is drawn with (e.g. "Kawkab
    /// Mono", "Cairo"). Absent: the terminal font's own Arabic, with
    /// fallback when it has none. A name that is not installed, or cannot
    /// draw Arabic, counts as absent.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arabic_font: Option<String>,
    /// Base font size in points at 100% text size (default 18). When
    /// `follow_system_text_size` is on, Windows' Accessibility text size
    /// multiplies this value. It is not an absolute pixel size.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font_size: Option<f32>,
    /// Multiply UI chrome and the terminal font by Windows text size
    /// (Accessibility, 100–225%). Default on. An explicit [`Self::font_size`]
    /// is the size at 100% and is still multiplied; set this false to keep
    /// that point size absolute. DPI is a separate multiplier either way:
    /// pixels = points × text scale × dpi.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub follow_system_text_size: Option<bool>,
    /// While High Contrast is on, map the terminal grid's background,
    /// foreground, selection and cursor to the system colors. Default on.
    /// Set false to keep the theme inside the grid. The tab bar, title bar,
    /// palette, cards, scrollbar and focus rings follow High Contrast either
    /// way. The 16 ANSI colors stay on the theme.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_follow_high_contrast: Option<bool>,
    /// Background / foreground as "#rrggbb" (EasyTer's heritage defaults).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bg: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fg: Option<String>,
    /// The 16 ANSI colors as "#rrggbb", normal 0-7 then bright 8-15.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub palette: Option<Vec<String>>,
    /// Exact tab name (or folder/SSH title when unnamed) to #rrggbb.
    /// Only chrome is colored; program text and ANSI colors stay intact.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub session_colors: std::collections::BTreeMap<String, String>,
    /// Programming ligatures (-> => != >= ...). Default on; needs a
    /// ligature-capable font (Cascadia Code, JetBrains Mono, Fira Code).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ligatures: Option<bool>,
    /// Cursor shape: "block" (default), "bar", "underline".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor_style: Option<String>,
    /// Cursor blink (default on). Blinks for 15s after the last keystroke,
    /// then parks solid — so an idle window stops re-rendering (M14).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor_blink: Option<bool>,
    /// The cursor stretches toward a place it jumps to. Off unless enabled;
    /// independent of cursor blink.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor_trail: Option<bool>,
    /// Scrollback lines per pane (default 10000). New tabs only — the
    /// universal terminal convention; live sessions keep their buffer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scrollback: Option<u32>,
    /// Auto-copy a mouse selection to the clipboard on release (default on,
    /// EasyTer's convention). Explicit Ctrl+C copy always works.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_on_select: Option<bool>,
    /// Move the shell prompt cursor with a left click on its own row. Off by
    /// default so ordinary mouse selection is unchanged. Only arrow keys are
    /// sent; clicks elsewhere still select text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub click_to_cursor: Option<bool>,
    /// Scrolled back into a long output, keep its command on the pane's first
    /// row (default on). A click on it goes back to the command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sticky_command: Option<bool>,
    /// Clean copy. Absent means `claude_mode`: strip the TUI margin while
    /// Claude mode is on, and copy the grid bytes otherwise. See [`CopyConfig`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy: Option<CopyConfig>,
    /// What a right-click does at the prompt. Absent: the first one pastes
    /// and a second one opens the menu. `"menu"` always opens the menu,
    /// `"paste"` always pastes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub right_click: Option<String>,
    /// OSC 52 clipboard writes from the child. Off unless this is exactly
    /// `"copy"`. This string never enables a read — `"read"`, `"paste"`,
    /// and `"on"` stay write-off and read-off. Writes also require the
    /// window to be focused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub osc52: Option<String>,
    /// OSC 52 clipboard reads (`OSC 52 ; c ; ?`). Off unless this is exactly
    /// `true`. Then each request needs explicit approval in the focused pane.
    /// No clipboard contents are read before approval. A missing key and
    /// `false` stay off; a background pane cannot request the read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub osc52_read: Option<bool>,
    /// BEL behavior: "attention" (amber tab dot, default), "sound"
    /// (dot + system beep), "silent" (nothing).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bell: Option<String>,
    /// Window opacity 0.5–1.0 (Windows layered-window alpha: the whole
    /// window, text included). Default 1.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f32>,
    /// What draws the window: "auto" (default) starts on the processor and
    /// opens the GPU when frames get expensive, "gpu" opens it at once, and
    /// "fast" shows a key sooner, at the cost of memory
    /// (`screen::Route::Copy`).
    /// Read when Bayan starts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub renderer: Option<String>,
    /// Default shell program for NEW tabs: "powershell.exe" (default),
    /// "pwsh.exe", "cmd.exe". Live sessions keep their shell.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell: Option<String>,
    /// Always relaunch through UAC with this detected profile name when a
    /// plain launch names no profile, folder, command, or window mode. Custom
    /// profile commands are deliberately not elevated by this setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elevated_profile: Option<String>,
    /// When set, startup registers (`true`) or removes (`false`) the
    /// per-user Explorer «افتح بيان هنا» entries, and skips the write when
    /// they already match. Absent: leave the menu as it is. The same work as
    /// `bayan --register-context-menu`. HKCU only; there is no settings-panel
    /// row, the same way `osc52` is config-only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explorer_context_menu: Option<bool>,
    /// When set, startup registers (`true`) or removes (`false`) the
    /// per-user `ITerminalHandoff` COM class. Absent: leave it alone.
    /// Default off. This does not select Bayan as the Windows default
    /// terminal; see `handoff`. HKCU only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_handoff: Option<bool>,
    /// OSC 133 shell integration for new panes. Absent or true injects
    /// prompt marks into PowerShell, Git Bash, WSL bash/zsh, and cmd.
    /// `false` launches every shell without them. An unknown program never
    /// gets the injection, even when this is on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shell_integration: Option<bool>,
    /// Hide the tab bar while only one tab is open (default off).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_single_tab: Option<bool>,
    /// Ask before closing a pane/window whose command is still running
    /// (default on).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirm_close: Option<bool>,
    /// Seconds after which a running command's tab shows `timeout` instead of
    /// the remaining countdown. Absent or 0 disables the indicator. This is a
    /// visual deadline only: Bayan never kills the command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_timeout: Option<u64>,
    /// Padding in px between the window edges and the terminal content.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub padding: Option<u32>,
    /// Plugin file-stems to skip loading. This is the declarative JSON
    /// host. Executable Lua plugins are not controlled by this list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disabled_plugins: Option<Vec<String>>,
    /// SHA-256 (hex, lowercase) of Lua files the confirm card has approved.
    /// `config.lua` and an executable plugin run only when the hash of their
    /// current bytes is here. A changed file is a different hash.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lua_approvals: Vec<String>,
    /// Executable Lua plugins that may run, by file stem. Empty means none
    /// run, even if `lua_plugins_dir` contains scripts. `spawn` is a separate
    /// opt-in and defaults off. `config.lua` cannot grant these: the loader
    /// keeps the values from config.json.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lua_plugins: Vec<LuaPluginAllow>,
    /// Directory executable Lua plugins are read from. Absolute, or relative
    /// to the directory that holds config.json. Absent means no executable
    /// plugin is loaded — there is no default directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lua_plugins_dir: Option<String>,
    /// Native toast when a long command finishes while Bayan is unfocused
    /// (default on). Windows quiet hours are respected regardless.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notifications: Option<bool>,
    /// Mark misspelled English in the line being typed (default on).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spell_check: Option<bool>,
    /// Suggest the rest of a command from earlier ones, in faded letters, and
    /// remember commands in `history.txt` (default on). `suggest.rs`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_suggestions: Option<bool>,
    /// Tab completes the words of git, npm, docker and others in cmd
    /// (default on). `complete.rs`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab_completion: Option<bool>,
    /// The Git branch beside cmd's prompt (default on). `git_refs.rs`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_branch: Option<bool>,
    /// Command aliases for cmd, bash, zsh and PowerShell: `aliases.rs`. With
    /// `shell_integration` off only PowerShell has them.
    /// Example: `{ "gs": "git status", "gc": "git commit -m \"$1\"" }`.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub aliases: crate::aliases::Aliases,
    /// Toasts that a PROGRAM asks for through OSC 9 / 777 / 99 (default
    /// OFF). Any output can carry these — a remote host over ssh, a `cat`'d
    /// file, an install script — so they are opt-in. When on, the toast
    /// title is always "بيان · <tab>" and the program text is sanitized.
    /// Bayan's own toasts (a long command finished, the bell) follow
    /// `notifications` and do not need this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub osc_notify: Option<bool>,
    /// Editor for Ctrl+click on `path:line`. `{file}` `{line}` `{col}` are
    /// replaced after the template is split into arguments — never a shell
    /// command. Example: `code -g {file}:{line}:{col}`. Absent: `code -g`
    /// when `code.exe` is on PATH (or the `Code.exe` next to `code.cmd`),
    /// otherwise the file opens by shell association.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub editor: Option<String>,
    /// Shortcut overrides: action id -> chord ("new-tab": "ctrl+shift+n").
    /// Only NON-default bindings live here (the editor prunes defaults).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keybinds: Option<std::collections::HashMap<String, String>>,
    /// What Ctrl+Tab does: "recent" (default) jumps to the previously used
    /// tab and walks further down the history while Ctrl stays held, like a
    /// browser or IDE; "order" cycles left to right the classic way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab_switch: Option<String>,
    /// BiDi escape-sequence policy. Absent means [`BidiConfig`]'s defaults.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bidi: Option<BidiConfig>,
    /// Kitty keyboard protocol. Off unless the user opts in — see
    /// [`KeyboardConfig`].
    #[serde(default, skip_serializing_if = "KeyboardConfig::is_default")]
    pub keyboard: KeyboardConfig,
    /// Pixel-smooth scrollback. `{"scroll":{"smooth":false}}` is the old
    /// whole-line wheel. Default on, and omitted until someone sets it.
    #[serde(default, skip_serializing_if = "ScrollConfig::is_default")]
    pub scroll: ScrollConfig,
    /// Scrollbar on each pane. Absent means the right edge, a thin width,
    /// and hiding after the pointer has been idle.
    #[serde(
        default,
        skip_serializing_if = "crate::scrollbar::ScrollbarConfig::is_default"
    )]
    pub scrollbar: crate::scrollbar::ScrollbarConfig,
    /// The side panel: shown or not, which list, how wide. See `side.rs`.
    #[serde(default, skip_serializing_if = "crate::side::SideConfig::is_default")]
    pub side_panel: crate::side::SideConfig,
    /// Inline images. Absent means on, with the caps in [`ImageConfig`].
    #[serde(default, skip_serializing_if = "ImageConfig::is_default")]
    pub images: ImageConfig,
    /// Host aliases listed in the SSH palette, in addition to `~/.ssh/config`.
    /// There is no password field: the ssh client uses the agent and keys.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh_hosts: Vec<String>,
    /// Local session multiplexer. Off unless explicitly enabled, so a
    /// normal launch never starts `bayan --mux-server`.
    #[serde(default, skip_serializing_if = "MuxConfig::is_default")]
    pub mux: MuxConfig,
    /// Output triggers: patterns matched against new pane output that fire a
    /// notify-only action (toast or bell). Empty means the feature is off.
    /// Untrusted output may only raise a notification — never run anything.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub triggers: Vec<TriggerConfig>,
    /// Saved snippets: named text the palette inserts into the focused pane
    /// (through the paste guard). Empty means none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub snippets: Vec<SnippetConfig>,
    /// Keep paste history across restarts (`~/.bayan/paste_history.json`).
    /// Off unless explicitly `true`: history is memory-only by default, and
    /// an elevated window never loads or saves it either way.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paste_history_persist: Option<bool>,
    /// The runtime control API: a per-user named pipe carrying JSON
    /// requests (`bayan --ctl`). Off unless explicitly `true`; an elevated
    /// window never serves it. `send` still goes through the paste guard.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub control_api: Option<bool>,
    /// Agents such as Claude Code may open tabs of their own in this window
    /// and work in them (`bayan --mcp`). Off unless explicitly `true`, and
    /// never in an elevated window. Each agent still asks by a card.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent_tabs: Option<bool>,
    /// Reconnect a dropped SSH session automatically (up to three tries,
    /// reset after a minute of stability). Off unless explicitly `true`;
    /// a clean logout always closes. Without it, a drop raises a card:
    /// Enter reconnects, Esc closes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ssh_auto_reconnect: Option<bool>,
    /// Persistent SSH port forwards, managed from the SSH palette. Each
    /// runs as a contained `ssh -N` child that dies with the window;
    /// `auto_start` starts it at launch (never elevated). Empty means none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ssh_forwards: Vec<crate::forwards::Spec>,
    /// Pinned commands listed first in the command palette. Selecting one
    /// inserts it at the focused prompt through the paste guard, so a
    /// frequently used build, test, or deploy line is one click away.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub favorite_commands: Vec<String>,
    /// User-defined launch profiles, merged after the detected shells. Each
    /// may pin a command, arguments, a starting folder, environment variables,
    /// and a colour/badge/icon for the picker and tab bar.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub profiles: Vec<ProfileConfig>,
    /// How the first window opens: "normal" (default), "maximized", or
    /// "fullscreen". The CLI `--maximized` flag wins over this; F11 still
    /// toggles fullscreen live. Read once, when the window is created.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_mode: Option<String>,
    /// Closing the window while programs run: "ask" (default), "keep" (hide
    /// the window, they go on), or "stop" (end them). See `keep.rs`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub on_close: Option<String>,
    /// Trim trailing spaces from every line of copied text, independent of
    /// `copy.clean`. Off by default: an ordinary copy keeps the grid bytes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_trim_trailing: Option<bool>,
    /// Character count above which a paste raises the confirm card
    /// (`PasteRisk::TooLong`). Absent keeps the historical 2000.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paste_warn_chars: Option<u32>,
    /// Overlay alpha dimming an inactive split pane, 0..=120. Absent keeps
    /// the historical 34 (High Contrast scales it to its own 72).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inactive_dim: Option<u32>,
    /// Where a new tab lands: "end" (default, append) or "after_current"
    /// (right after the tab on screen). Anything else keeps "end".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_tab_position: Option<String>,
    /// Keep the window above ordinary windows (HWND_TOPMOST). Off by
    /// default. Applied live; never touches opacity or the layered window.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub always_on_top: Option<bool>,
    /// Bar/underline cursor thickness as a percent of the historical width
    /// (bar 0.15·cell_w, underline 0.1·cell_h). Absent keeps 100.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor_thickness: Option<u32>,
    /// Cursor colour override, "#RRGGBB". Absent (or an invalid hex) keeps
    /// the theme-derived colour. Read when the renderer is built.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor_color: Option<String>,
    /// The cursor an unfocused pane shows: "none" (default, nothing) or
    /// "hollow" (an outline block). Anything else keeps "none".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unfocused_cursor: Option<String>,
    /// Split-pane border thickness in pixels, 1..=8. Absent keeps 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pane_border: Option<u32>,
    /// Global startup directory for the first tab of a fresh launch. Absent
    /// (or a path that is not an existing folder) keeps today's default. The
    /// CLI `--cwd` and a profile's own cwd still win; restored sessions are
    /// untouched. Read once, when the first tab spawns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_dir: Option<String>,
    /// Middle-click pastes the clipboard (WezTerm/Alacritty convention). Off
    /// by default keeps the browser-style middle-click-closes-tab / report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub middle_click_paste: Option<bool>,
    /// Hide the mouse pointer while typing; any pointer move brings it back.
    /// Off by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hide_mouse_on_typing: Option<bool>,
    /// Render bold text in the bright palette colours (bold-as-bright). Off
    /// by default keeps bold as weight only. Read when the renderer is built.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold_as_bright: Option<bool>,
    /// Minimum contrast ratio for High Contrast cell text, 1.0..=7.0. Absent
    /// keeps the WCAG AA floor of 4.5. Read when the renderer is built.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_contrast: Option<f32>,
    /// Wheel on the alt screen scrolls the buffer instead of sending arrow
    /// keys. Off by default keeps the arrow-key behavior (less, man, …).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alt_screen_scroll: Option<bool>,
    /// Hovering a pane focuses it without a click (focus follows mouse). Off
    /// by default keeps click-to-focus.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus_follows_mouse: Option<bool>,
    /// Initial window grid for a fresh launch (no saved geometry): columns.
    /// Absent keeps the default 110×32. Both cols and rows must be set.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_cols: Option<u16>,
    /// Initial window grid for a fresh launch: rows. See `startup_cols`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_rows: Option<u16>,
    /// What a tab is named after: "dir" (default, the focused pane's folder),
    /// "command" (its command line) or "shell" (the shell program name).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab_title_mode: Option<String>,
    /// Terminal line-height multiplier (1.0 = the historical 1.4×font cell).
    /// Absent keeps 1.0; clamps to 0.5..=3.0. Read when the renderer is built.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line_height: Option<f32>,
    /// CSS-style weight used for bold terminal text (100..=900). Absent keeps
    /// 700 (bold). The nearest installed face is selected; the bundled Arabic
    /// face ships regular + bold only. Read when the renderer is built.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bold_weight: Option<u16>,
    /// Display shaping of ASCII digits: "none" (default, as-is), "arabic"
    /// (always render 0-9 as Arabic-Indic ٠-٩) or "context" (only on lines
    /// that contain Arabic letters). Display-only: the grid, selection, copy
    /// and search keep the logical ASCII digits. Read when the renderer is built.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub digit_shaping: Option<String>,
}

/// One output trigger. `pattern` is a regex; `action` is `"toast"` (default)
/// or `"bell"`; `cooldown_ms` rate-limits repeats (default 5000).
///
/// ```json
/// { "triggers": [ { "pattern": "ERROR|FAIL", "action": "toast", "cooldown_ms": 5000 } ] }
/// ```
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct TriggerConfig {
    pub pattern: String,
    pub action: String,
    #[serde(default = "default_trigger_cooldown")]
    pub cooldown_ms: u64,
}

fn default_trigger_cooldown() -> u64 {
    5000
}

/// One saved snippet: a name and the text it inserts. Snippets are
/// user-authored (trusted) text, inserted through the paste guard like a
/// palette command.
///
/// ```json
/// { "snippets": [ { "name": "grep errors", "text": "grep -i error log.txt" } ] }
/// ```
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct SnippetConfig {
    pub name: String,
    pub text: String,
}

/// One user-defined launch profile. `command` (or its alias `shell`) is the
/// program and any arguments it already carries; `args` is appended. When
/// `command` is absent, the first `args` entry is the program. `cwd` is the
/// tab's starting folder, `env` is added to the child environment, and
/// `color`/`badge`/`icon` dress the picker row and tab.
///
/// ```json
/// {
///   "profiles": [
///     { "name": "Dev", "command": "pwsh.exe", "cwd": "C:\\src",
///       "env": { "RUST_LOG": "debug" }, "color": "#2e7d32", "badge": "DEV" }
///   ]
/// }
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ProfileConfig {
    pub name: String,
    /// Program (and any inline arguments). `shell` is accepted as an alias so
    /// a profile reads naturally next to `config.shell`.
    #[serde(alias = "shell", skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub env: std::collections::BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<String>,
    /// A pinned profile is also offered as a one-click tab in the command
    /// palette, retaining this profile's name, folder, colour, and command.
    #[serde(default, skip_serializing_if = "is_false")]
    pub pinned: bool,
    /// Automatic selection rules. A profile with any rule is considered when
    /// a new tab is opened: a matching folder, SSH host, or user selects it
    /// without a picker. Absent or an empty rule never switches.
    #[serde(default, rename = "match", skip_serializing_if = "Option::is_none")]
    pub auto: Option<ProfileMatch>,
}

/// Which folder/host/user a profile applies to automatically. Every list
/// that is present must match, so `cwd` plus `host` is an AND. Folder entries
/// are path prefixes on component boundaries; host and user are
/// case-insensitive exact strings.
///
/// ```json
/// { "name": "Repo", "command": "pwsh.exe",
///   "match": { "cwd": ["C:\\src\\bayan"] } }
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ProfileMatch {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cwd: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub host: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user: Vec<String>,
}

impl ProfileMatch {
    pub fn is_empty(&self) -> bool {
        self.cwd.is_empty() && self.host.is_empty() && self.user.is_empty()
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Selection copy. `clean` is `"off"`, `"on"`, or `"claude_mode"`.
///
/// ```json
/// { "copy": { "clean": "claude_mode" } }
/// ```
///
/// Absent, or `"copy": {}`, is `claude_mode`. A typo is too: it must not
/// start cleaning every shell copy. The copy-clean shortcut ignores this
/// and always cleans. Copy-mode `y` follows it.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct CopyConfig {
    /// `"off"` copies the grid bytes. `"on"` always cleans. `"claude_mode"`
    /// cleans only while Claude mode is active.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clean: Option<String>,
}

/// How Bayan treats BDSM from the application, and how far it reorders.
///
/// `honor_bdsm` defaults to true: an explicit BDSM (`CSI 8 l`) disables
/// reordering for that pane, including Claude-mode auto-detection. Set it
/// false to keep Bayan's own detection when an application selects
/// explicit mode. `mode` is mintty's `Bidi=2/1/0`: `full` (default),
/// `alt_off` (no reordering on the alternate screen), `off` (no reordering
/// anywhere). BDSM still applies on top of a mode that would otherwise
/// reorder, when `honor_bdsm` is set.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct BidiConfig {
    /// The container `#[serde(default)]` fills a missing field from
    /// [`Default`], so an empty `{"bidi":{}}` keeps this true.
    pub honor_bdsm: bool,
    /// `"off"` | `"alt_off"` | `"full"`. A missing field, or a value that
    /// is not one of those (or the digits 0, 1, 2), stays `full`.
    #[serde(
        default,
        deserialize_with = "de_bidi_mode",
        skip_serializing_if = "bidi_mode_is_full"
    )]
    pub mode: crate::bidi_ctl::BidiReorder,
}

fn bidi_mode_is_full(mode: &crate::bidi_ctl::BidiReorder) -> bool {
    mode.is_full()
}

fn de_bidi_mode<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<crate::bidi_ctl::BidiReorder, D::Error> {
    struct Mode;
    impl<'de> serde::de::Visitor<'de> for Mode {
        type Value = crate::bidi_ctl::BidiReorder;

        fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
            formatter.write_str("bidi mode off, alt_off, or full")
        }

        fn visit_str<E: serde::de::Error>(
            self,
            value: &str,
        ) -> Result<crate::bidi_ctl::BidiReorder, E> {
            // A typo must not reject the rest of the file. Full is the
            // historical behavior, so an unknown word keeps it.
            Ok(crate::bidi_ctl::BidiReorder::parse(value)
                .unwrap_or(crate::bidi_ctl::BidiReorder::Full))
        }

        fn visit_u64<E: serde::de::Error>(
            self,
            value: u64,
        ) -> Result<crate::bidi_ctl::BidiReorder, E> {
            Ok(match value {
                0 => crate::bidi_ctl::BidiReorder::Off,
                1 => crate::bidi_ctl::BidiReorder::AltOff,
                _ => crate::bidi_ctl::BidiReorder::Full,
            })
        }

        fn visit_i64<E: serde::de::Error>(
            self,
            value: i64,
        ) -> Result<crate::bidi_ctl::BidiReorder, E> {
            self.visit_u64(value.max(0) as u64)
        }
    }
    deserializer.deserialize_any(Mode)
}

impl Default for BidiConfig {
    fn default() -> Self {
        Self {
            honor_bdsm: true,
            mode: crate::bidi_ctl::BidiReorder::Full,
        }
    }
}

/// Kitty keyboard protocol switches. Both live under `"keyboard"` in
/// config.json so the opt-in is obvious next to the fallback that keeps
/// Ctrl+C working on an Arabic layout.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct KeyboardConfig {
    /// Answer `CSI ? u` with `CSI ?0u` and ignore push/set until this is
    /// true. ConPTY (the system conhost portable-pty uses) has been reported
    /// to swallow the ESC of `CSI u`, which would deliver `[99;5u` as text
    /// and break Ctrl+C. Default off until that is verified on real Windows.
    pub kitty_protocol: bool,
    /// When disambiguate is on but "report alternates" is not, a non-ASCII
    /// chord is reported as its PC-101 base key (`ؤ` on the C key →
    /// `CSI 99;5u` instead of `CSI 1572;5u`). Deliberate departure from the
    /// kitty spec so Claude Code can still be interrupted. Default on.
    pub kitty_base_layout_fallback: bool,
}

impl KeyboardConfig {
    /// Untouched keyboard settings are not written back: saving a config
    /// the user never opened must not mint `"keyboard"` out of nothing.
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// One executable Lua plugin named in `lua_plugins`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LuaPluginAllow {
    /// File stem of `<name>.lua` inside [`UserConfig::lua_plugins_dir`].
    pub name: String,
    /// When true, that plugin's Lua state is given `bayan.spawn`. Off unless
    /// the key is exactly `true`. `config.lua` never receives `spawn`.
    #[serde(default)]
    pub spawn: bool,
}

impl Default for KeyboardConfig {
    fn default() -> Self {
        Self {
            kitty_protocol: false,
            kitty_base_layout_fallback: true,
        }
    }
}

/// Scrollback wheel. `smooth` draws a sub-line pixel offset instead of
/// waiting for a whole line. The default is on; false is the previous
/// whole-line wheel, byte for byte.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ScrollConfig {
    pub smooth: bool,
    /// Wheel speed multiplier: lines per notch scale by this. Absent keeps
    /// 1.0 (the historical three lines per notch). Clamped to 0.25..=4.0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wheel_multiplier: Option<f32>,
}

impl ScrollConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for ScrollConfig {
    fn default() -> Self {
        Self {
            smooth: true,
            wheel_multiplier: None,
        }
    }
}

/// Inline-image switch and caps. Missing keys use these defaults; values
/// above the hard ceilings in `images.rs` are clamped when a pane is spawned.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ImageConfig {
    /// `false` drops every image sequence without drawing it. The bytes are
    /// still consumed, so a sixel dump does not spill onto the grid.
    pub enabled: bool,
    /// Decoded bytes of one image. Default 20 MiB.
    pub max_bytes: u64,
    /// Maximum width in pixels.
    pub max_width: u32,
    /// Maximum height in pixels.
    pub max_height: u32,
    /// Decoded bytes one pane may hold.
    pub max_pane_bytes: u64,
    /// Decoded bytes every pane of this process may hold together.
    pub max_session_bytes: u64,
}

impl ImageConfig {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    pub fn limits(&self) -> crate::images::ImageLimits {
        crate::images::ImageLimits::from_user(self)
    }
}

impl Default for ImageConfig {
    fn default() -> Self {
        let limits = crate::images::ImageLimits::default();
        Self {
            enabled: limits.enabled,
            max_bytes: limits.max_bytes as u64,
            max_width: limits.max_width,
            max_height: limits.max_height,
            max_pane_bytes: limits.max_pane_bytes as u64,
            max_session_bytes: limits.max_session_bytes as u64,
        }
    }
}

/// Opt-in multiplexer. `enabled` defaults to false: detach, reattach and
/// the per-user pipe server stay off until config.json says otherwise.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct MuxConfig {
    pub enabled: bool,
}

impl MuxConfig {
    /// An untouched mux block is not written back. Saving a config the
    /// user never pointed at the multiplexer must not mint `"mux"`.
    pub fn is_default(&self) -> bool {
        !self.enabled
    }
}

/// Cursor shape (the trio every terminal offers: block / bar / underline).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CursorStyle {
    Block,
    Bar,
    Underline,
}

impl CursorStyle {
    pub const ALL: [CursorStyle; 3] =
        [CursorStyle::Block, CursorStyle::Bar, CursorStyle::Underline];

    pub fn parse(s: &str) -> Self {
        match s {
            "bar" => CursorStyle::Bar,
            "underline" => CursorStyle::Underline,
            _ => CursorStyle::Block,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            CursorStyle::Block => "block",
            CursorStyle::Bar => "bar",
            CursorStyle::Underline => "underline",
        }
    }
}

/// What a BEL does (beyond a TUI's own visuals).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BellMode {
    /// amber attention dot on the tab (the cockpit signal) — default
    Attention,
    /// the dot plus a system beep
    Sound,
    /// nothing at all
    Silent,
}

impl BellMode {
    pub fn parse(s: &str) -> Self {
        match s {
            "sound" => BellMode::Sound,
            "silent" => BellMode::Silent,
            _ => BellMode::Attention,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            BellMode::Attention => "attention",
            BellMode::Sound => "sound",
            BellMode::Silent => "silent",
        }
    }
}

/// How the first window opens. The CLI `--maximized` flag overrides it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StartupMode {
    /// Yesterday's rectangle, or the default size. The historical behavior.
    Normal,
    Maximized,
    Fullscreen,
}

impl StartupMode {
    pub const ALL: [StartupMode; 3] = [
        StartupMode::Normal,
        StartupMode::Maximized,
        StartupMode::Fullscreen,
    ];

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "maximized" => StartupMode::Maximized,
            "fullscreen" => StartupMode::Fullscreen,
            _ => StartupMode::Normal,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            StartupMode::Normal => "normal",
            StartupMode::Maximized => "maximized",
            StartupMode::Fullscreen => "fullscreen",
        }
    }
}

pub const DEFAULT_SCROLLBACK: usize = 10_000;
/// The −/+ steppers in the settings panel walk these.
pub const SCROLLBACK_STEPS: [usize; 6] = [1_000, 5_000, 10_000, 20_000, 50_000, 100_000];
pub const OPACITY_STEPS: [u32; 6] = [50, 60, 70, 80, 90, 100]; // percent
pub const PADDING_STEPS: [u32; 6] = [0, 4, 8, 12, 16, 24]; // px
/// Wheel speed presets, percent (100 = the historical three lines a notch).
pub const WHEEL_SPEED_STEPS: [u32; 6] = [50, 100, 150, 200, 300, 400];
/// Paste confirm-card character-limit presets.
pub const PASTE_WARN_STEPS: [u32; 6] = [500, 1_000, 2_000, 5_000, 10_000, 20_000];
/// Inactive-pane dim presets (overlay alpha, 0..=120).
pub const INACTIVE_DIM_STEPS: [u32; 6] = [0, 20, 40, 64, 90, 120];
/// Cursor thickness presets, percent (100 = the historical width).
pub const CURSOR_THICK_STEPS: [u32; 6] = [50, 75, 100, 150, 200, 300];
/// Split-pane border thickness presets, pixels (1 = the historical hairline).
pub const PANE_BORDER_STEPS: [u32; 6] = [1, 2, 3, 4, 6, 8];
/// Minimum-contrast presets as ratio × 100 (450 = the WCAG AA 4.5 default).
pub const MIN_CONTRAST_STEPS: [u32; 6] = [100, 200, 300, 450, 600, 700];
/// Startup-grid column presets (110 = the historical default).
pub const STARTUP_COLS_STEPS: [u32; 7] = [80, 100, 110, 120, 140, 160, 200];
/// Startup-grid row presets (32 = the historical default).
pub const STARTUP_ROWS_STEPS: [u32; 6] = [24, 30, 32, 40, 50, 60];
/// Line-height presets as percent (100 = the historical 1.4×font cell).
pub const LINE_HEIGHT_STEPS: [u32; 7] = [80, 90, 100, 110, 120, 130, 150];
/// Bold-weight presets, CSS-style (700 = the historical bold).
pub const BOLD_WEIGHT_STEPS: [u32; 5] = [500, 600, 700, 800, 900];
/// Cursor colour presets for the panel dropdown: (English, Arabic, hex).
/// The first is the theme default — no override. The hexes are the same
/// accents the chrome already uses, so they read well on either theme.
pub const CURSOR_COLOR_PRESETS: [(&str, &str, Option<&str>); 8] = [
    ("Default", "افتراضي", None),
    ("Green", "أخضر", Some("#2ea043")),
    ("Cyan", "سماوي", Some("#22d3ee")),
    ("Red", "أحمر", Some("#cf222e")),
    ("Yellow", "أصفر", Some("#d29922")),
    ("Magenta", "أرجواني", Some("#bc8cff")),
    ("Orange", "برتقالي", Some("#fb8500")),
    ("White", "أبيض", Some("#ffffff")),
];

impl UserConfig {
    pub fn session_color(&self, title: &str) -> Option<(u8, u8, u8)> {
        self.session_colors.get(title).and_then(|s| parse_hex(s))
    }
    pub fn cursor(&self) -> CursorStyle {
        self.cursor_style
            .as_deref()
            .map(CursorStyle::parse)
            .unwrap_or(CursorStyle::Block)
    }

    pub fn bell_mode(&self) -> BellMode {
        self.bell
            .as_deref()
            .map(BellMode::parse)
            .unwrap_or(BellMode::Attention)
    }

    pub fn scrollback_lines(&self) -> usize {
        (self
            .scrollback
            .map(|n| n as usize)
            .unwrap_or(DEFAULT_SCROLLBACK))
        .clamp(100, 100_000)
    }

    pub fn copy_on_select_on(&self) -> bool {
        self.copy_on_select.unwrap_or(true)
    }

    pub fn click_to_cursor_on(&self) -> bool {
        self.click_to_cursor.unwrap_or(false)
    }

    pub fn sticky_command_on(&self) -> bool {
        self.sticky_command.unwrap_or(true)
    }

    /// `copy.clean`. Missing, or anything other than `off` / `on`, is
    /// `claude_mode`.
    pub fn clean_copy(&self) -> crate::copyclean::CleanCopy {
        self.copy
            .as_ref()
            .and_then(|c| c.clean.as_deref())
            .map(crate::copyclean::CleanCopy::parse)
            .unwrap_or_default()
    }

    pub fn lang(&self) -> crate::lang::Lang {
        crate::lang::Lang::from_config(self.language.as_deref())
    }

    /// What a right-click outside a mouse-tracking program does.
    pub fn right_click_mode(&self) -> crate::mouse::RightMode {
        use crate::mouse::RightMode;
        match self.right_click.as_deref() {
            Some("menu") => RightMode::Menu,
            Some("paste") => RightMode::Paste,
            _ => RightMode::PasteThenMenu,
        }
    }

    /// True only for an explicit `"copy"`. `"paste"`, `"read"`, `"on"`, and
    /// a missing key all stay off — a typo must not open the clipboard.
    /// The read flag is separate and defaults off.
    pub fn osc52_copy_enabled(&self) -> bool {
        matches!(self.osc52.as_deref(), Some("copy"))
    }

    /// OSC 52 read. Exactly `true` in config; anything else, including a
    /// missing key, is off. Turning it on does not by itself write a reply.
    pub fn osc52_read_enabled(&self) -> bool {
        self.osc52_read.unwrap_or(false)
    }

    /// Paste history survives restarts only for an explicit `true`; a
    /// missing key or `false` keeps it memory-only.
    pub fn paste_history_persistent(&self) -> bool {
        self.paste_history_persist == Some(true)
    }

    /// The control API serves only for an explicit `true`.
    pub fn control_api_on(&self) -> bool {
        self.control_api == Some(true)
    }

    /// Agents are let in only for an explicit `true`.
    pub fn agent_tabs_on(&self) -> bool {
        self.agent_tabs == Some(true)
    }

    /// Automatic SSH reconnect only for an explicit `true`.
    pub fn ssh_auto_reconnect_on(&self) -> bool {
        self.ssh_auto_reconnect == Some(true)
    }

    pub fn cursor_blink_on(&self) -> bool {
        self.cursor_blink.unwrap_or(true)
    }

    pub fn cursor_trail_on(&self) -> bool {
        self.cursor_trail.unwrap_or(false)
    }

    /// Default on. See the `follow_system_text_size` field.
    pub fn follow_system_text_size(&self) -> bool {
        self.follow_system_text_size.unwrap_or(true)
    }

    /// Default on. See the `terminal_follow_high_contrast` field.
    pub fn terminal_follows_high_contrast(&self) -> bool {
        self.terminal_follow_high_contrast.unwrap_or(true)
    }

    /// 0.5..=1.0 — anything outside is a typo, not a wish for invisibility.
    pub fn opacity_level(&self) -> f32 {
        self.opacity.unwrap_or(1.0).clamp(0.5, 1.0)
    }

    pub fn shell_program(&self) -> String {
        self.shell
            .clone()
            .unwrap_or_else(|| crate::term::DEFAULT_SHELL.to_string())
    }

    /// Prompt marks (OSC 133) for shells Bayan knows. Default on. An
    /// explicit `false` is the opt-out; anything absent stays on.
    pub fn shell_integration_on(&self) -> bool {
        self.shell_integration.unwrap_or(true)
    }

    pub fn hide_single_tab_on(&self) -> bool {
        self.hide_single_tab.unwrap_or(false)
    }

    pub fn confirm_close_on(&self) -> bool {
        self.confirm_close.unwrap_or(true)
    }

    pub fn disabled_plugins(&self) -> Vec<String> {
        self.disabled_plugins.clone().unwrap_or_default()
    }

    /// Content inset in logical pixels. Default 10. The settings stepper
    /// shows this, not the DPI-scaled size.
    pub fn padding_px(&self) -> i32 {
        // UI/UX 5d: the prompt never touches the window edge; 14 logical px
        // sits in the 12-16 band, still adjustable up to 32.
        self.padding.unwrap_or(14).min(32) as i32
    }

    /// [`padding_px`] in physical pixels, so a 150% display does not clip
    /// the scrollbar down to an unscaled gutter.
    pub fn padding_px_at(&self, scale: f32) -> i32 {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        ((self.padding_px() as f32) * scale).round().max(0.0) as i32
    }

    pub fn spell_check_on(&self) -> bool {
        self.spell_check.unwrap_or(true)
    }

    pub fn command_suggestions_on(&self) -> bool {
        self.command_suggestions.unwrap_or(true)
    }

    pub fn tab_completion_on(&self) -> bool {
        self.tab_completion.unwrap_or(true)
    }

    pub fn git_branch_on(&self) -> bool {
        self.git_branch.unwrap_or(true)
    }

    pub fn notifications_on(&self) -> bool {
        self.notifications.unwrap_or(true)
    }

    /// Program-requested (OSC 9 / 777 / 99) toasts: opt-in, and only ever
    /// while notifications as a whole are on.
    pub fn osc_notify_on(&self) -> bool {
        self.osc_notify.unwrap_or(false) && self.notifications_on()
    }

    /// Ctrl+Tab walks the most-recently-used history unless the config says
    /// "order" (anything else, including a typo, keeps the default).
    pub fn tab_switch_recent(&self) -> bool {
        !self
            .tab_switch
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("order"))
    }

    /// Explicit BDSM overrides Claude-mode auto-detection. Default true.
    pub fn honor_bdsm(&self) -> bool {
        self.bidi.as_ref().map(|b| b.honor_bdsm).unwrap_or(true)
    }

    /// Mintty-style reorder mode. Absent config is `full`, the behavior
    /// from before the setting existed. A pane may still override it.
    pub fn bidi_mode(&self) -> crate::bidi_ctl::BidiReorder {
        self.bidi
            .as_ref()
            .map(|b| b.mode)
            .unwrap_or(crate::bidi_ctl::BidiReorder::Full)
    }

    pub fn kitty_protocol_on(&self) -> bool {
        self.keyboard.kitty_protocol
    }

    pub fn kitty_base_layout_fallback_on(&self) -> bool {
        self.keyboard.kitty_base_layout_fallback
    }

    /// Sub-line scrollback. Absent, or `"scroll": {}`, stays on.
    pub fn smooth_scroll_on(&self) -> bool {
        self.scroll.smooth
    }

    /// Wheel speed multiplier. Absent keeps 1.0; out-of-range values clamp
    /// to 0.25..=4.0 rather than freezing or racing the scrollback.
    pub fn wheel_multiplier(&self) -> f32 {
        let m = self.scroll.wheel_multiplier.unwrap_or(1.0);
        if m.is_finite() {
            m.clamp(0.25, 4.0)
        } else {
            1.0
        }
    }

    /// How the first window opens. A typo keeps `normal`.
    pub fn startup_mode(&self) -> StartupMode {
        self.startup_mode
            .as_deref()
            .map(StartupMode::parse)
            .unwrap_or(StartupMode::Normal)
    }

    /// What closing the window does to running programs. A typo asks.
    pub fn on_close(&self) -> crate::keep::OnClose {
        crate::keep::OnClose::parse(self.on_close.as_deref().unwrap_or_default())
    }

    /// Trim trailing spaces on copy, independent of `copy.clean`. Off unless
    /// explicitly `true`.
    pub fn copy_trim_trailing_on(&self) -> bool {
        self.copy_trim_trailing == Some(true)
    }

    /// The paste confirm-card character limit. Absent keeps the historical
    /// 2000; out-of-range values clamp to 100..=1_000_000.
    pub fn paste_warn_chars(&self) -> usize {
        (self
            .paste_warn_chars
            .map(|n| n as usize)
            .unwrap_or(crate::term::DEFAULT_PASTE_WARN_CHARS))
        .clamp(100, 1_000_000)
    }

    /// Inactive-pane overlay alpha, 0..=120. Absent keeps the historical 34.
    pub fn inactive_dim_alpha(&self) -> u32 {
        self.inactive_dim.unwrap_or(64).min(120)
    }

    /// True only for an explicit `"after_current"`; anything else (including
    /// a typo) keeps the historical append-at-end.
    pub fn new_tab_after_current(&self) -> bool {
        self.new_tab_position
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("after_current"))
    }

    /// Keep the window topmost. Off unless explicitly `true`.
    pub fn always_on_top_on(&self) -> bool {
        self.always_on_top == Some(true)
    }

    /// Bar/underline cursor thickness percent. Absent keeps 100; values
    /// clamp to 25..=400.
    pub fn cursor_thickness_pct(&self) -> u32 {
        self.cursor_thickness.unwrap_or(100).clamp(25, 400)
    }

    /// Cursor colour override. Absent or malformed hex keeps the theme
    /// colour (None).
    pub fn cursor_color_override(&self) -> Option<(u8, u8, u8)> {
        self.cursor_color.as_deref().and_then(parse_hex)
    }

    /// True only for an explicit `"hollow"`; anything else (including a
    /// typo) keeps the historical no-cursor-when-unfocused.
    pub fn unfocused_cursor_hollow(&self) -> bool {
        self.unfocused_cursor
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("hollow"))
    }

    /// Split-pane border thickness in pixels. Absent keeps 1; out-of-range
    /// values clamp to 1..=8.
    pub fn pane_border_px(&self) -> u32 {
        self.pane_border.unwrap_or(1).clamp(1, 8)
    }

    /// The global startup directory, only when it is an existing folder.
    /// Absent or a stale/invalid path keeps today's default (None).
    pub fn startup_dir(&self) -> Option<String> {
        self.startup_dir
            .as_deref()
            .filter(|p| std::path::Path::new(p).is_dir())
            .map(str::to_string)
    }

    /// Middle-click paste is opt-in; absent keeps the historical behavior.
    pub fn middle_click_paste_on(&self) -> bool {
        self.middle_click_paste.unwrap_or(false)
    }

    /// Hide-mouse-on-typing is opt-in; absent keeps the pointer visible.
    /// The Settings switch for the fast route; an exact "fast" and no other.
    pub fn fast_screen(&self) -> bool {
        self.renderer.as_deref() == Some("fast")
    }

    pub fn hide_mouse_on_typing_on(&self) -> bool {
        self.hide_mouse_on_typing.unwrap_or(false)
    }

    /// Bold-as-bright is opt-in; absent keeps bold as weight only.
    pub fn bold_as_bright_on(&self) -> bool {
        self.bold_as_bright.unwrap_or(false)
    }

    /// High Contrast cell-text floor. Absent keeps the WCAG AA 4.5; values
    /// clamp to 1.0..=7.0 (a ratio below 1 is meaningless).
    pub fn min_contrast(&self) -> f32 {
        self.min_contrast
            .unwrap_or(crate::a11y::MIN_CELL_CONTRAST)
            .clamp(1.0, 7.0)
    }

    /// Alt-screen wheel scrolls the buffer; absent keeps the arrow keys.
    pub fn alt_screen_scroll_on(&self) -> bool {
        self.alt_screen_scroll.unwrap_or(false)
    }

    /// Focus follows mouse; absent keeps click-to-focus.
    pub fn focus_follows_mouse_on(&self) -> bool {
        self.focus_follows_mouse.unwrap_or(false)
    }

    /// Initial grid for a fresh launch: both cols and rows set, clamped to
    /// sane bounds. Absent or partial keeps the default (None).
    pub fn startup_grid(&self) -> Option<(u16, u16)> {
        let cols = self.startup_cols?;
        let rows = self.startup_rows?;
        Some((cols.clamp(20, 500), rows.clamp(5, 200)))
    }

    /// The fresh-launch window inner size in logical pixels, derived from the
    /// startup grid using the default cell (110×32 ↔ 1100×700). The grid snaps
    /// to the real font cell once metrics exist; saved geometry still wins.
    pub fn startup_window_logical(&self) -> Option<(f64, f64)> {
        let (cols, rows) = self.startup_grid()?;
        Some((cols as f64 * 10.0, rows as f64 * (700.0 / 32.0)))
    }

    /// What a tab is named after. Absent or unknown keeps "dir".
    pub fn tab_title_mode(&self) -> TabTitleMode {
        match self.tab_title_mode.as_deref() {
            Some("command") => TabTitleMode::Command,
            Some("shell") => TabTitleMode::Shell,
            _ => TabTitleMode::Dir,
        }
    }

    /// Terminal line-height multiplier. Absent keeps 1.0; clamps to 0.5..=3.0.
    pub fn line_height(&self) -> f32 {
        self.line_height.unwrap_or(1.0).clamp(0.5, 3.0)
    }

    /// CSS-style weight for bold text. Absent keeps 700; clamps to 100..=900.
    pub fn bold_weight(&self) -> u16 {
        self.bold_weight.unwrap_or(700).clamp(100, 900)
    }

    /// Display digit shaping. Absent or unknown keeps "none".
    pub fn digit_shaping(&self) -> DigitShaping {
        match self.digit_shaping.as_deref() {
            Some("arabic") => DigitShaping::Arabic,
            Some("context") => DigitShaping::Context,
            _ => DigitShaping::None,
        }
    }

    /// The mux server is off unless config.json sets `mux.enabled` to true.
    /// Anything else, including a missing `mux` object, keeps today's
    /// local ConPTY tabs and does not start a server.
    pub fn mux_enabled(&self) -> bool {
        self.mux.enabled
    }
}

/// What a tab title shows (config `tab_title_mode`). `Dir` is the historical
/// behavior: the focused pane's folder basename. `Command` is the title the
/// program gave itself, or the command line the pane was started with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TabTitleMode {
    Dir,
    Command,
    Shell,
}

/// Display shaping of ASCII digits (config `digit_shaping`). `None` is the
/// historical behavior: digits render as-is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DigitShaping {
    None,
    Arabic,
    Context,
}

/// "#rrggbb" (or "rrggbb") -> rgb. None on anything malformed.
pub fn parse_hex(s: &str) -> Option<(u8, u8, u8)> {
    let h = s.trim().trim_start_matches('#');
    if h.len() != 6 || !h.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    Some((
        u8::from_str_radix(&h[0..2], 16).ok()?,
        u8::from_str_radix(&h[2..4], 16).ok()?,
        u8::from_str_radix(&h[4..6], 16).ok()?,
    ))
}

/// `~/.bayan`, or `bayan-data` beside a portable copy (`portable.rs`) —
/// config, session, plugin log and the plugins directory all live here. Falls back to the current directory if USERPROFILE is unset,
/// so nothing panics on an odd environment.
pub fn bayan_dir() -> std::path::PathBuf {
    if let Some(dir) = crate::portable::data_dir() {
        return dir.to_path_buf();
    }
    match std::env::var_os("USERPROFILE") {
        Some(home) => std::path::Path::new(&home).join(".bayan"),
        None => std::path::PathBuf::from(".bayan"),
    }
}

pub fn config_path() -> std::path::PathBuf {
    bayan_dir().join("config.json")
}

pub fn load() -> std::io::Result<UserConfig> {
    load_from(&config_path())
}

fn load_from(path: &std::path::Path) -> std::io::Result<UserConfig> {
    match std::fs::read(path) {
        Ok(bytes) => parse_bytes(&bytes),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(UserConfig::default()),
        Err(error) => Err(error),
    }
}

fn unknown_keys<'de, D: serde::Deserializer<'de>>(
    from: D,
) -> Result<serde_json::Map<String, serde_json::Value>, D::Error> {
    let mut keys =
        <serde_json::Map<String, serde_json::Value> as serde::Deserialize>::deserialize(from)?;
    keys.retain(|key, _| !key.to_ascii_lowercase().contains("password"));
    Ok(keys)
}

/// Parse config bytes. A UTF-8 BOM is ignored; invalid JSON or invalid
/// UTF-8 is an error and must not be turned into defaults by the caller
/// that is reloading a live session.
pub fn parse_bytes(bytes: &[u8]) -> std::io::Result<UserConfig> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
    // Windows editors can add a UTF-8 BOM, which serde_json rejects.
    serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(Into::into)
}

/// The bytes the settings panel writes. It hands them to the file watcher
/// before the rename so that write is not loaded again.
pub fn encode(cfg: &UserConfig) -> std::io::Result<Vec<u8>> {
    serde_json::to_vec_pretty(cfg).map_err(Into::into)
}

pub fn write_bytes_at(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::persist::write(path, bytes)
}

pub fn write_bytes(bytes: &[u8]) -> std::io::Result<()> {
    write_bytes_at(&config_path(), bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_config_is_distinguished_from_missing_config() {
        let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        assert!(load_from(&manifest.join("nonexistent-bayan-config.json")).is_ok());
        assert_eq!(
            load_from(&manifest.join("Cargo.toml"))
                .err()
                .map(|e| e.kind()),
            Some(std::io::ErrorKind::InvalidData)
        );
    }

    #[test]
    fn config_parses_fully_partially_or_not_at_all() {
        let full: UserConfig =
            serde_json::from_str(r#"{"font_family":"JetBrains Mono","font_size":17.5}"#).unwrap();
        assert_eq!(full.font_family.as_deref(), Some("JetBrains Mono"));
        assert_eq!(full.font_size, Some(17.5));
        // partial: missing keys default
        let part: UserConfig = serde_json::from_str(r#"{"font_size":12.0}"#).unwrap();
        assert!(part.font_family.is_none());
        // unknown keys are tolerated
        let extra: UserConfig = serde_json::from_str(r#"{"theme":"x"}"#).unwrap();
        assert!(extra.font_size.is_none());
        // garbage must not panic the loader path
        assert!(serde_json::from_str::<UserConfig>("{oops").is_err());
        // a UTF-8 BOM (Windows editors) must not kill the whole config
        let bom = "\u{feff}{\"font_size\":12.0}";
        let cfg: UserConfig = serde_json::from_str(bom.trim_start_matches('\u{feff}')).unwrap();
        assert_eq!(cfg.font_size, Some(12.0));
    }

    #[test]
    fn saving_keeps_the_keys_this_version_does_not_know() {
        let mut cfg = parse_bytes(br#"{"font_size":12.0,"from_later":{"a":[1]}}"#).unwrap();
        cfg.font_size = Some(13.0);
        let saved: serde_json::Value = serde_json::from_slice(&encode(&cfg).unwrap()).unwrap();
        assert_eq!(
            saved,
            serde_json::json!({"font_size": 13.0, "from_later": {"a": [1]}})
        );
    }

    #[test]
    fn behavior_settings_resolve_with_defaults() {
        // absent keys resolve to the documented defaults
        let d = UserConfig::default();
        assert_eq!(d.cursor(), CursorStyle::Block);
        assert!(d.cursor_blink_on());
        assert_eq!(d.bell_mode(), BellMode::Attention);
        assert_eq!(d.scrollback_lines(), DEFAULT_SCROLLBACK);
        assert!(d.copy_on_select_on());
        // explicit values parse; unknown strings fall back, never panic
        let c: UserConfig = serde_json::from_str(
            r#"{"cursor_style":"bar","scrollback":50000,"copy_on_select":false,"bell":"silent"}"#,
        )
        .unwrap();
        assert_eq!(c.cursor(), CursorStyle::Bar);
        assert_eq!(c.scrollback_lines(), 50_000);
        assert!(!c.copy_on_select_on());
        assert_eq!(c.bell_mode(), BellMode::Silent);
        assert!(d.shell_integration_on(), "absent means on");
        let off: UserConfig = serde_json::from_str(r#"{"shell_integration":false}"#).unwrap();
        assert!(!off.shell_integration_on());
        let on: UserConfig = serde_json::from_str(r#"{"shell_integration":true}"#).unwrap();
        assert!(on.shell_integration_on());
        assert_eq!(CursorStyle::parse("banana"), CursorStyle::Block);
        assert_eq!(BellMode::parse("banana"), BellMode::Attention);
        // scrollback is clamped to sane bounds
        let tiny: UserConfig = serde_json::from_str(r#"{"scrollback":1}"#).unwrap();
        assert_eq!(tiny.scrollback_lines(), 100);
        // round-trip through as_str/parse
        for s in CursorStyle::ALL {
            assert_eq!(CursorStyle::parse(s.as_str()), s);
        }
    }

    #[test]
    fn triggers_parse_with_defaults_and_round_trip() {
        // absent means the feature is off
        assert!(UserConfig::default().triggers.is_empty());
        let c: UserConfig = serde_json::from_str(
            r#"{"triggers":[{"pattern":"ERROR","action":"bell","cooldown_ms":1000},{"pattern":"FAIL"}]}"#,
        )
        .unwrap();
        assert_eq!(c.triggers.len(), 2);
        assert_eq!(c.triggers[0].pattern, "ERROR");
        assert_eq!(c.triggers[0].action, "bell");
        assert_eq!(c.triggers[0].cooldown_ms, 1000);
        // absent action/cooldown resolve to toast / 5000
        assert_eq!(c.triggers[1].action, "");
        assert_eq!(c.triggers[1].cooldown_ms, 5000);
        // empty triggers stay omitted on the way back out
        let json = serde_json::to_string(&UserConfig::default()).unwrap();
        assert!(!json.contains("triggers"));
    }

    #[test]
    fn snippets_parse_and_round_trip() {
        assert!(UserConfig::default().snippets.is_empty());
        let c: UserConfig = serde_json::from_str(
            r#"{"snippets":[{"name":"grep errors","text":"grep -i error log.txt"},{"name":"multi","text":"a\nb"}]}"#,
        )
        .unwrap();
        assert_eq!(c.snippets.len(), 2);
        assert_eq!(c.snippets[0].name, "grep errors");
        assert_eq!(c.snippets[0].text, "grep -i error log.txt");
        assert_eq!(c.snippets[1].text, "a\nb");
        let json = serde_json::to_string(&UserConfig::default()).unwrap();
        assert!(!json.contains("snippets"));
    }

    #[test]
    fn favorite_commands_parse_and_stay_omitted_when_empty() {
        assert!(UserConfig::default().favorite_commands.is_empty());
        let c: UserConfig =
            serde_json::from_str(r#"{"favorite_commands":["cargo test","git status"]}"#).unwrap();
        assert_eq!(c.favorite_commands, ["cargo test", "git status"]);
        let json = serde_json::to_string(&UserConfig::default()).unwrap();
        assert!(!json.contains("favorite_commands"));
    }

    #[test]
    fn batch_two_settings_resolve_with_defaults() {
        let d = UserConfig::default();
        assert_eq!(d.opacity_level(), 1.0);
        assert!(d.notifications_on());
        assert!(!d.osc_notify_on(), "program toasts are opt-in (NEW-01)");
        let c: UserConfig = serde_json::from_str(r#"{"osc_notify":true}"#).unwrap();
        assert!(c.osc_notify_on());
        let c: UserConfig =
            serde_json::from_str(r#"{"osc_notify":true,"notifications":false}"#).unwrap();
        assert!(!c.osc_notify_on());
        assert_eq!(d.shell_program(), "powershell.exe");
        assert!(!d.hide_single_tab_on());
        assert!(d.confirm_close_on());
        assert_eq!(
            d.padding_px(),
            14,
            "a default gutter in the 12-16 band, not flush to the edge"
        );
        let c: UserConfig = serde_json::from_str(
            r#"{"opacity":0.8,"shell":"pwsh.exe","hide_single_tab":true,
                "confirm_close":false,"padding":12}"#,
        )
        .unwrap();
        assert_eq!(c.opacity_level(), 0.8);
        assert_eq!(c.shell_program(), "pwsh.exe");
        assert!(c.hide_single_tab_on());
        assert!(!c.confirm_close_on());
        assert_eq!(c.padding_px(), 12);
        // out-of-range values clamp instead of vanishing the window
        let wild: UserConfig = serde_json::from_str(r#"{"opacity":0.05,"padding":500}"#).unwrap();
        assert_eq!(wild.opacity_level(), 0.5);
        assert_eq!(wild.padding_px(), 32);
        assert_eq!(d.padding_px_at(1.0), 14);
        assert_eq!(d.padding_px_at(1.5), 21);
        assert_eq!(d.padding_px_at(2.0), 28);
        assert_eq!(d.padding_px_at(0.0), 14);
        assert!(d.padding_px_at(1.5) >= d.scrollbar.width_px_at(1.5));
    }

    #[test]
    fn tab_switch_defaults_to_recent_and_only_order_opts_out() {
        assert!(UserConfig::default().tab_switch_recent());
        let order: UserConfig = serde_json::from_str(r#"{"tab_switch":"order"}"#).unwrap();
        assert!(!order.tab_switch_recent());
        let typo: UserConfig = serde_json::from_str(r#"{"tab_switch":"ordr"}"#).unwrap();
        assert!(
            typo.tab_switch_recent(),
            "a typo must not silently change behaviour"
        );
    }

    #[test]
    fn saving_omits_unset_fields() {
        let json = serde_json::to_string(&UserConfig::default()).unwrap();
        assert_eq!(
            json, "{}",
            "an untouched config serializes to nothing: {json}"
        );
    }

    #[test]
    fn sticky_command_defaults_on_and_can_be_turned_off() {
        assert!(UserConfig::default().sticky_command_on());
        let off: UserConfig = serde_json::from_str(r#"{"sticky_command":false}"#).unwrap();
        assert!(!off.sticky_command_on());
    }

    #[test]
    fn click_to_cursor_defaults_off_and_round_trips() {
        assert!(!UserConfig::default().click_to_cursor_on());
        let on: UserConfig = serde_json::from_str(r#"{"click_to_cursor":true}"#).unwrap();
        assert!(on.click_to_cursor_on());
        let off: UserConfig = serde_json::from_str(r#"{"click_to_cursor":false}"#).unwrap();
        assert!(!off.click_to_cursor_on());
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("click_to_cursor"));
    }

    #[test]
    fn cursor_trail_defaults_off_and_round_trips() {
        assert!(!UserConfig::default().cursor_trail_on());
        let on: UserConfig = serde_json::from_str(r#"{"cursor_trail":true}"#).unwrap();
        assert!(on.cursor_trail_on());
        let off: UserConfig = serde_json::from_str(r#"{"cursor_trail":false}"#).unwrap();
        assert!(!off.cursor_trail_on());
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("cursor_trail"));
    }

    #[test]
    fn elevated_profile_is_opt_in_and_omitted_when_unset() {
        assert_eq!(UserConfig::default().elevated_profile, None);
        let on: UserConfig = serde_json::from_str(r#"{"elevated_profile":"PowerShell"}"#).unwrap();
        assert_eq!(on.elevated_profile.as_deref(), Some("PowerShell"));
        let saved = serde_json::to_string(&on).unwrap();
        assert!(
            saved.contains("\"elevated_profile\":\"PowerShell\""),
            "{saved}"
        );
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("elevated_profile"));
    }

    #[test]
    fn command_timeout_defaults_off_and_round_trips() {
        assert_eq!(UserConfig::default().command_timeout, None);
        let off: UserConfig = serde_json::from_str(r#"{"command_timeout":0}"#).unwrap();
        assert_eq!(off.command_timeout, Some(0));
        let on: UserConfig = serde_json::from_str(r#"{"command_timeout":30}"#).unwrap();
        assert_eq!(on.command_timeout, Some(30));
        let saved = serde_json::to_string(&on).unwrap();
        assert!(saved.contains("\"command_timeout\":30"), "{saved}");
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("command_timeout"));
    }

    #[test]
    fn accessibility_flags_default_on_and_round_trip() {
        let d = UserConfig::default();
        assert!(d.follow_system_text_size());
        assert!(d.terminal_follows_high_contrast());
        let off: UserConfig = serde_json::from_str(
            r#"{"follow_system_text_size":false,"terminal_follow_high_contrast":false}"#,
        )
        .unwrap();
        assert!(!off.follow_system_text_size());
        assert!(!off.terminal_follows_high_contrast());
        let on: UserConfig = serde_json::from_str(
            r#"{"follow_system_text_size":true,"terminal_follow_high_contrast":true}"#,
        )
        .unwrap();
        assert!(on.follow_system_text_size());
        assert!(on.terminal_follows_high_contrast());
    }

    #[test]
    fn honor_bdsm_defaults_to_true() {
        let d = UserConfig::default();
        assert!(d.honor_bdsm());
        let off: UserConfig = serde_json::from_str(r#"{"bidi":{"honor_bdsm":false}}"#).unwrap();
        assert!(!off.honor_bdsm());
        // an empty object still gets the field default
        let empty: UserConfig = serde_json::from_str(r#"{"bidi":{}}"#).unwrap();
        assert!(empty.honor_bdsm());
        assert_eq!(empty.bidi_mode(), crate::bidi_ctl::BidiReorder::Full);
    }

    #[test]
    fn bidi_mode_is_full_unless_the_config_says_otherwise() {
        use crate::bidi_ctl::BidiReorder;
        assert_eq!(UserConfig::default().bidi_mode(), BidiReorder::Full);
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.bidi_mode(), BidiReorder::Full);
        let off: UserConfig = serde_json::from_str(r#"{"bidi":{"mode":"off"}}"#).unwrap();
        assert_eq!(off.bidi_mode(), BidiReorder::Off);
        assert!(off.honor_bdsm(), "mode does not touch honor_bdsm");
        let alt: UserConfig = serde_json::from_str(r#"{"bidi":{"mode":"alt_off"}}"#).unwrap();
        assert_eq!(alt.bidi_mode(), BidiReorder::AltOff);
        let digits: UserConfig = serde_json::from_str(r#"{"bidi":{"mode":1}}"#).unwrap();
        assert_eq!(digits.bidi_mode(), BidiReorder::AltOff);
        let zero: UserConfig = serde_json::from_str(r#"{"bidi":{"mode":"0"}}"#).unwrap();
        assert_eq!(zero.bidi_mode(), BidiReorder::Off);
        // a typo keeps full rather than refusing the file
        let typo: UserConfig = serde_json::from_str(r#"{"bidi":{"mode":"line"}}"#).unwrap();
        assert_eq!(typo.bidi_mode(), BidiReorder::Full);
        // the default mode is not written back next to an explicit flag
        let saved = serde_json::to_string(&BidiConfig {
            honor_bdsm: false,
            mode: BidiReorder::Full,
        })
        .unwrap();
        assert!(
            !saved.contains("mode"),
            "full is the default and must not appear: {saved}"
        );
        let kept = serde_json::to_string(&BidiConfig {
            honor_bdsm: true,
            mode: BidiReorder::Off,
        })
        .unwrap();
        assert!(kept.contains("\"mode\":\"off\""), "{kept}");
    }

    #[test]
    fn smooth_scroll_defaults_on_and_false_is_explicit() {
        assert!(UserConfig::default().smooth_scroll_on());
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert!(absent.smooth_scroll_on());
        let empty: UserConfig = serde_json::from_str(r#"{"scroll":{}}"#).unwrap();
        assert!(empty.smooth_scroll_on());
        let off: UserConfig = serde_json::from_str(r#"{"scroll":{"smooth":false}}"#).unwrap();
        assert!(!off.smooth_scroll_on());
        let json = serde_json::to_string(&UserConfig::default()).unwrap();
        assert!(
            !json.contains("scroll"),
            "the default must not appear in an untouched config: {json}"
        );
        let saved = serde_json::to_string(&off).unwrap();
        assert!(saved.contains("\"smooth\":false"), "{saved}");
    }

    #[test]
    fn image_caps_default_on_and_round_trip() {
        let d = UserConfig::default();
        assert!(d.images.enabled);
        assert_eq!(d.images.max_bytes, 20 * 1024 * 1024);
        let limits = d.images.limits();
        assert!(limits.enabled);
        assert_eq!(limits.max_width, 4096);
        assert_eq!(limits.max_pane_bytes, 64 * 1024 * 1024);
        assert_eq!(limits.max_session_bytes, 128 * 1024 * 1024);
        // A missing key keeps the defaults, and the default object is omitted
        // from a saved config (see saving_omits_unset_fields).
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.images, ImageConfig::default());
        let off: UserConfig =
            serde_json::from_str(r#"{"images":{"enabled":false,"max_bytes":10}}"#).unwrap();
        assert!(!off.images.enabled);
        let clamped = off.images.limits();
        assert_eq!(clamped.max_bytes, 10);
        // Above the hard ceiling is clamped, not treated as unlimited.
        let wild: UserConfig = serde_json::from_str(
            r#"{"images":{"max_bytes":999999999999,"max_width":100000,"max_pane_bytes":1,"max_session_bytes":1}}"#,
        )
        .unwrap();
        let limits = wild.images.limits();
        assert!(limits.max_bytes <= crate::images::CEIL_IMAGE_BYTES);
        assert!(limits.max_width <= crate::images::CEIL_DIM);
        assert!(limits.max_pane_bytes <= limits.max_session_bytes);
    }

    #[test]
    fn kitty_keyboard_config_defaults_off_and_fallback_on() {
        let d = UserConfig::default();
        assert!(!d.kitty_protocol_on());
        assert!(d.kitty_base_layout_fallback_on());
        // a config that never mentions keyboard keeps those defaults
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert!(!absent.kitty_protocol_on());
        assert!(absent.kitty_base_layout_fallback_on());
        let c: UserConfig = serde_json::from_str(
            r#"{"keyboard":{"kitty_protocol":true,"kitty_base_layout_fallback":false}}"#,
        )
        .unwrap();
        assert!(c.kitty_protocol_on());
        assert!(!c.kitty_base_layout_fallback_on());
    }

    #[test]
    fn clean_copy_defaults_to_claude_mode_and_only_off_or_on_opt_out() {
        use crate::copyclean::CleanCopy;
        assert_eq!(UserConfig::default().clean_copy(), CleanCopy::ClaudeMode);
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.clean_copy(), CleanCopy::ClaudeMode);
        let empty: UserConfig = serde_json::from_str(r#"{"copy":{}}"#).unwrap();
        assert_eq!(empty.clean_copy(), CleanCopy::ClaudeMode);
        let off: UserConfig = serde_json::from_str(r#"{"copy":{"clean":"off"}}"#).unwrap();
        assert_eq!(off.clean_copy(), CleanCopy::Off);
        let on: UserConfig = serde_json::from_str(r#"{"copy":{"clean":"on"}}"#).unwrap();
        assert_eq!(on.clean_copy(), CleanCopy::On);
        let named: UserConfig =
            serde_json::from_str(r#"{"copy":{"clean":"claude_mode"}}"#).unwrap();
        assert_eq!(named.clean_copy(), CleanCopy::ClaudeMode);
        let typo: UserConfig = serde_json::from_str(r#"{"copy":{"clean":"banana"}}"#).unwrap();
        assert_eq!(
            typo.clean_copy(),
            CleanCopy::ClaudeMode,
            "a typo must not change when cleaning runs"
        );
        // an untouched config still writes nothing
        assert_eq!(serde_json::to_string(&UserConfig::default()).unwrap(), "{}");
        let saved = serde_json::to_string(&off).unwrap();
        assert!(saved.contains("\"clean\":\"off\""), "{saved}");
    }

    #[test]
    fn mux_defaults_off_and_is_omitted_from_a_default_save() {
        let d = UserConfig::default();
        assert!(!d.mux_enabled());
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(
            json, "{}",
            "mux and ssh_hosts stay out of a fresh file: {json}"
        );
        let on: UserConfig = serde_json::from_str(r#"{"mux":{"enabled":true}}"#).unwrap();
        assert!(on.mux_enabled());
        // an empty object still gets the field default: off
        let empty: UserConfig = serde_json::from_str(r#"{"mux":{}}"#).unwrap();
        assert!(!empty.mux_enabled());
        let hosts: UserConfig =
            serde_json::from_str(r#"{"ssh_hosts":["example.com"],"ssh_password":"nope"}"#).unwrap();
        assert_eq!(hosts.ssh_hosts, vec!["example.com".to_string()]);
        let saved = serde_json::to_string(&hosts).unwrap();
        assert!(!saved.contains("password"), "{saved}");
        assert!(!saved.contains("nope"), "{saved}");
    }

    #[test]
    fn custom_profiles_parse_defaults_and_the_shell_alias() {
        let cfg: UserConfig = serde_json::from_str(
            r##"{
                "profiles": [
                    {
                        "name": "Dev",
                        "command": "pwsh.exe",
                        "args": ["-NoLogo"],
                        "cwd": "C:\\src",
                        "env": {"RUST_LOG": "debug"},
                        "color": "#2e7d32",
                        "badge": "DEV",
                        "icon": ">",
                        "match": {
                            "cwd": ["C:\\src"],
                            "host": ["devbox"],
                            "user": ["ana"]
                        }
                    },
                    {"name": "Cmd", "shell": "cmd.exe"}
                ]
            }"##,
        )
        .unwrap();
        assert_eq!(cfg.profiles.len(), 2);
        let dev = &cfg.profiles[0];
        assert_eq!(dev.name, "Dev");
        assert_eq!(dev.command.as_deref(), Some("pwsh.exe"));
        assert_eq!(dev.args, vec!["-NoLogo".to_string()]);
        assert_eq!(dev.cwd.as_deref(), Some(r"C:\src"));
        assert_eq!(dev.env.get("RUST_LOG").map(String::as_str), Some("debug"));
        assert_eq!(dev.color.as_deref(), Some("#2e7d32"));
        assert_eq!(dev.badge.as_deref(), Some("DEV"));
        assert_eq!(dev.icon.as_deref(), Some(">"));
        let rules = dev.auto.as_ref().unwrap();
        assert_eq!(rules.cwd, [r"C:\src"]);
        assert_eq!(rules.host, ["devbox"]);
        assert_eq!(rules.user, ["ana"]);
        let encoded = serde_json::to_string(dev).unwrap();
        assert!(encoded.contains("\"match\""), "{encoded}");
        assert_eq!(cfg.profiles[1].command.as_deref(), Some("cmd.exe"));

        // An untouched config has no profiles and does not write the key.
        assert!(UserConfig::default().profiles.is_empty());
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("profiles"));
        // An empty object is a valid profile with every optional field absent.
        let empty: UserConfig = serde_json::from_str(r#"{"profiles":[{}]}"#).unwrap();
        assert_eq!(empty.profiles[0], ProfileConfig::default());
    }

    #[test]
    fn hex_colors_parse_strictly() {
        assert_eq!(parse_hex("#0d1117"), Some((0x0d, 0x11, 0x17)));
        assert_eq!(parse_hex("FFffFF"), Some((255, 255, 255)));
        assert_eq!(parse_hex("#fff"), None);
        assert_eq!(parse_hex("#zzzzzz"), None);
        assert_eq!(parse_hex(""), None);
    }

    #[test]
    fn session_colors_match_explicit_names_and_reject_invalid_colors() {
        let cfg: UserConfig = serde_json::from_str(
            r##"{"session_colors":{"prod":"#ff3322","test":"#22aa44","bad":"red"}}"##,
        )
        .unwrap();
        assert_eq!(cfg.session_color("prod"), Some((255, 51, 34)));
        assert_eq!(cfg.session_color("test"), Some((34, 170, 68)));
        assert_eq!(cfg.session_color("bad"), None);
        assert_eq!(cfg.session_color("unknown"), None);
        assert_eq!(UserConfig::default().session_color("prod"), None);
    }

    /// BAYAN-001: OSC 52 writes default off, and no value enables a read.
    #[test]
    fn osc52_copy_is_off_unless_explicitly_enabled() {
        assert!(!UserConfig::default().osc52_copy_enabled());
        let missing: UserConfig = serde_json::from_str("{}").unwrap();
        assert!(!missing.osc52_copy_enabled());
        for off in ["off", "paste", "read", "copy-paste", "on", ""] {
            let cfg: UserConfig = serde_json::from_str(&format!(r#"{{"osc52":"{off}"}}"#)).unwrap();
            assert!(
                !cfg.osc52_copy_enabled(),
                "{off} must not enable a write or a read"
            );
            assert!(!cfg.osc52_read_enabled(), "{off} must not enable a read");
        }
        let on: UserConfig = serde_json::from_str(r#"{"osc52":"copy"}"#).unwrap();
        assert!(on.osc52_copy_enabled());
        assert!(!on.osc52_read_enabled(), "copy does not enable a read");
    }

    /// The read flag is its own key and defaults off. The `osc52` string
    /// cannot turn it on.
    #[test]
    fn osc52_read_is_off_unless_explicitly_enabled() {
        assert!(!UserConfig::default().osc52_read_enabled());
        let missing: UserConfig = serde_json::from_str("{}").unwrap();
        assert!(!missing.osc52_read_enabled());
        let off: UserConfig = serde_json::from_str(r#"{"osc52_read":false}"#).unwrap();
        assert!(!off.osc52_read_enabled());
        let on: UserConfig = serde_json::from_str(r#"{"osc52_read":true}"#).unwrap();
        assert!(on.osc52_read_enabled());
        assert!(
            !on.osc52_copy_enabled(),
            "the read flag does not enable a write"
        );
        for text in ["read", "paste", "copy", "on"] {
            let cfg: UserConfig =
                serde_json::from_str(&format!(r#"{{"osc52":"{text}"}}"#)).unwrap();
            assert!(!cfg.osc52_read_enabled(), "{text} must not enable a read");
        }
    }

    /// Paste history is memory-only unless the config explicitly persists
    /// it, and the unset key stays out of a saved config.
    #[test]
    fn paste_history_persistence_is_opt_in() {
        assert!(!UserConfig::default().paste_history_persistent());
        let missing: UserConfig = serde_json::from_str("{}").unwrap();
        assert!(!missing.paste_history_persistent());
        let off: UserConfig = serde_json::from_str(r#"{"paste_history_persist":false}"#).unwrap();
        assert!(!off.paste_history_persistent());
        let on: UserConfig = serde_json::from_str(r#"{"paste_history_persist":true}"#).unwrap();
        assert!(on.paste_history_persistent());
        let saved = serde_json::to_string(&UserConfig::default()).unwrap();
        assert!(!saved.contains("paste_history_persist"));
    }

    /// The control API serves only for an explicit `true`, and the unset
    /// key stays out of a saved config.
    #[test]
    fn the_control_api_is_opt_in() {
        assert!(!UserConfig::default().control_api_on());
        let missing: UserConfig = serde_json::from_str("{}").unwrap();
        assert!(!missing.control_api_on());
        let off: UserConfig = serde_json::from_str(r#"{"control_api":false}"#).unwrap();
        assert!(!off.control_api_on());
        let on: UserConfig = serde_json::from_str(r#"{"control_api":true}"#).unwrap();
        assert!(on.control_api_on());
        let saved = serde_json::to_string(&UserConfig::default()).unwrap();
        assert!(!saved.contains("control_api"));
    }

    #[test]
    fn ssh_auto_reconnect_is_opt_in() {
        assert!(!UserConfig::default().ssh_auto_reconnect_on());
        let missing: UserConfig = serde_json::from_str("{}").unwrap();
        assert!(!missing.ssh_auto_reconnect_on());
        let on: UserConfig = serde_json::from_str(r#"{"ssh_auto_reconnect":true}"#).unwrap();
        assert!(on.ssh_auto_reconnect_on());
        let saved = serde_json::to_string(&UserConfig::default()).unwrap();
        assert!(!saved.contains("ssh_auto_reconnect"));
    }

    #[test]
    fn explorer_context_menu_is_opt_in_and_omitted_when_unset() {
        assert!(UserConfig::default().explorer_context_menu.is_none());
        let on: UserConfig = serde_json::from_str(r#"{"explorer_context_menu":true}"#).unwrap();
        assert_eq!(on.explorer_context_menu, Some(true));
        let off: UserConfig = serde_json::from_str(r#"{"explorer_context_menu":false}"#).unwrap();
        assert_eq!(off.explorer_context_menu, Some(false));
    }

    #[test]
    fn terminal_handoff_is_off_unless_the_config_says_so() {
        assert!(UserConfig::default().terminal_handoff.is_none());
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert!(absent.terminal_handoff.is_none());
        let on: UserConfig = serde_json::from_str(r#"{"terminal_handoff":true}"#).unwrap();
        assert_eq!(on.terminal_handoff, Some(true));
        let off: UserConfig = serde_json::from_str(r#"{"terminal_handoff":false}"#).unwrap();
        assert_eq!(off.terminal_handoff, Some(false));
        let saved = serde_json::to_string(&UserConfig::default()).unwrap();
        assert!(!saved.contains("terminal_handoff"));
    }

    /// Tier-1 scroll speed: default 1.0, round-trips, clamps out-of-range.
    #[test]
    fn wheel_multiplier_defaults_to_one_and_clamps() {
        let d = UserConfig::default();
        assert_eq!(d.wheel_multiplier(), 1.0);
        assert_eq!(d.scroll.wheel_multiplier, None);
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.wheel_multiplier(), 1.0);
        let empty: UserConfig = serde_json::from_str(r#"{"scroll":{}}"#).unwrap();
        assert_eq!(empty.wheel_multiplier(), 1.0);
        let two: UserConfig =
            serde_json::from_str(r#"{"scroll":{"wheel_multiplier":2.0}}"#).unwrap();
        assert_eq!(two.wheel_multiplier(), 2.0);
        // out-of-range clamps rather than freezing or racing the scrollback
        let wild: UserConfig =
            serde_json::from_str(r#"{"scroll":{"wheel_multiplier":99.0}}"#).unwrap();
        assert_eq!(wild.wheel_multiplier(), 4.0);
        let tiny: UserConfig =
            serde_json::from_str(r#"{"scroll":{"wheel_multiplier":0.0}}"#).unwrap();
        assert_eq!(tiny.wheel_multiplier(), 0.25);
        // an untouched config writes no scroll block; an explicit one round-trips
        assert!(!serde_json::to_string(&d)
            .unwrap()
            .contains("wheel_multiplier"));
        let saved = serde_json::to_string(&two).unwrap();
        assert!(saved.contains("\"wheel_multiplier\":2.0"), "{saved}");
        let back: UserConfig = serde_json::from_str(&saved).unwrap();
        assert_eq!(back.wheel_multiplier(), 2.0);
        // smooth still works alongside the multiplier
        let both: UserConfig =
            serde_json::from_str(r#"{"scroll":{"smooth":false,"wheel_multiplier":1.5}}"#).unwrap();
        assert!(!both.smooth_scroll_on());
        assert_eq!(both.wheel_multiplier(), 1.5);
    }

    #[test]
    fn closing_asks_by_default_and_the_choice_is_saved() {
        use crate::keep::OnClose;
        assert_eq!(UserConfig::default().on_close(), OnClose::Ask);
        let keep: UserConfig = serde_json::from_str(r#"{"on_close":"keep"}"#).unwrap();
        assert_eq!(keep.on_close(), OnClose::Keep);
        let saved = serde_json::to_string(&keep).unwrap();
        assert!(saved.contains("\"on_close\":\"keep\""), "{saved}");
        let fresh = serde_json::to_string(&UserConfig::default()).unwrap();
        assert!(!fresh.contains("on_close"));
    }

    /// Tier-1 startup mode: default normal, typo keeps normal, round-trips.
    #[test]
    fn startup_mode_defaults_normal_and_parses_the_trio() {
        assert_eq!(UserConfig::default().startup_mode(), StartupMode::Normal);
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.startup_mode(), StartupMode::Normal);
        for m in StartupMode::ALL {
            assert_eq!(StartupMode::parse(m.as_str()), m);
        }
        let max: UserConfig = serde_json::from_str(r#"{"startup_mode":"maximized"}"#).unwrap();
        assert_eq!(max.startup_mode(), StartupMode::Maximized);
        let full: UserConfig = serde_json::from_str(r#"{"startup_mode":"fullscreen"}"#).unwrap();
        assert_eq!(full.startup_mode(), StartupMode::Fullscreen);
        let typo: UserConfig = serde_json::from_str(r#"{"startup_mode":"banana"}"#).unwrap();
        assert_eq!(typo.startup_mode(), StartupMode::Normal);
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("startup_mode"));
        let saved = serde_json::to_string(&full).unwrap();
        assert!(saved.contains("\"startup_mode\":\"fullscreen\""), "{saved}");
    }

    /// Tier-1 trim trailing whitespace: opt-in, independent of copy.clean.
    #[test]
    fn copy_trim_trailing_is_opt_in_and_independent_of_clean() {
        assert!(!UserConfig::default().copy_trim_trailing_on());
        let on: UserConfig = serde_json::from_str(r#"{"copy_trim_trailing":true}"#).unwrap();
        assert!(on.copy_trim_trailing_on());
        // independent of copy.clean: clean stays claude_mode
        assert_eq!(on.clean_copy(), crate::copyclean::CleanCopy::ClaudeMode);
        let off: UserConfig = serde_json::from_str(r#"{"copy_trim_trailing":false}"#).unwrap();
        assert!(!off.copy_trim_trailing_on());
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("copy_trim_trailing"));
        let saved = serde_json::to_string(&on).unwrap();
        assert!(saved.contains("\"copy_trim_trailing\":true"), "{saved}");
    }

    /// Tier-1 paste warn limit: default 2000, clamps, round-trips.
    #[test]
    fn paste_warn_chars_defaults_to_2000_and_clamps() {
        assert_eq!(
            UserConfig::default().paste_warn_chars(),
            crate::term::DEFAULT_PASTE_WARN_CHARS
        );
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.paste_warn_chars(), 2000);
        let low: UserConfig = serde_json::from_str(r#"{"paste_warn_chars":500}"#).unwrap();
        assert_eq!(low.paste_warn_chars(), 500);
        let wild: UserConfig = serde_json::from_str(r#"{"paste_warn_chars":0}"#).unwrap();
        assert_eq!(wild.paste_warn_chars(), 100);
        let huge: UserConfig = serde_json::from_str(r#"{"paste_warn_chars":99999999}"#).unwrap();
        assert_eq!(huge.paste_warn_chars(), 1_000_000);
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("paste_warn_chars"));
        let saved = serde_json::to_string(&low).unwrap();
        assert!(saved.contains("\"paste_warn_chars\":500"), "{saved}");
    }

    /// Tier-1 inactive dim: default 64, clamps to 0..=120, round-trips.
    #[test]
    fn inactive_dim_defaults_to_64_and_clamps() {
        assert_eq!(UserConfig::default().inactive_dim_alpha(), 64);
        let zero: UserConfig = serde_json::from_str(r#"{"inactive_dim":0}"#).unwrap();
        assert_eq!(zero.inactive_dim_alpha(), 0);
        let wild: UserConfig = serde_json::from_str(r#"{"inactive_dim":9000}"#).unwrap();
        assert_eq!(wild.inactive_dim_alpha(), 120);
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("inactive_dim"));
        let saved = serde_json::to_string(&zero).unwrap();
        assert!(saved.contains("\"inactive_dim\":0"), "{saved}");
    }

    /// Tier-1 new-tab position: default end, only after_current opts in.
    #[test]
    fn new_tab_position_defaults_end_and_only_after_current_opts_in() {
        assert!(!UserConfig::default().new_tab_after_current());
        let after: UserConfig =
            serde_json::from_str(r#"{"new_tab_position":"after_current"}"#).unwrap();
        assert!(after.new_tab_after_current());
        let end: UserConfig = serde_json::from_str(r#"{"new_tab_position":"end"}"#).unwrap();
        assert!(!end.new_tab_after_current());
        let typo: UserConfig = serde_json::from_str(r#"{"new_tab_position":"banana"}"#).unwrap();
        assert!(!typo.new_tab_after_current(), "a typo keeps append-at-end");
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("new_tab_position"));
        let saved = serde_json::to_string(&after).unwrap();
        assert!(
            saved.contains("\"new_tab_position\":\"after_current\""),
            "{saved}"
        );
    }

    /// Tier-1 always on top: opt-in, round-trips.
    #[test]
    fn always_on_top_is_opt_in() {
        assert!(!UserConfig::default().always_on_top_on());
        let on: UserConfig = serde_json::from_str(r#"{"always_on_top":true}"#).unwrap();
        assert!(on.always_on_top_on());
        let off: UserConfig = serde_json::from_str(r#"{"always_on_top":false}"#).unwrap();
        assert!(!off.always_on_top_on());
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("always_on_top"));
        let saved = serde_json::to_string(&on).unwrap();
        assert!(saved.contains("\"always_on_top\":true"), "{saved}");
    }

    /// Tier-1 cursor thickness: default 100, clamps, round-trips.
    #[test]
    fn cursor_thickness_defaults_to_100_and_clamps() {
        assert_eq!(UserConfig::default().cursor_thickness_pct(), 100);
        let thick: UserConfig = serde_json::from_str(r#"{"cursor_thickness":200}"#).unwrap();
        assert_eq!(thick.cursor_thickness_pct(), 200);
        let wild: UserConfig = serde_json::from_str(r#"{"cursor_thickness":9000}"#).unwrap();
        assert_eq!(wild.cursor_thickness_pct(), 400);
        let tiny: UserConfig = serde_json::from_str(r#"{"cursor_thickness":1}"#).unwrap();
        assert_eq!(tiny.cursor_thickness_pct(), 25);
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("cursor_thickness"));
        let saved = serde_json::to_string(&thick).unwrap();
        assert!(saved.contains("\"cursor_thickness\":200"), "{saved}");
    }

    /// All eight Tier-1 keys stay out of an untouched config and survive a
    /// full round-trip together.
    #[test]
    fn tier_one_settings_round_trip_together_and_stay_omitted_when_unset() {
        let d = UserConfig::default();
        let json = serde_json::to_string(&d).unwrap();
        assert_eq!(json, "{}", "untouched config writes nothing: {json}");
        let c: UserConfig = serde_json::from_str(
            r#"{"scroll":{"wheel_multiplier":1.5},"startup_mode":"maximized",
                "copy_trim_trailing":true,"paste_warn_chars":5000,"inactive_dim":50,
                "new_tab_position":"after_current","always_on_top":true,"cursor_thickness":150}"#,
        )
        .unwrap();
        assert_eq!(c.wheel_multiplier(), 1.5);
        assert_eq!(c.startup_mode(), StartupMode::Maximized);
        assert!(c.copy_trim_trailing_on());
        assert_eq!(c.paste_warn_chars(), 5000);
        assert_eq!(c.inactive_dim_alpha(), 50);
        assert!(c.new_tab_after_current());
        assert!(c.always_on_top_on());
        assert_eq!(c.cursor_thickness_pct(), 150);
        let back: UserConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
    }

    /// Cursor colour override: absent keeps the theme (None), a valid hex
    /// parses, a malformed hex falls back to None, and it round-trips.
    #[test]
    fn cursor_color_override_parses_strictly_and_defaults_to_theme() {
        assert_eq!(UserConfig::default().cursor_color_override(), None);
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.cursor_color_override(), None);
        let green: UserConfig = serde_json::from_str(r##"{"cursor_color":"#2ea043"}"##).unwrap();
        assert_eq!(green.cursor_color_override(), Some((0x2e, 0xa0, 0x43)));
        let bare: UserConfig = serde_json::from_str(r#"{"cursor_color":"22d3ee"}"#).unwrap();
        assert_eq!(bare.cursor_color_override(), Some((0x22, 0xd3, 0xee)));
        for bad in ["banana", "#12345", "#gggggg", ""] {
            let c: UserConfig =
                serde_json::from_str(&format!(r#"{{"cursor_color":"{bad}"}}"#)).unwrap();
            assert_eq!(c.cursor_color_override(), None, "{bad:?} keeps the theme");
        }
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("cursor_color"));
        let saved = serde_json::to_string(&green).unwrap();
        assert!(saved.contains("\"cursor_color\":\"#2ea043\""), "{saved}");
        let back: UserConfig = serde_json::from_str(&saved).unwrap();
        assert_eq!(back, green);
    }

    /// Unfocused cursor: only "hollow" opts in; a typo keeps "none".
    #[test]
    fn unfocused_cursor_defaults_none_and_only_hollow_opts_in() {
        assert!(!UserConfig::default().unfocused_cursor_hollow());
        let hollow: UserConfig = serde_json::from_str(r#"{"unfocused_cursor":"hollow"}"#).unwrap();
        assert!(hollow.unfocused_cursor_hollow());
        let none: UserConfig = serde_json::from_str(r#"{"unfocused_cursor":"none"}"#).unwrap();
        assert!(!none.unfocused_cursor_hollow());
        let typo: UserConfig = serde_json::from_str(r#"{"unfocused_cursor":"banana"}"#).unwrap();
        assert!(!typo.unfocused_cursor_hollow(), "a typo keeps none");
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("unfocused_cursor"));
        let saved = serde_json::to_string(&hollow).unwrap();
        assert!(saved.contains("\"unfocused_cursor\":\"hollow\""), "{saved}");
    }

    /// Pane border: default 1, clamps to 1..=8, round-trips.
    #[test]
    fn pane_border_defaults_to_one_and_clamps() {
        assert_eq!(UserConfig::default().pane_border_px(), 1);
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.pane_border_px(), 1);
        let thick: UserConfig = serde_json::from_str(r#"{"pane_border":4}"#).unwrap();
        assert_eq!(thick.pane_border_px(), 4);
        let zero: UserConfig = serde_json::from_str(r#"{"pane_border":0}"#).unwrap();
        assert_eq!(zero.pane_border_px(), 1);
        let wild: UserConfig = serde_json::from_str(r#"{"pane_border":900}"#).unwrap();
        assert_eq!(wild.pane_border_px(), 8);
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("pane_border"));
        let saved = serde_json::to_string(&thick).unwrap();
        assert!(saved.contains("\"pane_border\":4"), "{saved}");
    }

    /// Startup directory: an existing folder is honored; a stale or absent
    /// path keeps the default (None). The temp dir always exists.
    #[test]
    fn startup_dir_honors_an_existing_folder_only() {
        assert_eq!(UserConfig::default().startup_dir(), None);
        let absent: UserConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(absent.startup_dir(), None);
        let real = std::env::temp_dir();
        let real_str = real.to_string_lossy().replace('\\', "\\\\");
        let c: UserConfig =
            serde_json::from_str(&format!(r#"{{"startup_dir":"{real_str}"}}"#)).unwrap();
        assert_eq!(
            c.startup_dir().as_deref(),
            Some(real.to_string_lossy().as_ref())
        );
        let stale: UserConfig =
            serde_json::from_str(r#"{"startup_dir":"Z:\\no\\such\\folder\\here"}"#).unwrap();
        assert_eq!(stale.startup_dir(), None, "a stale path keeps the default");
        assert!(!serde_json::to_string(&UserConfig::default())
            .unwrap()
            .contains("startup_dir"));
    }

    /// The Tier-2 behavior toggles default off, round-trip, and stay omitted
    /// when unset so an untouched config writes nothing.
    #[test]
    fn tier_two_toggles_default_off_and_round_trip() {
        let d = UserConfig::default();
        assert!(!d.middle_click_paste_on());
        assert!(!d.hide_mouse_on_typing_on());
        assert!(!d.fast_screen());
        assert!(!d.bold_as_bright_on());
        assert_eq!(serde_json::to_string(&d).unwrap(), "{}");
        let c: UserConfig = serde_json::from_str(
            r#"{"middle_click_paste":true,"hide_mouse_on_typing":true,"bold_as_bright":true}"#,
        )
        .unwrap();
        assert!(c.middle_click_paste_on());
        assert!(c.hide_mouse_on_typing_on());
        assert!(c.bold_as_bright_on());
        let back: UserConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        // explicit false is honored and round-trips (not omitted)
        let off: UserConfig = serde_json::from_str(r#"{"middle_click_paste":false}"#).unwrap();
        assert!(!off.middle_click_paste_on());
        assert!(serde_json::to_string(&off)
            .unwrap()
            .contains("\"middle_click_paste\":false"));
    }

    /// Min contrast defaults to the WCAG AA 4.5 and clamps to 1.0..=7.0;
    /// the alt-screen-scroll and focus-follows-mouse toggles default off.
    #[test]
    fn tier_two_batch_two_settings_resolve_with_defaults() {
        let d = UserConfig::default();
        assert_eq!(d.min_contrast(), 4.5);
        assert!(!d.alt_screen_scroll_on());
        assert!(!d.focus_follows_mouse_on());
        assert_eq!(serde_json::to_string(&d).unwrap(), "{}");
        let c: UserConfig = serde_json::from_str(
            r#"{"min_contrast":3.0,"alt_screen_scroll":true,"focus_follows_mouse":true}"#,
        )
        .unwrap();
        assert_eq!(c.min_contrast(), 3.0);
        assert!(c.alt_screen_scroll_on());
        assert!(c.focus_follows_mouse_on());
        let back: UserConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        // out-of-range contrast clamps rather than failing
        let lo: UserConfig = serde_json::from_str(r#"{"min_contrast":0.1}"#).unwrap();
        assert_eq!(lo.min_contrast(), 1.0);
        let hi: UserConfig = serde_json::from_str(r#"{"min_contrast":99.0}"#).unwrap();
        assert_eq!(hi.min_contrast(), 7.0);
    }

    /// Startup grid needs both cols and rows, clamps to sane bounds, and
    /// drives a logical window size; tab title mode defaults to dir.
    #[test]
    fn startup_grid_and_tab_title_mode_resolve_with_defaults() {
        let d = UserConfig::default();
        assert_eq!(d.startup_grid(), None);
        assert_eq!(d.startup_window_logical(), None);
        assert_eq!(d.tab_title_mode(), TabTitleMode::Dir);
        assert_eq!(serde_json::to_string(&d).unwrap(), "{}");
        // only one of the pair keeps the default
        let half: UserConfig = serde_json::from_str(r#"{"startup_cols":120}"#).unwrap();
        assert_eq!(half.startup_grid(), None);
        let c: UserConfig =
            serde_json::from_str(r#"{"startup_cols":120,"startup_rows":40}"#).unwrap();
        assert_eq!(c.startup_grid(), Some((120, 40)));
        let (w, h) = c.startup_window_logical().unwrap();
        assert_eq!(w, 1200.0);
        assert!((h - 40.0 * 21.875).abs() < 1e-9);
        // out-of-range clamps
        let big: UserConfig =
            serde_json::from_str(r#"{"startup_cols":9000,"startup_rows":1}"#).unwrap();
        assert_eq!(big.startup_grid(), Some((500, 5)));
        // title modes
        let cmd: UserConfig = serde_json::from_str(r#"{"tab_title_mode":"command"}"#).unwrap();
        assert_eq!(cmd.tab_title_mode(), TabTitleMode::Command);
        let sh: UserConfig = serde_json::from_str(r#"{"tab_title_mode":"shell"}"#).unwrap();
        assert_eq!(sh.tab_title_mode(), TabTitleMode::Shell);
        let unknown: UserConfig = serde_json::from_str(r#"{"tab_title_mode":"banana"}"#).unwrap();
        assert_eq!(unknown.tab_title_mode(), TabTitleMode::Dir);
        let back: UserConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
    }

    /// Line height defaults to 1.0, clamps to 0.5..=3.0, and round-trips.
    #[test]
    fn line_height_defaults_to_one_and_clamps() {
        let d = UserConfig::default();
        assert_eq!(d.line_height(), 1.0);
        assert_eq!(serde_json::to_string(&d).unwrap(), "{}");
        let c: UserConfig = serde_json::from_str(r#"{"line_height":1.2}"#).unwrap();
        assert_eq!(c.line_height(), 1.2);
        let back: UserConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        let lo: UserConfig = serde_json::from_str(r#"{"line_height":0.1}"#).unwrap();
        assert_eq!(lo.line_height(), 0.5);
        let hi: UserConfig = serde_json::from_str(r#"{"line_height":9.0}"#).unwrap();
        assert_eq!(hi.line_height(), 3.0);
    }

    /// Bold weight defaults to 700, clamps to 100..=900, and round-trips.
    #[test]
    fn bold_weight_defaults_to_700_and_clamps() {
        let d = UserConfig::default();
        assert_eq!(d.bold_weight(), 700);
        assert_eq!(serde_json::to_string(&d).unwrap(), "{}");
        let c: UserConfig = serde_json::from_str(r#"{"bold_weight":600}"#).unwrap();
        assert_eq!(c.bold_weight(), 600);
        let back: UserConfig = serde_json::from_str(&serde_json::to_string(&c).unwrap()).unwrap();
        assert_eq!(back, c);
        let lo: UserConfig = serde_json::from_str(r#"{"bold_weight":10}"#).unwrap();
        assert_eq!(lo.bold_weight(), 100);
        let hi: UserConfig = serde_json::from_str(r#"{"bold_weight":2000}"#).unwrap();
        assert_eq!(hi.bold_weight(), 900);
    }

    /// Digit shaping defaults to none, parses arabic/context, unknown keeps
    /// none, and round-trips.
    #[test]
    fn digit_shaping_defaults_to_none_and_parses() {
        let d = UserConfig::default();
        assert_eq!(d.digit_shaping(), DigitShaping::None);
        assert_eq!(serde_json::to_string(&d).unwrap(), "{}");
        let a: UserConfig = serde_json::from_str(r#"{"digit_shaping":"arabic"}"#).unwrap();
        assert_eq!(a.digit_shaping(), DigitShaping::Arabic);
        let c: UserConfig = serde_json::from_str(r#"{"digit_shaping":"context"}"#).unwrap();
        assert_eq!(c.digit_shaping(), DigitShaping::Context);
        let unknown: UserConfig = serde_json::from_str(r#"{"digit_shaping":"banana"}"#).unwrap();
        assert_eq!(unknown.digit_shaping(), DigitShaping::None);
        let back: UserConfig = serde_json::from_str(&serde_json::to_string(&a).unwrap()).unwrap();
        assert_eq!(back, a);
    }
}
