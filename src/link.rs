//! Hyperlinks: OSC 8 from the emulator, plus URLs and compiler locations
//! detected on the visible row.
//!
//! alacritty_terminal 0.26 already parses `ESC ] 8 ; params ; URI ST` onto
//! the cells it covers. We read `Cell::hyperlink` and group a run of cells
//! that share one id into a span — the bytes are not parsed a second time.
//! Implicit spans fill the cells that have no OSC 8 link: `http`/`https`
//! URLs, and `path:line[:col]` / `path(line,col)` from rustc, gcc, MSVC
//! and grep.
//!
//! Opening is deliberately narrow. `http` and `https` go to `ShellExecuteW`
//! with the URI as the single `lpFile`. A `file` URI association-opens only
//! a local drive path whose extension is on the document/media allowlist
//! (`.txt`, `.md`, `.pdf`, images, …). Everything else, including no
//! extension, is revealed in Explorer (`/select`). `javascript:`, `ms-*`,
//! `search-ms:`, `data:`, a custom protocol, a UNC or device path, an
//! alternate data stream, and a path that breaks out of `/select,"…"` are
//! refused on a card. A `path:line` location goes to the editor's
//! `Command` argv, or to that same reveal when no editor is configured —
//! never to the file's own association. Control characters and bidi
//! overrides are refused too, including when they only appear after
//! percent-decoding, and nothing longer than [`MAX_TARGET`] bytes is
//! opened. `{file}` `{line}` `{col}` are substituted once, after the
//! template is split, so a path with spaces stays one argument and a
//! `{line}` inside the path is not rewritten. Disk checks and the open
//! itself run off the UI thread.
//!
//! Mouse tracking still owns a plain click. Ctrl+click is the link
//! gesture even while tracking is on. Shift keeps the gesture for local
//! selection, and it wins over Ctrl. An overlay (the refused-link card,
//! the paste guard, settings, the cockpit) blocks the click entirely:
//! the link underneath is not opened. Hit-testing uses the same
//! visual-to-logical column map as [`crate::mouse::Route`]: a link on an
//! Arabic row is the cell under the glyph, not `x / cell_w`. The window
//! asks [`click_owner`] before [`crate::mouse::Route::press`].
//!
//! Relative file links resolve through [`cwd_hook`]. That reads the
//! directory OSC 9;9 already stores on the pane. OSC 7 (PR5) should write
//! the same field; this function is the only reader.

use std::collections::HashMap;
use std::path::Path;

use alacritty_terminal::event::EventListener;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::Term;

/// Bytes, not characters. A link past this is refused whole.
pub const MAX_TARGET: usize = 2048;

/// Who handles a left click. Overlay, tracking, Shift and Ctrl are the
/// whole policy; the window loop does not invent another case.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClickOwner {
    /// Ctrl+click on a link. Not reported, and not a selection.
    Link,
    /// 1000/1002/1003 is on and Shift is not held. The program hears it.
    Program,
    /// Local selection. Shift always lands here, and so does a plain click
    /// when the program is not tracking the mouse.
    Local,
    /// A card or panel is up. The click opens nothing and starts no drag.
    Blocked,
}

/// `overlay` wins, then `shift`, then Ctrl+click on a link, then the
/// program, then selection. `overlay` is the window's
/// `overlay_blocks_mouse` (settings, cockpit, paste guard, close guard,
/// refused-link card).
pub fn click_owner(
    overlay: bool,
    tracking: bool,
    shift: bool,
    ctrl: bool,
    on_link: bool,
) -> ClickOwner {
    if overlay {
        ClickOwner::Blocked
    } else if shift {
        ClickOwner::Local
    } else if ctrl && on_link {
        ClickOwner::Link
    } else if tracking {
        ClickOwner::Program
    } else {
        ClickOwner::Local
    }
}

/// Why a target was not opened. The card shows [`RefuseReason::label`] and
/// a sanitized copy of the target — never a button that opens it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefuseReason {
    /// High-token association opens can execute per-user registered handlers.
    PrivilegedOpen,
    Scheme,
    ControlOrBidi,
    TooLong,
    Empty,
    BadFile,
    Editor,
    /// The path is local, and it is not on disk.
    Missing,
    /// The path reads as local, but its drive is a mapped network drive or
    /// a symlink or junction on the way leads off the local drives.
    NotLocal,
}

impl RefuseReason {
    pub fn label(self) -> &'static str {
        match self {
            RefuseReason::PrivilegedOpen => crate::lang::tr(
                "افتح الروابط والملفات من نافذة غير مرفوعة الصلاحيات",
                "Open links and files from a non-administrator window",
            ),
            RefuseReason::Scheme => crate::lang::tr("المخطط غير مسموح", "Scheme not allowed"),
            RefuseReason::ControlOrBidi => {
                crate::lang::tr("يحتوي على أحرف تحكم", "Contains control characters")
            }
            RefuseReason::TooLong => {
                crate::lang::tr("الرابط أطول من الحد", "Link is over the limit")
            }
            RefuseReason::Empty => crate::lang::tr("رابط فارغ", "Empty link"),
            RefuseReason::BadFile => {
                crate::lang::tr("مسار الملف غير مقبول", "File path not accepted")
            }
            RefuseReason::Editor => crate::lang::tr("تعذّر فتح المحرّر", "Could not open the editor"),
            RefuseReason::Missing => crate::lang::tr("الملف غير موجود", "File not found"),
            RefuseReason::NotLocal => {
                crate::lang::tr("الملف ليس على قرص محلي", "File is not on a local disk")
            }
        }
    }
}

/// Shown on the confirm card when a URL carries userinfo. Enter opens it;
/// Esc dismisses. A [`RefuseReason`] card does not open on Enter.
pub fn host_confirm() -> &'static str {
    crate::lang::tr("تأكد من المضيف", "Check the host")
}

/// What a Ctrl+click should do. The window loop performs it; nothing here
/// builds a `cmd /c` string.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// `ShellExecuteW` lpFile = this URI. http or https only.
    Browse(String),
    /// `ShellExecuteW` lpFile = this filesystem path. One argument.
    /// Only an allowlisted document or media extension, after `settle`
    /// has expanded an 8.3 name and re-checked the long path.
    OpenPath(String),
    /// `GetWindowsDirectoryW()\explorer.exe` with `/select,"<path>"` passed
    /// via `CommandExt::raw_arg`. Not an association open. `WINDIR` is not
    /// read: a standard user can set it in `HKCU\Environment`.
    Reveal(String),
    /// `Command::new(argv[0]).args(&argv[1..])`. No association fallback:
    /// a spawn failure is reported, and the file is not opened by its type.
    /// `path` is the file `settle` checks; it is not an association target.
    Edit {
        argv: Vec<String>,
        path: String,
    },
    /// `path:line` with no editor chosen yet. `settle` looks up `code.exe`
    /// off the UI thread and either becomes [`Action::Edit`] or [`Action::Reveal`].
    EditDefault {
        path: String,
        line: u32,
        col: Option<u32>,
    },
    /// `http(s)` whose host needs a look before it opens: userinfo, a
    /// non-ASCII host, a raw host that contains `%`, a label that starts
    /// with `xn--`, a non-canonical IPv4 spelling, or a host longer than
    /// 64 characters or deeper than four labels. The card shows `host`
    /// in full (the decoded host, punycode when a label is not ASCII, dotted
    /// decimal when the host is an IPv4 address). Enter opens `uri`.
    Confirm {
        uri: String,
        host: String,
    },
    Refuse {
        reason: RefuseReason,
        shown: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkKind {
    /// OSC 8. `uri` is what the program attached, which may differ from
    /// the cells' text — the hover status shows `uri`.
    Osc {
        uri: String,
        /// The cells' own text (capped). Used only to notice a span whose
        /// visible text is itself a URL for a DIFFERENT host (NEW-07).
        shown: String,
    },
    Url {
        uri: String,
    },
    File {
        path: String,
        line: u32,
        col: Option<u32>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkSpan {
    pub start_col: usize,
    /// Exclusive grid column.
    pub end_col: usize,
    pub kind: LinkKind,
}

/// The two pieces of a hover line. `host` stays on screen (scheme, host,
/// port, and IPv6 brackets). `rest` is the path, query, and fragment, and
/// is the part a narrow pane cuts from the right.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusParts {
    pub host: String,
    pub rest: String,
}

impl StatusParts {
    /// Host then path, with no bidi isolates. The status bar adds those
    /// when it shapes the line.
    pub fn text(&self) -> String {
        format!("{}{}", self.host, self.rest)
    }
}

impl LinkSpan {
    pub fn contains(&self, col: usize) -> bool {
        col >= self.start_col && col < self.end_col
    }

    /// Hover text for the status bar. `host` is the scheme, host, and port.
    /// `rest` is the path. Bidi controls in either part are markers, not
    /// controls. An RTL letter is not a control: the status bar forces an
    /// LTR paragraph and isolates `rest`, so that letter cannot move the host.
    pub fn tooltip(&self, cwd: Option<&str>) -> StatusParts {
        match &self.kind {
            LinkKind::Osc { uri, .. } | LinkKind::Url { uri } => host_tooltip(uri),
            LinkKind::File { path, line, col } => {
                let full = resolve_against_cwd(path, cwd).unwrap_or_else(|| path.clone());
                StatusParts {
                    host: preview(&format_file(&full, *line, *col), 200),
                    rest: String::new(),
                }
            }
        }
    }

    pub fn activate(&self, cwd: Option<&str>, editor: Option<&str>) -> Action {
        match &self.kind {
            LinkKind::Osc { uri, shown } => plan_osc(uri, shown),
            LinkKind::Url { uri } => plan_uri(uri),
            LinkKind::File { path, line, col } => plan_file(path, *line, *col, cwd, editor),
        }
    }
}

fn format_file(path: &str, line: u32, col: Option<u32>) -> String {
    match col {
        Some(c) => format!("{path}:{line}:{c}"),
        None => format!("{path}:{line}"),
    }
}

/// A control, a bidi embedding/override/isolate, or a zero-width spoof.
/// `is_control` covers C0, DEL and C1. The rest are not controls, and a
/// raw RLO in a tooltip would say the opposite of the bytes underneath.
pub fn is_forbidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'
                | '\u{200C}'
                | '\u{200D}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202A}'
                | '\u{202B}'
                | '\u{202C}'
                | '\u{202D}'
                | '\u{202E}'
                | '\u{2060}'
                | '\u{2066}'
                | '\u{2067}'
                | '\u{2068}'
                | '\u{2069}'
                | '\u{00AD}'
                | '\u{034F}'
                | '\u{FEFF}'
        )
        || ('\u{2061}'..='\u{2064}').contains(&c)
        // R-06: invisible Hangul fillers and variation selectors pad text
        // without showing anything
        || matches!(c, '\u{115F}' | '\u{1160}' | '\u{3164}' | '\u{FFA0}')
        || ('\u{FE00}'..='\u{FE0F}').contains(&c)
        || ('\u{E0100}'..='\u{E01EF}').contains(&c)
        || ('\u{FFF9}'..='\u{FFFB}').contains(&c)
        || ('\u{E0000}'..='\u{E007F}').contains(&c)
}

/// The cwd form of [`is_forbidden`] (NEW-06): the same set, except ZWNJ and
/// ZWJ (U+200C, U+200D). Those two are ordinary spelling in Persian, Urdu and
/// Kurdish folder names (می‌خواهم), so refusing them would refuse real
/// directories; in a path drawn as a tab title they cannot reorder text or
/// hide a separator. Links keep the full set: there a joiner can split a
/// host that looks whole.
pub fn is_forbidden_in_path(c: char) -> bool {
    is_forbidden(c) && !matches!(c, '\u{200C}' | '\u{200D}')
}

fn marker(c: char) -> String {
    match c {
        '\u{202A}' => "<LRE>".to_string(),
        '\u{202B}' => "<RLE>".to_string(),
        '\u{202C}' => "<PDF>".to_string(),
        '\u{202D}' => "<LRO>".to_string(),
        '\u{202E}' => "<RLO>".to_string(),
        '\u{2066}' => "<LRI>".to_string(),
        '\u{2067}' => "<RLI>".to_string(),
        '\u{2068}' => "<FSI>".to_string(),
        '\u{2069}' => "<PDI>".to_string(),
        '\u{200B}' => "<ZWSP>".to_string(),
        '\u{200C}' => "<ZWNJ>".to_string(),
        '\u{200D}' => "<ZWJ>".to_string(),
        '\u{200E}' => "<LRM>".to_string(),
        '\u{200F}' => "<RLM>".to_string(),
        '\u{061C}' => "<ALM>".to_string(),
        '\u{FEFF}' => "<BOM>".to_string(),
        '\u{2060}' => "<WJ>".to_string(),
        c if (c as u32) <= 0x1F => char::from_u32(0x2400 + c as u32).unwrap().to_string(),
        '\u{007F}' => "\u{2421}".to_string(),
        c => format!("<U+{:04X}>", c as u32),
    }
}

/// Visible copy of a target. Forbidden characters become ASCII markers.
pub fn preview(raw: &str, max_chars: usize) -> String {
    preview_with(raw, max_chars, is_forbidden)
}

/// [`preview`] with the forbidden set chosen by the caller (the window chrome
/// passes [`is_forbidden_in_path`], which keeps the Persian joiners).
pub fn preview_with(raw: &str, max_chars: usize, forbidden: fn(char) -> bool) -> String {
    let mut out = String::new();
    let mut n = 0usize;
    for c in raw.chars() {
        let rep = if forbidden(c) {
            marker(c)
        } else {
            c.to_string()
        };
        let extra = rep.chars().count();
        if n + extra > max_chars {
            out.push('…');
            break;
        }
        out.push_str(&rep);
        n += extra;
    }
    out
}

fn refuse(reason: RefuseReason, raw: &str) -> Action {
    Action::Refuse {
        reason,
        shown: preview(raw, 160),
    }
}

/// Directory a relative `file:line` resolves against.
///
/// `reported` is `SessionMeta::cwd` (OSC 9;9 today). OSC 7 should assign
/// that same field; callers do not grow a second source. The value has to
/// pass [`crate::term::accept_local_cwd`]: a UNC, `\\?\`, `\\.\`, or `\??\`
/// directory is dropped, and so is anything that is not a drive path.
/// Bidi and other forbidden characters are dropped here first — the cwd
/// gate only rejects controls.
pub fn cwd_hook(reported: Option<&str>) -> Option<String> {
    let c = reported?;
    if c.chars().any(is_forbidden) {
        return None;
    }
    crate::term::accept_local_cwd(c)
}

fn is_drive_abs(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/')
}

/// Join `path` onto `cwd` when the path is relative.
///
/// `None` when the result is not a local drive path: UNC and device paths,
/// a relative path with no pane cwd (Bayan's own cwd is not a fallback),
/// or a cwd [`cwd_hook`] already rejected. The returned path has been
/// through [`crate::term::accept_local_cwd`], so it starts with `X:\`.
pub fn resolve_against_cwd(path: &str, cwd: Option<&str>) -> Option<String> {
    if path.is_empty() || path.len() > MAX_TARGET || path.chars().any(is_forbidden) {
        return None;
    }
    let mut path = path.replace('/', "\\");
    if crate::term::unc_or_device(&path) {
        return None;
    }
    let joined = if is_drive_abs(&path) {
        path
    } else {
        // A single leading slash is the current-drive root. That still
        // depends on the process cwd, so it is not a path we open.
        if path.starts_with('\\') {
            return None;
        }
        while let Some(stripped) = path.strip_prefix(".\\") {
            path = stripped.to_string();
        }
        let cwd = cwd_hook(cwd)?;
        if path.is_empty() {
            cwd
        } else if cwd.ends_with('\\') {
            // Drive root already ends in a slash. A second one is `\\`,
            // which [`crate::term::accept_local_cwd`] rejects.
            format!("{cwd}{path}")
        } else {
            format!("{cwd}\\{path}")
        }
    };
    let full = crate::term::accept_local_cwd(&joined)?;
    if crate::term::unc_or_device(&full) || full.starts_with('-') {
        None
    } else {
        Some(full)
    }
}

fn scheme_name(uri: &str) -> Option<&str> {
    let (scheme, _) = uri.split_once(':')?;
    if scheme.len() <= 1 {
        return None;
    }
    let mut chars = scheme.chars();
    if !chars.next()?.is_ascii_alphabetic() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) {
        return None;
    }
    Some(scheme)
}

/// Decode well-formed `%HH` escapes. A stray `%` (`http://a/100%`) or a
/// `%` that is not followed by two hex digits stays a literal percent
/// sign — it is not a control character, and it is not a reason to refuse
/// the URI. Invalid UTF-8 after a real escape still yields `None`.
fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// The value of one hexadecimal digit.
pub(crate) fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn uri_shape_bad(uri: &str) -> Option<RefuseReason> {
    if uri.is_empty() {
        return Some(RefuseReason::Empty);
    }
    if uri.len() > MAX_TARGET {
        return Some(RefuseReason::TooLong);
    }
    if uri.chars().any(|c| is_forbidden(c) || c.is_whitespace()) {
        return Some(RefuseReason::ControlOrBidi);
    }
    match percent_decode(uri) {
        Some(decoded) if decoded.chars().any(is_forbidden) => Some(RefuseReason::ControlOrBidi),
        Some(_) => None,
        None => Some(RefuseReason::ControlOrBidi),
    }
}

/// `file:///C:/src/a.rs` and `file://localhost/C:/src/a.rs` become a local
/// drive path. The host is not the only check: the decoded path goes
/// through [`crate::term::accept_local_cwd`], so `file://///evil/share`,
/// a percent-encoded `\\evil\share`, and `\\?\UNC\…` are `None` before
/// anything stats the path.
fn file_uri_path(uri: &str) -> Option<String> {
    let scheme = scheme_name(uri)?;
    if !scheme.eq_ignore_ascii_case("file") {
        return None;
    }
    let after = uri[scheme.len()..].strip_prefix(':')?;
    if !after.starts_with("//") {
        return None;
    }
    let after = &after[2..];
    let raw = if let Some(rest) = after.strip_prefix('/') {
        rest
    } else {
        let (host, path) = after.split_once('/')?;
        if !(host.is_empty() || host.eq_ignore_ascii_case("localhost")) {
            return None;
        }
        path
    };
    // A query or fragment is not part of the filesystem path. Leaving it
    // on would also hide a trailing `.exe`. Cut before decoding: `%23` is a
    // `#` in the name.
    let raw = raw.split(['?', '#']).next().unwrap_or(raw);
    let decoded = percent_decode(raw)?;
    if decoded.chars().any(is_forbidden) {
        return None;
    }
    let path = if decoded.len() >= 3
        && decoded.as_bytes()[0] == b'/'
        && decoded.as_bytes()[1].is_ascii_alphabetic()
        && decoded.as_bytes()[2] == b':'
    {
        decoded[1..].to_string()
    } else {
        decoded
    };
    let path = path.replace('/', "\\");
    if path.is_empty() || path.len() > MAX_TARGET {
        return None;
    }
    let full = crate::term::accept_local_cwd(&path)?;
    if crate::term::unc_or_device(&full) {
        None
    } else {
        Some(full)
    }
}

/// Host of an `http(s)` URI. `raw_host` is the bytes before percent-decoding
/// (brackets and the port already stripped). `host` is that string decoded
/// once, and an IPv4 address is the canonical dotted form. `port` is empty
/// or `:` plus digits — a bare `:` is an empty port. The host is the part
/// after the last `@`, so `good.com@evil.com` is `evil.com`.
struct HttpAuthority {
    raw_host: String,
    host: String,
    port: String,
    has_userinfo: bool,
    /// Decimal, hex, octal, or shortened IPv4 whose spelling is not `a.b.c.d`.
    noncanonical_ipv4: bool,
}

/// Host of an `http(s)` URI, and whether userinfo (`@`) was present.
/// The host is percent-decoded once before it is returned, so
/// `https://%D0%B0pple.com/` is the Cyrillic homograph and
/// `https://%65vil.example/` is `evil.example`. A `%` that is still there
/// after that decode is not a hostname.
fn http_authority(uri: &str) -> Option<HttpAuthority> {
    let scheme = scheme_name(uri)?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return None;
    }
    let after = &uri[scheme.len()..];
    let rest = after.strip_prefix("://")?;
    if uri.contains('\\') || rest.is_empty() {
        return None;
    }
    let hostport = rest.split(['/', '?', '#']).next().unwrap_or("");
    if hostport.is_empty() {
        return None;
    }
    let has_userinfo = hostport.contains('@');
    let authority = hostport.rsplit('@').next().unwrap_or(hostport);
    let (raw_host, port, ipv6) = split_host_and_port(authority)?;
    let decoded = decode_http_host(raw_host, ipv6)?;
    Some(HttpAuthority {
        raw_host: raw_host.to_string(),
        host: decoded.host,
        port: port.to_string(),
        has_userinfo,
        noncanonical_ipv4: decoded.noncanonical_ipv4,
    })
}

/// Brackets are an IPv6 literal only: the address must contain a `:`, and
/// the tail is a port or nothing. A name uses the first `:` as its port,
/// and that port is empty or `:` followed by ASCII digits. `].evil.net`
/// and `:80:90` are not ports.
fn split_host_and_port(authority: &str) -> Option<(&str, &str, bool)> {
    if let Some(inner) = authority.strip_prefix('[') {
        let (addr, tail) = inner.split_once(']')?;
        if addr.is_empty() || !addr.contains(':') {
            return None;
        }
        Some((addr, strict_port(tail)?, true))
    } else {
        match authority.split_once(':') {
            Some((host, _)) => Some((host, strict_port(&authority[host.len()..])?, false)),
            None => Some((authority, "", false)),
        }
    }
}

/// `""`, a bare `:`, or `:` plus one or more ASCII digits. A bare colon is
/// the default port (`example.com:/`, `[::1]:/`). Anything else is not a port.
fn strict_port(tail: &str) -> Option<&str> {
    if tail.is_empty() || tail == ":" {
        return Some("");
    }
    let digits = tail.strip_prefix(':')?;
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        Some(tail)
    } else {
        None
    }
}

struct DecodedHost {
    host: String,
    noncanonical_ipv4: bool,
}

/// One percent-decode. A leftover `%` is rejected. So is a decoded host the
/// file-host gate would refuse: a UNC-like string, a slash or backslash, a
/// bracket, a control or bidi character, whitespace, or an empty DNS label
/// (`a..b`, `.a`, `a..`). One trailing dot is an FQDN root and is kept. A
/// colon belongs only inside a bracketed IPv6 literal; anywhere else it is
/// a smuggled port. A name may only use hostname characters; an IPv6 literal
/// may only use hex, colon, and dot. A host that ends in a number is an IPv4
/// address: the canonical `a.b.c.d` form is what the card shows and what is
/// opened, and a numeric-looking host that does not parse is refused.
fn decode_http_host(raw: &str, ipv6: bool) -> Option<DecodedHost> {
    let host = percent_decode(raw)?;
    if host.is_empty() || host == "." || host.contains('%') || host_has_empty_label(&host) {
        return None;
    }
    if host_forbidden_for_file(&host) {
        return None;
    }
    if ipv6 {
        if !host.contains(':') || !ipv6_charset(&host) {
            return None;
        }
        return Some(DecodedHost {
            host,
            noncanonical_ipv4: false,
        });
    }
    if host.contains(':') {
        return None;
    }
    if ends_in_a_number(&host) {
        let canon = serialize_ipv4(parse_ipv4(&host)?);
        let noncanonical_ipv4 = canon != host;
        return Some(DecodedHost {
            host: canon,
            noncanonical_ipv4,
        });
    }
    if !host_name_charset(&host) {
        return None;
    }
    Some(DecodedHost {
        host,
        noncanonical_ipv4: false,
    })
}

/// WHATWG "ends in a number": the last label is decimal digits, or it parses
/// as an IPv4 number (`0x` plus hex). One trailing dot is ignored here, the
/// same way the IPv4 parser drops it.
fn ends_in_a_number(host: &str) -> bool {
    if host.is_empty() {
        return false;
    }
    let mut parts: Vec<&str> = host.split('.').collect();
    if parts.last().copied() == Some("") {
        parts.pop();
    }
    let Some(last) = parts.last().copied() else {
        return false;
    };
    if last.is_empty() {
        return false;
    }
    // Decimal digits, including a `0` octal spelling. A value that does not
    // fit in `u128` is still a number — the IPv4 parser then refuses it.
    if last.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    // `0x` / `0X` and hex digits. The `x` means this is not caught above, and
    // an overflowing `0xffffffff…` must not fall through as a domain name.
    let bytes = last.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'0' && (bytes[1] == b'x' || bytes[1] == b'X') {
        return bytes[2..].iter().all(|b| b.is_ascii_hexdigit());
    }
    parse_ipv4_number(last).is_some()
}

/// WHATWG IPv4 number: decimal, or `0x` hex, or a leading `0` meaning octal.
/// `Some(0)` for a bare `0x` / `0`. `None` when a digit is out of radix or the
/// value does not fit in `u128`. Overflow is still numeric: [`ends_in_a_number`]
/// recognises the `0x`/`0` shape, and [`parse_ipv4`] refuses it.
fn parse_ipv4_number(input: &str) -> Option<(u128, bool)> {
    if input.is_empty() {
        return None;
    }
    let bytes = input.as_bytes();
    let (rest, radix, validation) =
        if bytes.len() >= 2 && bytes[0] == b'0' && (bytes[1] == b'x' || bytes[1] == b'X') {
            (&input[2..], 16u32, true)
        } else if bytes.len() >= 2 && bytes[0] == b'0' {
            (&input[1..], 8u32, true)
        } else {
            (input, 10u32, false)
        };
    if rest.is_empty() {
        return Some((0, true));
    }
    let mut out = 0u128;
    for c in rest.chars() {
        let digit = match c {
            '0'..='9' => u32::from(c as u8 - b'0'),
            'a'..='f' if radix == 16 => u32::from(c as u8 - b'a') + 10,
            'A'..='F' if radix == 16 => u32::from(c as u8 - b'A') + 10,
            _ => return None,
        };
        if digit >= radix {
            return None;
        }
        out = out
            .checked_mul(u128::from(radix))?
            .checked_add(u128::from(digit))?;
    }
    Some((out, validation))
}

/// WHATWG IPv4 parser. One trailing dot is dropped. More than four parts,
/// a non-final part above 255, or a final part that does not fit in the
/// remaining bytes is failure. The last part fills the remaining octets.
fn parse_ipv4(host: &str) -> Option<u32> {
    let mut parts: Vec<&str> = host.split('.').collect();
    if parts.last().copied() == Some("") && parts.len() > 1 {
        parts.pop();
    }
    if parts.is_empty() || parts.len() > 4 {
        return None;
    }
    let mut numbers = Vec::with_capacity(parts.len());
    for part in &parts {
        let (n, _) = parse_ipv4_number(part)?;
        numbers.push(n);
    }
    let len = numbers.len();
    for (i, n) in numbers.iter().enumerate() {
        if i + 1 != len && *n > 255 {
            return None;
        }
    }
    let limit = 256u128.checked_pow((5 - len) as u32)?;
    if numbers[len - 1] >= limit {
        return None;
    }
    let mut ipv4 = numbers[len - 1];
    for (i, n) in numbers[..len - 1].iter().enumerate() {
        let factor = 256u128.checked_pow((3 - i) as u32)?;
        ipv4 = ipv4.checked_add(n.checked_mul(factor)?)?;
    }
    u32::try_from(ipv4).ok()
}

/// WHATWG IPv4 serializer: four decimal octets, no leading zeros.
fn serialize_ipv4(addr: u32) -> String {
    format!(
        "{}.{}.{}.{}",
        (addr >> 24) & 255,
        (addr >> 16) & 255,
        (addr >> 8) & 255,
        addr & 255
    )
}

/// The host a browser will actually use. IPv6 is returned decoded. A host
/// that ends in a number becomes dotted IPv4, or `None` when that parse fails.
/// Anything else is the percent-decoded string, so `2130706433` and `127.0.0.1`
/// compare equal and `apple.com` does not compare equal to `apple.com.evil.net`.
fn canonical_host(raw: &str, ipv6: bool) -> Option<String> {
    let host = percent_decode(raw)?;
    if host.is_empty() || host.contains('%') {
        return None;
    }
    if ipv6 || host.contains(':') {
        return Some(host);
    }
    if ends_in_a_number(&host) {
        return parse_ipv4(&host).map(serialize_ipv4);
    }
    Some(host)
}

/// Letters, digits, dot, hyphen, underscore, or a non-ASCII scalar. Quotes,
/// spaces, and shell metacharacters never reach `ShellExecuteW`.
fn host_name_charset(host: &str) -> bool {
    host.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') || !c.is_ascii())
}

/// Bracketed IPv6: hex, colons, and the dots of an embedded IPv4 tail.
fn ipv6_charset(host: &str) -> bool {
    host.chars()
        .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'))
}

/// Empty labels are `a..b` and a leading dot. One trailing dot is the FQDN
/// root (`example.com.`); a second dot (`example.com..`) is still empty.
fn host_has_empty_label(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    host.is_empty() || host.split('.').any(|label| label.is_empty())
}

/// Separators and controls the `file://` host check refuses, plus
/// [`crate::term::unc_or_device`]. A decoded `http(s)` host is not a file
/// path, but `\\server\share`, `//server/share`, a backslash, or a bracket
/// is not a hostname either. Brackets belong around an IPv6 literal, not
/// inside the decoded address.
fn host_forbidden_for_file(host: &str) -> bool {
    host.chars().any(|c| {
        c.is_whitespace()
            || is_forbidden(c)
            || matches!(c, '/' | '\\' | '@' | '?' | '#' | '[' | ']')
    }) || crate::term::unc_or_device(host)
}

/// A label that starts with `xn--`, in either case. Checked on the raw
/// host and again after percent-decoding.
fn host_has_puny_label(host: &str) -> bool {
    host.split('.').any(|label| {
        let bytes = label.as_bytes();
        bytes.len() >= 4 && bytes[..4].eq_ignore_ascii_case(b"xn--")
    })
}

/// One DNS label is at most 63 octets. A host longer than this no longer
/// fits a status line that keeps the left-hand side, so the registrable
/// suffix would be the part that disappears.
const SILENT_HOST_MAX_CHARS: usize = 64;
/// `www.login.microsoft.com` is four labels. Deeper than that is padding in
/// front of the real suffix.
const SILENT_HOST_MAX_LABELS: usize = 4;
/// Joined hover text (`scheme://host` plus the path) is at most this many
/// characters. The path itself is cut at 80. Past the budget, the host
/// loses characters from the left so the registrable suffix stays.
const TOOLTIP_HOST_CHARS: usize = 200;

/// Userinfo, a non-ASCII host, any `%` in the raw host, an `xn--` label, a
/// non-canonical IPv4 spelling, or a host too long or too deep to leave
/// silent. OSC 8 can paint any label over the URL, so with no card the
/// tooltip is the only place the real host appears.
fn host_needs_confirm(auth: &HttpAuthority) -> bool {
    auth.has_userinfo
        || auth.noncanonical_ipv4
        || !auth.host.is_ascii()
        || auth.raw_host.contains('%')
        || host_has_puny_label(&auth.raw_host)
        || host_has_puny_label(&auth.host)
        || host_too_long_for_silent_open(&auth.host)
}

/// Longer than [`SILENT_HOST_MAX_CHARS`], or more than
/// [`SILENT_HOST_MAX_LABELS`] labels. One trailing dot is the DNS root and
/// is not an extra label.
fn host_too_long_for_silent_open(host: &str) -> bool {
    if host.chars().count() > SILENT_HOST_MAX_CHARS {
        return true;
    }
    let bare = host.strip_suffix('.').unwrap_or(host);
    bare.split('.').filter(|label| !label.is_empty()).count() > SILENT_HOST_MAX_LABELS
}

/// The name the card shows. ASCII stays as decoded. Anything else is
/// punycode, or `None` when a label cannot be encoded.
fn display_host(host: &str) -> Option<String> {
    if host.is_ascii() {
        Some(host.to_string())
    } else {
        match punycode_host(host) {
            Some(ascii) if ascii.is_ascii() => Some(ascii),
            _ => None,
        }
    }
}

/// RFC 3492 punycode of one label, without the `xn--` prefix.
/// ASCII letters are lowercased first. Overflow yields `None`.
fn punycode_encode(input: &str) -> Option<String> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    const SKEW: u32 = 38;
    const DAMP: u32 = 700;
    const INITIAL_BIAS: u32 = 72;
    const INITIAL_N: u32 = 128;

    fn adapt(mut delta: u32, numpoints: u32, first: bool) -> u32 {
        delta /= if first { DAMP } else { 2 };
        delta += delta / numpoints;
        let mut k = 0u32;
        while delta > ((BASE - TMIN) * TMAX) / 2 {
            delta /= BASE - TMIN;
            k += BASE;
        }
        k + ((BASE - TMIN + 1) * delta) / (delta + SKEW)
    }

    fn digit(d: u32) -> char {
        if d < 26 {
            char::from(b'a' + d as u8)
        } else {
            char::from(b'0' + (d - 26) as u8)
        }
    }

    let cps: Vec<u32> = input
        .chars()
        .map(|c| {
            if c.is_ascii_uppercase() {
                c.to_ascii_lowercase() as u32
            } else {
                c as u32
            }
        })
        .collect();
    let mut out = String::new();
    let mut basic = 0u32;
    for &c in &cps {
        if c < 128 {
            out.push(char::from_u32(c)?);
            basic += 1;
        }
    }
    let len = cps.len() as u32;
    if basic > 0 && basic < len {
        out.push('-');
    }
    let mut n = INITIAL_N;
    let mut delta = 0u32;
    let mut bias = INITIAL_BIAS;
    let mut h = basic;
    while h < len {
        let m = cps.iter().copied().filter(|&c| c >= n).min()?;
        let gap = m.checked_sub(n)?;
        delta = delta.checked_add(gap.checked_mul(h + 1)?)?;
        n = m;
        for &c in &cps {
            if c < n {
                delta = delta.checked_add(1)?;
            } else if c == n {
                let mut q = delta;
                let mut k = BASE;
                loop {
                    let t = if k <= bias {
                        TMIN
                    } else if k >= bias.saturating_add(TMAX) {
                        TMAX
                    } else {
                        k - bias
                    };
                    if q < t {
                        break;
                    }
                    let base_t = BASE - t;
                    out.push(digit(t + (q - t) % base_t));
                    q = (q - t) / base_t;
                    k = k.saturating_add(BASE);
                }
                out.push(digit(q));
                bias = adapt(delta, h + 1, h == basic);
                delta = 0;
                h += 1;
            }
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    Some(out)
}

fn punycode_label(label: &str) -> Option<String> {
    if label.is_empty() {
        return None;
    }
    if label.is_ascii() {
        Some(label.to_ascii_lowercase())
    } else {
        punycode_encode(label).map(|body| format!("xn--{body}"))
    }
}

/// Each dot-label encoded. `None` when a label is empty or the encoder overflows.
fn punycode_host(host: &str) -> Option<String> {
    let mut labels = Vec::new();
    for label in host.split('.') {
        labels.push(punycode_label(label)?);
    }
    Some(labels.join("."))
}

/// Replace the host of an `http(s)` URI, keeping userinfo, port, path,
/// query, and fragment. `None` when the authority is not a host plus a
/// strict port: a `]` counts only when the authority starts with `[`, and
/// the port is the first `:` after that host.
fn rewrite_host(uri: &str, ascii_host: &str) -> Option<String> {
    let scheme = scheme_name(uri)?;
    let after = &uri[scheme.len()..];
    let rest = after.strip_prefix("://")?;
    let hostport = rest.split(['/', '?', '#']).next().unwrap_or("");
    let suffix = &rest[hostport.len()..];
    let (userinfo, host_and_port) = if let Some(at) = hostport.rfind('@') {
        (&hostport[..=at], &hostport[at + 1..])
    } else {
        ("", hostport)
    };
    // `]` is the end of an IPv6 literal, and only then. The port is the
    // first `:` after the host — the tail after `]`, or the first `:` in
    // a name — and it has to be empty or digits. `:80:90` stays one tail
    // and is rejected, instead of the last colon winning.
    let port = if host_and_port.starts_with('[') {
        let end = host_and_port.find(']')?;
        strict_port(&host_and_port[end + 1..])?
    } else {
        match host_and_port.find(':') {
            Some(idx) => strict_port(&host_and_port[idx..])?,
            None => "",
        }
    };
    let mut out = String::new();
    out.push_str(&uri[..scheme.len()]);
    out.push_str("://");
    out.push_str(userinfo);
    if ascii_host.contains(':') {
        out.push('[');
        out.push_str(ascii_host);
        out.push(']');
    } else {
        out.push_str(ascii_host);
    }
    out.push_str(port);
    out.push_str(suffix);
    Some(out)
}

/// Scheme, authority split, and the raw host (brackets and port removed).
fn split_uri_authority(uri: &str) -> Option<(&str, &str, bool)> {
    let scheme = scheme_name(uri)?;
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")) {
        return None;
    }
    let rest = uri[scheme.len()..].strip_prefix("://")?;
    if uri.contains('\\') || rest.is_empty() {
        return None;
    }
    let hostport = rest.split(['/', '?', '#']).next().unwrap_or("");
    if hostport.is_empty() {
        return None;
    }
    let authority = hostport.rsplit('@').next().unwrap_or(hostport);
    split_host_and_port(authority)
}

/// The opened URI's canonical host is the card's canonical host, and the
/// port strings match. Both sides go through the IPv4 parser, so a re-split
/// of `2130706433` is not treated as equal to a card that says `apple.com`,
/// and it is treated as equal to a card that says `127.0.0.1`.
fn opened_matches_card(opened: &str, shown: &str, port: &str) -> bool {
    let Some((raw_host, opened_port, ipv6)) = split_uri_authority(opened) else {
        return false;
    };
    if opened_port != port {
        return false;
    }
    let Some(opened_canon) = canonical_host(raw_host, ipv6) else {
        return false;
    };
    let Some(shown_canon) = canonical_host(shown, shown.contains(':')) else {
        return false;
    };
    opened_canon == shown_canon
}

/// Card body for a host confirm. The host is a line of its own and is never
/// shortened: a long name keeps its registrable suffix. Only the path, query,
/// and fragment are elided, and from the right.
pub fn confirm_card_shown(host: &str, uri: &str) -> String {
    let path = path_query_of(uri);
    if path.is_empty() {
        return host.to_string();
    }
    let path = preview(&path, 80);
    format!("{host}\n{path}")
}

fn path_query_of(uri: &str) -> String {
    let Some(scheme) = scheme_name(uri) else {
        return String::new();
    };
    let after = &uri[scheme.len()..];
    let Some(rest) = after.strip_prefix("://") else {
        return String::new();
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    rest[authority.len()..].to_string()
}

/// The authority's `userinfo@`, or empty when there is none.
fn userinfo_of(uri: &str) -> String {
    let Some(scheme) = scheme_name(uri) else {
        return String::new();
    };
    let Some(rest) = uri[scheme.len()..].strip_prefix("://") else {
        return String::new();
    };
    let hostport = rest.split(['/', '?', '#']).next().unwrap_or("");
    match hostport.rfind('@') {
        Some(at) => hostport[..=at].to_string(),
        None => String::new(),
    }
}

/// Keep the end of `text`. The leading `…` counts toward `max_chars`.
fn elide_left_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let keep = max_chars - 1;
    let tail: String = text.chars().skip(count - keep).collect();
    format!("…{tail}")
}

/// Keep the start of `text`. The trailing `…` counts toward `max_chars`.
fn elide_right_text(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars == 0 {
        return String::new();
    }
    let keep = max_chars - 1;
    let head: String = text.chars().take(keep).collect();
    format!("{head}…")
}

/// `preview`, then a hard cap. `preview` adds its ellipsis after the budget,
/// which would make an 80-character path 81 characters.
fn cut_visible(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let shown = preview(raw, max_chars);
    if shown.chars().count() <= max_chars {
        return shown;
    }
    let mut out: String = shown.chars().take(max_chars - 1).collect();
    if !out.ends_with('…') {
        out.push('…');
    }
    out
}

/// Joined hover text is at most [`TOOLTIP_HOST_CHARS`]. The path is already
/// at most 80. A host that still does not fit loses characters from the
/// left, so the registrable suffix stays; the path then yields room.
fn cap_parts(mut host: String, mut rest: String) -> StatusParts {
    let rest_n = rest.chars().count();
    let host_budget = TOOLTIP_HOST_CHARS.saturating_sub(rest_n.min(TOOLTIP_HOST_CHARS));
    if host.chars().count() > host_budget {
        host = elide_left_text(&host, host_budget);
    }
    let room = TOOLTIP_HOST_CHARS.saturating_sub(host.chars().count());
    if rest.chars().count() > room {
        rest = elide_right_text(&rest, room);
    }
    StatusParts { host, rest }
}

/// Hover parts for an http(s) URI. `host` is `scheme://host[:port]` (brackets
/// around an IPv6 literal) using the host that will actually be opened.
/// `rest` is the path, and a userinfo disclosure after the real host so a
/// long path cannot cover `good.com@evil.com`.
pub(crate) fn host_tooltip(uri: &str) -> StatusParts {
    let Some(auth) = http_authority(uri) else {
        return cap_parts(String::new(), cut_visible(uri, TOOLTIP_HOST_CHARS));
    };
    let shown = display_host(&auth.host).unwrap_or_else(|| auth.host.clone());
    let scheme = scheme_name(uri).unwrap_or("https");
    let name = if shown.contains(':') {
        format!("[{shown}]")
    } else {
        shown.clone()
    };
    let host = format!("{scheme}://{name}{}", auth.port);
    let path = cut_visible(&path_query_of(uri), 80);
    let rest = if auth.has_userinfo {
        let userinfo = userinfo_of(uri);
        format!(" — {userinfo}{name}{path}")
    } else {
        path
    };
    cap_parts(host, rest)
}

/// Fit a hover line to `columns`. The host is kept whole, and loses
/// characters from the left only when the host alone is wider than the
/// pane. The path loses characters from the right.
pub(crate) fn fit_status_bar(parts: &StatusParts, columns: usize) -> StatusParts {
    if columns == 0 {
        return StatusParts {
            host: String::new(),
            rest: String::new(),
        };
    }
    let host_n = parts.host.chars().count();
    let host = if host_n > columns {
        elide_left_text(&parts.host, columns)
    } else {
        parts.host.clone()
    };
    let room = columns.saturating_sub(host.chars().count());
    let rest = elide_right_text(&parts.rest, room);
    StatusParts { host, rest }
}

/// Allowlist. The `Ok` string is exactly what `ShellExecuteW` receives:
/// the URI for http(s), the local path for `file`.
pub fn plan_uri(uri: &str) -> Action {
    if let Some(reason) = uri_shape_bad(uri) {
        return refuse(reason, uri);
    }
    let Some(scheme) = scheme_name(uri) else {
        return refuse(RefuseReason::Scheme, uri);
    };
    if scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https") {
        match http_authority(uri) {
            Some(auth) => {
                let Some(shown) = display_host(&auth.host) else {
                    return refuse(RefuseReason::Scheme, uri);
                };
                let confirm = host_needs_confirm(&auth);
                // A percent-encoded, non-ASCII, or non-canonical IPv4 host
                // is opened as the name on the card. The raw `%HH` form and
                // `2130706433` / `0x7f.1` never reach the browser. Userinfo
                // and a plain `xn--` label keep the original URI; the card
                // already shows the host.
                let opened = if auth.noncanonical_ipv4
                    || !auth.host.is_ascii()
                    || auth.raw_host.contains('%')
                {
                    let Some(opened) = rewrite_host(uri, &shown) else {
                        return refuse(RefuseReason::Scheme, uri);
                    };
                    opened
                } else {
                    uri.to_string()
                };
                // The host on the card is the host the browser will open.
                if !opened_matches_card(&opened, &shown, &auth.port) {
                    return refuse(RefuseReason::Scheme, uri);
                }
                if confirm {
                    Action::Confirm {
                        uri: opened,
                        host: shown,
                    }
                } else {
                    Action::Browse(opened)
                }
            }
            None => refuse(RefuseReason::Scheme, uri),
        }
    } else if scheme.eq_ignore_ascii_case("file") {
        match file_uri_path(uri) {
            Some(path) => plan_local_open(&path),
            None => refuse(RefuseReason::BadFile, uri),
        }
    } else {
        refuse(RefuseReason::Scheme, uri)
    }
}

/// Bytes of an OSC 8 span's visible text kept for the host comparison.
const OSC_SHOWN_MAX: usize = 512;

/// NEW-07: an OSC 8 link whose VISIBLE text names a web address for a
/// different host than the one it opens (`https://bank.example` drawn,
/// `https://evil.example` attached) waits for the host card instead of
/// opening on Ctrl+click. The card shows the real host. Every
/// whitespace-separated word of the text is checked (`Login: paypal.com`),
/// with wrapping punctuation stripped. Text that names no address ("click
/// here", a file name) changes nothing: that is ordinary hyperlinking, and
/// the hover status already names the target. This is a heuristic — text
/// drawn OUTSIDE the span is not seen — not a guarantee.
pub fn plan_osc(uri: &str, shown: &str) -> Action {
    let action = plan_uri(uri);
    let Action::Browse(opened) = &action else {
        return action;
    };
    let Some(target) = http_authority(opened).and_then(|a| display_host(&a.host)) else {
        return action;
    };
    let mismatch = shown
        .split_whitespace()
        .filter_map(visible_url_host)
        .any(|visible| !same_site_host(&visible, &target));
    if !mismatch {
        return action;
    }
    Action::Confirm {
        uri: opened.clone(),
        host: target,
    }
}

/// Top-level domains read as a web address even with no `www.` and no path
/// (`paypal.com`). Kept to names that are not also common file extensions,
/// so `README.md`, `setup.py` or `notes.sh` never count.
const WEB_TLDS: &[&str] = &[
    "com", "net", "org", "edu", "gov", "mil", "int", "io", "co", "ai", "app", "dev", "info", "biz",
    "xyz", "online", "site", "shop", "store", "tech", "cloud", "me", "tv", "uk", "us", "ca", "au",
    "de", "fr", "nl", "ru", "cn", "jp", "in", "br", "sa", "ae", "eg", "qa", "kw", "om", "bh", "jo",
    "ma", "dz", "tn", "iq", "tr", "ir", "pk",
];

/// The host of one visible word when it reads as a web address: an
/// `http(s)://` URL, a `www.` name, a `name.tld/path`, or a bare
/// `name.tld` with a well-known web TLD. Wrapping punctuation is ignored.
fn visible_url_host(word: &str) -> Option<String> {
    let t = word.trim_matches(|c: char| {
        matches!(
            c,
            '(' | ')'
                | '<'
                | '>'
                | '['
                | ']'
                | '{'
                | '}'
                | '"'
                | '\''
                | '`'
                | ','
                | ';'
                | '!'
                | '«'
                | '»'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '،'
                | '؛'
        )
    });
    let t = t.strip_suffix(['.', ':', '?']).unwrap_or(t);
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    let candidate = if lower.starts_with("http://") || lower.starts_with("https://") {
        t.to_string()
    } else {
        let host_part = t.split(['/', '?', '#']).next().unwrap_or(t);
        let host_only = host_part.rsplit_once(':').map_or(host_part, |(h, _)| h);
        let labels: Vec<&str> = host_only.split('.').collect();
        let tld = labels
            .last()
            .map(|l| l.to_ascii_lowercase())
            .unwrap_or_default();
        let tld_ok = tld.len() >= 2 && tld.chars().all(|c| c.is_alphabetic());
        let labels_ok = labels.len() >= 2
            && labels
                .iter()
                .all(|l| !l.is_empty() && l.chars().all(|c| c.is_alphanumeric() || c == '-'));
        // a bare `name.ext` is too often a file name (README.md is also a
        // Moldovan domain), so it reads as an address only with a `www.`
        // prefix, a path after the host, or a well-known web TLD
        let addressy = lower.starts_with("www.")
            || t.len() > host_part.len()
            || WEB_TLDS.contains(&tld.as_str());
        if !(tld_ok && labels_ok && addressy) {
            return None;
        }
        format!("https://{t}")
    };
    http_authority(&candidate).and_then(|a| display_host(&a.host))
}

/// Hosts compared the way a reader would: case, a trailing dot and a
/// leading `www.` do not count as a difference.
fn same_site_host(a: &str, b: &str) -> bool {
    let norm = |h: &str| {
        let h = h.trim_end_matches('.').to_ascii_lowercase();
        h.strip_prefix("www.").map(str::to_string).unwrap_or(h)
    };
    norm(a) == norm(b)
}

/// Association-open of a local file URI, as an intent. `exists` and 8.3
/// expansion run later in [`settle`], on the link thread. Only the
/// document/media allowlist may become [`Action::OpenPath`]; every other
/// extension, including none, is [`Action::Reveal`].
fn plan_local_open(path: &str) -> Action {
    if crate::term::unc_or_device(path) {
        return refuse(RefuseReason::BadFile, path);
    }
    if is_allowlisted(path) {
        Action::OpenPath(path.to_string())
    } else {
        Action::Reveal(path.to_string())
    }
}

/// What [`settle`] learned about a local path on disk. A plain `bool` from
/// a test probe converts: `true` is present, `false` is missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Probe {
    Present,
    Missing,
    /// On a mapped network drive, or reached through a symlink or junction
    /// that leaves the local drives. Refused, never revealed: Explorer would
    /// open the share just as the file's association would.
    NotLocal,
}

impl From<bool> for Probe {
    fn from(present: bool) -> Self {
        if present {
            Probe::Present
        } else {
            Probe::Missing
        }
    }
}

fn local_file_probe(path: &str) -> Probe {
    // A UNC stat opens SMB. Refuse that even if a caller skipped the gate.
    if crate::term::unc_or_device(path) {
        return Probe::NotLocal;
    }
    // A junction in any component can still point at a share, and `exists`
    // would follow it. The walk reads each link's target without following
    // it; only a path that stays local is stat'd.
    match crate::localpath::walk_live(path) {
        crate::localpath::Walk::NotLocal => Probe::NotLocal,
        crate::localpath::Walk::Missing => Probe::Missing,
        crate::localpath::Walk::Local => Probe::from(Path::new(path).exists()),
    }
}

fn plan_file(
    path: &str,
    line: u32,
    col: Option<u32>,
    cwd: Option<&str>,
    editor: Option<&str>,
) -> Action {
    if path.is_empty() {
        return refuse(RefuseReason::Empty, path);
    }
    if path.len() > MAX_TARGET || path.chars().any(is_forbidden) {
        let reason = if path.len() > MAX_TARGET {
            RefuseReason::TooLong
        } else {
            RefuseReason::ControlOrBidi
        };
        return refuse(reason, path);
    }
    if let Some(scheme) = scheme_name(path) {
        if !scheme.eq_ignore_ascii_case("file") {
            return refuse(RefuseReason::Scheme, path);
        }
    }
    let Some(full) = resolve_against_cwd(path, cwd) else {
        return refuse(RefuseReason::BadFile, path);
    };
    // `path:line` never association-opens the file. A shell template is
    // refused before any disk check, so a missing file cannot hide `cmd /c`.
    // Whether the file exists is [`settle`]'s job, on the link thread.
    let configured = editor.map(str::trim).filter(|s| !s.is_empty());
    if let Some(template) = configured {
        match expand_editor(template, &full, Some(line), col) {
            Some(argv) if !is_shell_program(&argv[0]) => Action::Edit { argv, path: full },
            _ => refuse(RefuseReason::Editor, template),
        }
    } else {
        Action::EditDefault {
            path: full,
            line,
            col,
        }
    }
}

/// The editor action for a local file Bayan itself chose (the SSH config and
/// config.json the empty states offer). No pane cwd and no link scheme: the
/// path is already absolute. A configured editor is used; otherwise `settle`
/// looks for one and falls back to revealing the file.
pub fn edit_local(path: &str, line: u32, editor: Option<&str>) -> Action {
    plan_file(path, line, None, None, editor)
}

fn is_shell_program(prog: &str) -> bool {
    let base = prog.rsplit(['\\', '/']).next().unwrap_or(prog);
    let base = base.to_ascii_lowercase();
    let base = base.strip_suffix(".exe").unwrap_or(&base);
    matches!(
        base,
        "cmd"
            | "powershell"
            | "pwsh"
            | "bash"
            | "sh"
            | "wsl"
            | "fish"
            | "mshta"
            | "wscript"
            | "cscript"
            | "rundll32"
            | "regsvr32"
            | "msiexec"
            | "mmc"
            | "hh"
    )
}

/// Extensions `ShellExecuteW` `"open"` may receive. Source files are not
/// here: a `path:line` link goes to the editor, and a bare `file` URI of
/// a source file is revealed. `.svg` and `.csv` are revealed too.
const ALLOWED_EXTS: &[&str] = &[
    ".txt", ".md", ".log", ".json", ".pdf", ".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp",
];

/// Filename used for the extension check. Trailing dots and spaces are
/// ignored the way Windows ignores them. A colon in the leaf is an
/// alternate data stream (`a.txt:evil.exe`); it matches no allowlisted
/// extension, and [`crate::term::accept_local_cwd`] rejects the path.
fn leaf_for_extension(path: &str) -> String {
    let file = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let file = file.trim_end_matches([' ', '.']);
    if file.contains(':') {
        return String::new();
    }
    file.to_ascii_lowercase()
}

fn ext_matches(leaf: &str, ext: &str) -> bool {
    leaf.len() > ext.len() && leaf.ends_with(ext)
}

fn is_allowlisted(path: &str) -> bool {
    let leaf = leaf_for_extension(path);
    ALLOWED_EXTS.iter().any(|ext| ext_matches(&leaf, ext))
}

fn has_short_component(path: &str) -> bool {
    path.split(['\\', '/']).any(|comp| comp.contains('~'))
}

/// `GetLongPathNameW` returns `\\?\` paths. `\\?\UNC\…` becomes a UNC
/// (`\\…`), which the local-drive gate then refuses. `\\?\C:\…` drops the prefix.
fn strip_verbatim(path: &str) -> String {
    let lower = path.to_ascii_lowercase();
    if lower.starts_with(r"\\?\unc\") {
        format!(r"\\{}", &path[r"\\?\UNC\".len()..])
    } else if lower.starts_with(r"\\?\") {
        path[r"\\?\".len()..].to_string()
    } else {
        path.to_string()
    }
}

/// Expand an 8.3 name when the file is already known to exist. `None`
/// means the name could not be expanded; a `~` component in that case is
/// revealed rather than association-opened.
fn win_long_path(path: &str) -> Option<String> {
    #[cfg(windows)]
    {
        use std::ffi::{OsStr, OsString};
        use std::os::windows::ffi::{OsStrExt, OsStringExt};
        use windows_sys::Win32::Storage::FileSystem::GetLongPathNameW;
        let wide: Vec<u16> = OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let mut buf = vec![0u16; 32_768];
        // SAFETY: `wide` is NUL-terminated, and the length passed is `buf`'s
        // own, so the write stays in bounds.
        let n = unsafe { GetLongPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
        if n == 0 || n as usize >= buf.len() {
            return None;
        }
        let os = OsString::from_wide(&buf[..n as usize]);
        Some(strip_verbatim(&os.to_string_lossy()))
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        None
    }
}

enum DiskPath {
    /// Re-classify by the allowlist (the long path, when expansion worked).
    Ready(String),
    /// A `~` component that could not be expanded. Always reveal.
    ForceReveal(String),
}

fn prepare_disk<E, P, L>(path: &str, exists: &E, long_path: &L) -> Result<DiskPath, Action>
where
    E: Fn(&str) -> P,
    P: Into<Probe>,
    L: Fn(&str) -> Option<String>,
{
    let Some(path) = crate::term::accept_local_cwd(path) else {
        return Err(refuse(RefuseReason::BadFile, path));
    };
    if crate::term::unc_or_device(&path) {
        return Err(refuse(RefuseReason::BadFile, &path));
    }
    match exists(&path).into() {
        Probe::Present => {}
        // Not revealed either: Explorer would follow the link to the share.
        Probe::NotLocal => return Err(refuse(RefuseReason::NotLocal, &path)),
        Probe::Missing if has_short_component(&path) => return Ok(DiskPath::ForceReveal(path)),
        Probe::Missing => return Err(refuse(RefuseReason::Missing, &path)),
    }
    match long_path(&path) {
        Some(long) => {
            let long = strip_verbatim(&long);
            let Some(long) = crate::term::accept_local_cwd(&long) else {
                return Err(refuse(RefuseReason::BadFile, &long));
            };
            if crate::term::unc_or_device(&long) {
                return Err(refuse(RefuseReason::BadFile, &long));
            }
            Ok(DiskPath::Ready(long))
        }
        None if has_short_component(&path) => Ok(DiskPath::ForceReveal(path)),
        None => Ok(DiskPath::Ready(path)),
    }
}

fn classify_open(path: String) -> Action {
    if is_allowlisted(&path) {
        Action::OpenPath(path)
    } else {
        Action::Reveal(path)
    }
}

fn rewrite_edit_path(argv: Vec<String>, from: &str, to: &str) -> Vec<String> {
    if from == to {
        argv
    } else {
        argv.into_iter().map(|arg| arg.replace(from, to)).collect()
    }
}

fn settle_edit_default<E, P, L, C>(
    path: String,
    line: u32,
    col: Option<u32>,
    exists: &E,
    long_path: &L,
    code_exe: &C,
    confirm_if_missing: bool,
) -> Action
where
    E: Fn(&str) -> P,
    P: Into<Probe>,
    L: Fn(&str) -> Option<String>,
    C: Fn() -> Option<String>,
{
    let path = match prepare_disk(&path, exists, long_path) {
        Ok(DiskPath::ForceReveal(path)) => return Action::Reveal(path),
        Ok(DiskPath::Ready(path)) => path,
        Err(refusal) => return refusal,
    };
    // Still never association-open. No trusted editor means reveal, unless
    // this is an elevated window: then the caller shows the path and waits.
    if let Some(exe) = code_exe() {
        let exe = exe.trim();
        if !exe.is_empty() && !is_shell_program(exe) {
            if let Some(mut argv) =
                expand_editor("code -g {file}:{line}:{col}", &path, Some(line), col)
            {
                argv[0] = exe.to_string();
                return Action::Edit { argv, path };
            }
        }
    }
    if confirm_if_missing {
        return Action::Confirm {
            uri: path.clone(),
            host: path,
        };
    }
    Action::Reveal(path)
}

/// Apply `exists` and 8.3 expansion, then the allowlist, off the UI thread.
/// `long_path` returns the expanded path (already without a `\\?\` prefix,
/// or with one — it is stripped). `None` means expansion failed.
pub fn settle<E, P, L, C>(action: Action, exists: E, long_path: L, code_exe: C) -> Action
where
    E: Fn(&str) -> P,
    P: Into<Probe>,
    L: Fn(&str) -> Option<String>,
    C: Fn() -> Option<String>,
{
    settle_choosing(action, exists, long_path, code_exe, false)
}

fn settle_choosing<E, P, L, C>(
    action: Action,
    exists: E,
    long_path: L,
    code_exe: C,
    confirm_if_missing: bool,
) -> Action
where
    E: Fn(&str) -> P,
    P: Into<Probe>,
    L: Fn(&str) -> Option<String>,
    C: Fn() -> Option<String>,
{
    match action {
        Action::OpenPath(path) | Action::Reveal(path) => {
            match prepare_disk(&path, &exists, &long_path) {
                Ok(DiskPath::ForceReveal(path)) => Action::Reveal(path),
                Ok(DiskPath::Ready(path)) => classify_open(path),
                Err(refusal) => refusal,
            }
        }
        Action::Edit { argv, path } => match prepare_disk(&path, &exists, &long_path) {
            Err(refusal) => refusal,
            Ok(DiskPath::ForceReveal(path)) => Action::Reveal(path),
            Ok(DiskPath::Ready(full)) => {
                let argv = rewrite_edit_path(argv, &path, &full);
                Action::Edit { argv, path: full }
            }
        },
        Action::EditDefault { path, line, col } => settle_edit_default(
            path,
            line,
            col,
            &exists,
            &long_path,
            &code_exe,
            confirm_if_missing,
        ),
        other => other,
    }
}

pub fn settle_live(action: Action, elevated: bool) -> Action {
    if elevated {
        // A Program Files executable can still load per-user extensions or
        // associations. Until an unelevated broker is verified, fail closed
        // before probing/launching any external target. Normal windows keep
        // the complete link/editor behavior below.
        match action {
            Action::Browse(uri)
            | Action::OpenPath(uri)
            | Action::Reveal(uri)
            | Action::Edit { path: uri, .. }
            | Action::EditDefault { path: uri, .. }
            | Action::Confirm { uri, .. } => refuse(RefuseReason::PrivilegedOpen, &uri),
            refusal @ Action::Refuse { .. } => refusal,
        }
    } else {
        settle(action, local_file_probe, win_long_path, || {
            code_exe(false).map(|p| p.to_string_lossy().into_owned())
        })
    }
}

/// Apartment COM, before `ShellExecuteW`. Called on the `bayan-link` thread.
pub fn init_link_thread() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        // SAFETY: the reserved pointer must be null. Called once per link
        // thread, and a repeat init only returns S_FALSE.
        unsafe {
            let _hr = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        }
    }
}

/// What Enter does with a confirm card. Chosen when the card is built.
/// Enter does not look at the link text again: `HTTPS://` is still a
/// browser URI, and a missing-editor path is never reclassified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfirmOpen {
    /// `ShellExecuteW` of this URI. The scheme was already accepted.
    Browse(String),
    /// `explorer.exe /select` only. The caller must not pass this through
    /// [`settle`]: that would turn `config.json` into an association open.
    RevealOnly(String),
}

/// `http` or `https`, in any case. `plan_uri` keeps the scheme as written.
pub fn is_browser_uri(uri: &str) -> bool {
    scheme_name(uri).is_some_and(|scheme| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    })
}

/// A host-confirm card. A browser URI is stored as [`ConfirmOpen::Browse`]
/// so Enter does not match the scheme again. Anything else is reveal-only.
pub fn confirm_open_from_uri(uri: &str) -> ConfirmOpen {
    if is_browser_uri(uri) {
        ConfirmOpen::Browse(uri.to_string())
    } else {
        ConfirmOpen::RevealOnly(uri.to_string())
    }
}

/// The action Enter performs. [`ConfirmOpen::RevealOnly`] stays `Reveal`.
pub fn confirm_enter(open: &ConfirmOpen) -> Action {
    match open {
        ConfirmOpen::Browse(uri) => Action::Browse(uri.clone()),
        ConfirmOpen::RevealOnly(path) => Action::Reveal(path.clone()),
    }
}

/// Whether Enter's action may go through [`settle`]. Reveal-only must not.
pub fn confirm_enter_settles(open: &ConfirmOpen) -> bool {
    matches!(open, ConfirmOpen::Browse(_))
}

/// `explorer.exe` under `windows_dir`. That directory is the result of
/// `GetWindowsDirectoryW`, never `WINDIR`. A path that is not a local
/// directory named `Windows` falls back to `C:\Windows\explorer.exe`.
pub fn explorer_exe(windows_dir: Option<&str>) -> String {
    const FALLBACK: &str = r"C:\Windows\explorer.exe";
    let Some(dir) = windows_dir.map(str::trim).filter(|s| !s.is_empty()) else {
        return FALLBACK.to_string();
    };
    let Some(norm) = crate::term::accept_local_cwd(dir) else {
        return FALLBACK.to_string();
    };
    let leaf = norm.rsplit('\\').next().unwrap_or("");
    if leaf.eq_ignore_ascii_case("Windows") {
        format!(r"{norm}\explorer.exe")
    } else {
        FALLBACK.to_string()
    }
}

/// Absolute `explorer.exe` from `GetWindowsDirectoryW`. `WINDIR` is not
/// read. A failed call uses `C:\Windows\explorer.exe`.
pub fn explorer_program() -> String {
    explorer_exe(windows_directory().as_deref())
}

#[cfg(windows)]
fn windows_directory() -> Option<String> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW;
    let mut buf = [0u16; 260];
    // SAFETY: the length passed is `buf`'s own, so the write stays inside it.
    // Zero, or a length that does not fit, falls back to `C:\Windows`
    // instead of reading `WINDIR`.
    let n = unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32) };
    if n == 0 || n as usize >= buf.len() {
        return None;
    }
    Some(
        std::ffi::OsString::from_wide(&buf[..n as usize])
            .to_string_lossy()
            .into_owned(),
    )
}

#[cfg(not(windows))]
fn windows_directory() -> Option<String> {
    None
}

/// One raw argument: `/select,"<path>"`. The path has already rejected
/// comma and quote, so this cannot break out of the quotes.
pub fn select_arg(path: &str) -> String {
    format!(r#"/select,"{path}""#)
}

pub fn spawn_reveal(path: &str) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new(explorer_program());
        cmd.raw_arg(select_arg(path));
        cmd.stdin(std::process::Stdio::null());
        cmd.stdout(std::process::Stdio::null());
        cmd.stderr(std::process::Stdio::null());
        cmd.spawn()?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "explorer",
        ))
    }
}

/// Browse, association-open, editor, and explorer run off the UI thread.
/// A refusal and a confirm card are decided on it. [`Action::EditDefault`]
/// is included so `exists` and `find_code_exe` run on the link thread.
pub fn runs_off_ui_thread(action: &Action) -> bool {
    matches!(
        action,
        Action::Browse(_)
            | Action::OpenPath(_)
            | Action::Reveal(_)
            | Action::Edit { .. }
            | Action::EditDefault { .. }
    )
}

pub fn perform_open(action: &Action) -> bool {
    match action {
        Action::Browse(target) | Action::OpenPath(target) => shell_execute(target),
        Action::Reveal(path) => spawn_reveal(path).is_ok(),
        Action::Edit { argv, .. } => spawn_editor(argv).is_ok(),
        Action::EditDefault { .. } | Action::Confirm { .. } | Action::Refuse { .. } => false,
    }
}

/// Enter on a userinfo card opens. Enter on a refusal dismisses. Esc
/// always dismisses. Any other key is ignored, so it is not typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardDecision {
    Ignore,
    Dismiss,
    Open,
}

pub fn card_decision(enter: bool, escape: bool, may_open: bool) -> CardDecision {
    if escape {
        CardDecision::Dismiss
    } else if enter && may_open {
        CardDecision::Open
    } else if enter {
        CardDecision::Dismiss
    } else {
        CardDecision::Ignore
    }
}

/// Title prefix. The confirm card and the refuse card do not share one.
pub fn card_title_prefix(may_open: bool) -> &'static str {
    if may_open {
        crate::lang::tr("تأكد قبل الفتح", "Check before opening")
    } else {
        crate::lang::tr("رابط مرفوض", "Link refused")
    }
}

/// The keys in the interface language, then an English line under the
/// Arabic one (empty in any other language). Enter opens only on the
/// confirm card.
pub fn card_key_lines(may_open: bool) -> (&'static str, &'static str) {
    use crate::lang::{tr, Lang};
    let label = || {
        if may_open {
            tr("Enter يفتح · Esc يغلق", "Enter opens · Esc closes")
        } else {
            tr("Enter يغلق · Esc يغلق", "Enter closes · Esc closes")
        }
    };
    let under = match (crate::lang::get(), may_open) {
        (Lang::Ar, true) => "Enter opens · Esc closes",
        (Lang::Ar, false) => "Enter closes · Esc closes",
        _ => "",
    };
    (label(), under)
}

/// Split `template` on whitespace, honoring double quotes, then substitute
/// `{file}` `{line}` `{col}`. The result is an argument vector. A missing
/// column drops the colon that introduced `{col}`, so `file:10:` does not
/// leak out of `{file}:{line}:{col}`.
pub fn expand_editor(
    template: &str,
    file: &str,
    line: Option<u32>,
    col: Option<u32>,
) -> Option<Vec<String>> {
    if template.len() > MAX_TARGET || template.chars().any(is_forbidden) {
        return None;
    }
    if file.chars().any(is_forbidden) || file.len() > MAX_TARGET {
        return None;
    }
    let tokens = tokenize(template)?;
    let line_s = line.map(|n| n.to_string()).unwrap_or_default();
    let col_s = col.map(|n| n.to_string()).unwrap_or_default();
    let mut argv = Vec::with_capacity(tokens.len());
    for tok in tokens {
        // One pass. The substituted path is not scanned again, so a
        // `{line}` that is part of the filename stays literal.
        let filled = subst_once(&tok, file, &line_s, &col_s);
        if filled.is_empty() {
            continue;
        }
        if filled.chars().any(is_forbidden) {
            return None;
        }
        argv.push(filled);
    }
    if argv.is_empty() || argv[0].is_empty() {
        None
    } else {
        Some(argv)
    }
}

fn subst_once(tok: &str, file: &str, line: &str, col: &str) -> String {
    let mut out = String::new();
    let mut rest = tok;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("{file}") {
            out.push_str(file);
            rest = after;
            continue;
        }
        if line.is_empty() {
            if let Some(after) = rest.strip_prefix(":{line}") {
                rest = after;
                continue;
            }
        }
        if col.is_empty() {
            if let Some(after) = rest.strip_prefix(":{col}") {
                rest = after;
                continue;
            }
        }
        if let Some(after) = rest.strip_prefix("{line}") {
            out.push_str(line);
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix("{col}") {
            out.push_str(col);
            rest = after;
            continue;
        }
        let ch = rest.chars().next().unwrap();
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

fn tokenize(s: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = s.chars().peekable();
    let mut in_quote = false;
    while let Some(c) = chars.next() {
        if in_quote {
            if c == '"' {
                in_quote = false;
                continue;
            }
            if c == '\\' && chars.peek() == Some(&'"') {
                cur.push(chars.next().unwrap());
                continue;
            }
            cur.push(c);
            continue;
        }
        if c == '"' {
            in_quote = true;
            continue;
        }
        if c.is_whitespace() {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            continue;
        }
        cur.push(c);
    }
    if in_quote {
        return None;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    Some(out)
}

/// `Command` from an argument vector. Shell programs are refused here so
/// a template of `cmd /c start …` cannot be spawned by mistake.
pub fn editor_command(argv: &[String]) -> Option<std::process::Command> {
    let (prog, args) = argv.split_first()?;
    if prog.is_empty() || prog.chars().any(is_forbidden) || is_shell_program(prog) {
        return None;
    }
    let mut cmd = std::process::Command::new(prog);
    cmd.args(args);
    cmd.stdin(std::process::Stdio::null());
    cmd.stdout(std::process::Stdio::null());
    cmd.stderr(std::process::Stdio::null());
    Some(cmd)
}

pub fn spawn_editor(argv: &[String]) -> std::io::Result<()> {
    let mut cmd = editor_command(argv)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "editor"))?;
    cmd.spawn()?;
    Ok(())
}

/// `Code.exe` for this window. A `.cmd` is not returned: `Command` would
/// not start it, and wrapping it in `cmd /c` is the thing this module
/// does not do. `None` means a `path:line` link opens its folder with
/// `explorer.exe /select` instead of an editor.
///
/// Not elevated: `code.exe` on `PATH`, or the `Code.exe` next to the
/// `code.cmd` shim. Elevated: `PATH` and `%LOCALAPPDATA%` are ignored.
/// The lookup is only Program Files and Program Files (x86), from
/// `SHGetKnownFolderPath`, not from environment variables. `None` means
/// the file is not opened by an editor; the window asks with the full path.
pub fn code_exe(elevated: bool) -> Option<std::path::PathBuf> {
    let path = std::env::var_os("PATH");
    let trusted = if elevated {
        trusted_vscode_dirs(
            known_program_files().as_deref(),
            known_program_files_x86().as_deref(),
        )
    } else {
        Vec::new()
    };
    code_exe_from(
        elevated,
        path.as_ref()
            .map(|path| std::env::split_paths(path))
            .into_iter()
            .flatten(),
        trusted,
    )
}

/// VS Code's per-machine install folders. Nothing under the user profile.
pub fn trusted_vscode_dirs(
    program_files: Option<&Path>,
    program_files_x86: Option<&Path>,
) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    for root in [program_files, program_files_x86].into_iter().flatten() {
        let install = root.join("Microsoft VS Code");
        dirs.push(install.join("bin"));
        dirs.push(install);
    }
    dirs
}

/// `FOLDERID_ProgramFiles` via `SHGetKnownFolderPath`. Not the
/// `ProgramFiles` environment variable.
pub fn known_program_files() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_ProgramFiles)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// `FOLDERID_ProgramFilesX86` via `SHGetKnownFolderPath`.
pub fn known_program_files_x86() -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    {
        known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_ProgramFilesX86)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

#[cfg(windows)]
fn known_folder(id: &windows_sys::core::GUID) -> Option<std::path::PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    // SAFETY: the folder id is a static GUID. On success `path` is a
    // CoTaskMemAlloc string, freed before return. A failed call leaves it null.
    unsafe {
        let mut path = std::ptr::null_mut();
        let hr = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut path);
        if hr != 0 || path.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *path.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(path, len));
        CoTaskMemFree(path.cast());
        Some(std::path::PathBuf::from(text))
    }
}

/// `path_dirs` is `PATH`. `trusted` is [`trusted_vscode_dirs`]. Elevated
/// uses only the second.
pub fn code_exe_from<A, B, P, Q>(
    elevated: bool,
    path_dirs: A,
    trusted: B,
) -> Option<std::path::PathBuf>
where
    A: IntoIterator<Item = P>,
    B: IntoIterator<Item = Q>,
    P: AsRef<Path>,
    Q: AsRef<Path>,
{
    if elevated {
        find_code_exe_in(trusted)
    } else {
        find_code_exe_in(path_dirs)
    }
}

/// NTFS names are case-insensitive, so one spelling of each finds them all.
pub fn find_code_exe_in<I, P>(dirs: I) -> Option<std::path::PathBuf>
where
    I: IntoIterator<Item = P>,
    P: AsRef<Path>,
{
    for dir in dirs {
        let dir = dir.as_ref();
        // an empty PATH entry means the folder Bayan was started in
        if !dir.is_absolute() {
            continue;
        }
        let exe = dir.join("Code.exe");
        if exe.is_file() {
            return Some(exe);
        }
        for shim in ["code.cmd", "code.bat"] {
            if dir.join(shim).is_file() {
                // the shim's real exe sits beside it or one level up
                let near = [dir.join("Code.exe"), dir.join("..").join("Code.exe")];
                if let Some(exe) = near.into_iter().find(|p| p.is_file()) {
                    return Some(exe);
                }
            }
        }
    }
    None
}

/// Open `target` with the shell association. `target` is `lpFile` alone.
/// `lpParameters` is null. This is not `cmd /c start`.
pub fn shell_execute(target: &str) -> bool {
    if target.is_empty() || target.len() > MAX_TARGET || target.chars().any(is_forbidden) {
        return false;
    }
    #[cfg(windows)]
    {
        shell_execute_w(target)
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        false
    }
}

#[cfg(windows)]
fn shell_execute_w(target: &str) -> bool {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let op: Vec<u16> = "open".encode_utf16().chain(std::iter::once(0)).collect();
    let file: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `op` and `file` are NUL-terminated and outlive the call. The
    // null window, parameters and directory are all allowed.
    let rc = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    (rc as isize) > 32
}

#[derive(Clone)]
struct RowCell {
    col: usize,
    width: usize,
    ch: char,
    osc_id: Option<String>,
    osc_uri: Option<String>,
    /// HIDDEN cells are not part of a clickable span.
    hidden: bool,
}

struct CharLoc {
    byte: usize,
    byte_end: usize,
    col: usize,
    end_col: usize,
}

/// Links on viewport row `vrow`, which may be `-1` when a smooth scroll
/// has drawn the history line above the screen.
pub fn links_on_viewport<T: EventListener>(term: &Term<T>, vrow: i32) -> Vec<LinkSpan> {
    let (cells, here) = line_cells(term, vrow);
    links_in_row(&cells)
        .into_iter()
        .filter(|span| span.start_col < here.end && span.end_col > here.start)
        .map(|span| LinkSpan {
            start_col: span.start_col.max(here.start) - here.start,
            end_col: span.end_col.min(here.end) - here.start,
            ..span
        })
        .collect()
}

/// What a hint label can take from a row: the text it copies, the columns
/// it covers, and the link it opens when it is one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pick {
    pub start_col: usize,
    pub text: String,
    pub link: Option<LinkSpan>,
}

/// The links that start on a viewport row and, between them, what `pick.rs`
/// finds. What goes on in the next row is one pick, whole.
pub fn picks_on_viewport<T: EventListener>(term: &Term<T>, vrow: i32) -> Vec<Pick> {
    let (cells, here) = line_cells(term, vrow);
    let links = links_in_row(&cells);
    let (text, map) = line_text(&cells);
    let mut out: Vec<Pick> = links
        .iter()
        .map(|span| Pick {
            start_col: span.start_col,
            text: match &span.kind {
                LinkKind::Osc { uri, .. } | LinkKind::Url { uri } => uri.clone(),
                LinkKind::File { .. } => map
                    .iter()
                    .filter(|ch| ch.col >= span.start_col && ch.col < span.end_col)
                    .map(|ch| &text[ch.byte..ch.byte_end])
                    .collect(),
            },
            link: Some(span.clone()),
        })
        .collect();
    for token in crate::pick::tokens(&text) {
        if let Some((start_col, end_col)) = cols_covering(&map, token.start, token.end) {
            if !range_overlaps(&links, start_col, end_col) {
                out.push(Pick {
                    start_col,
                    text: text[token].to_string(),
                    link: None,
                });
            }
        }
    }
    out.retain(|pick| here.contains(&pick.start_col));
    for pick in &mut out {
        pick.start_col -= here.start;
        if let Some(link) = &mut pick.link {
            link.start_col -= here.start;
            link.end_col = link.end_col.min(here.end) - here.start;
        }
    }
    out.sort_by_key(|pick| pick.start_col);
    out
}

/// Rows of one long line looked at on each side of the row asked about.
const WRAP_ROWS: i32 = 8;

/// The cells of the line that viewport row `vrow` is a part of: an address
/// longer than the window goes on in the next row, and half of it is another
/// address. Columns count on from row to row; the range is `vrow`'s own.
/// Empty for a row outside the grid.
fn line_cells<T: EventListener>(
    term: &Term<T>,
    vrow: i32,
) -> (Vec<RowCell>, std::ops::Range<usize>) {
    use alacritty_terminal::grid::Dimensions;
    use alacritty_terminal::index::{Column, Line};
    let line = Line(vrow - term.grid().display_offset() as i32);
    if line < term.topmost_line()
        || line > term.bottommost_line()
        || vrow >= term.screen_lines() as i32
    {
        return (Vec::new(), 0..0);
    }
    let cols = term.columns();
    let goes_on = |line: Line| {
        let last = &term.grid()[line][Column(cols - 1)];
        last.flags.contains(Flags::WRAPLINE)
    };
    let (mut first, mut last) = (line, line);
    while line - first < WRAP_ROWS && first > term.topmost_line() && goes_on(first - 1i32) {
        first -= 1i32;
    }
    while last - line < WRAP_ROWS && last < term.bottommost_line() && goes_on(last) {
        last += 1i32;
    }
    let start = (line.0 - first.0) as usize * cols;
    let spacers = Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER;
    let cells = (first.0..=last.0)
        .enumerate()
        .flat_map(|(n, line)| {
            let row = &term.grid()[Line(line)];
            (0..cols).map(move |col| (n * cols + col, &row[Column(col)]))
        })
        .filter(|(_, cell)| !cell.flags.intersects(spacers))
        .map(|(col, cell)| {
            let hidden = cell.flags.intersects(Flags::HIDDEN);
            // A hidden cell keeps no hyperlink. Copying the URI onto a blank
            // would leave that column clickable.
            let href = if hidden { None } else { cell.hyperlink() };
            RowCell {
                col,
                width: if cell.flags.contains(Flags::WIDE_CHAR) {
                    2
                } else {
                    1
                },
                ch: if hidden { ' ' } else { cell.c },
                osc_id: href.as_ref().map(|h| h.id().to_string()),
                osc_uri: href
                    .as_ref()
                    .map(|h| h.uri().to_string())
                    .filter(|u| !u.is_empty()),
                hidden,
            }
        })
        .collect();
    (cells, start..start + cols)
}

fn links_in_row(cells: &[RowCell]) -> Vec<LinkSpan> {
    let mut spans = osc_spans(cells);
    let (text, map) = line_text(cells);
    for (start, end, uri) in find_urls(&text) {
        if let Some((c0, c1)) = cols_covering(&map, start, end) {
            if !range_overlaps(&spans, c0, c1) {
                spans.push(LinkSpan {
                    start_col: c0,
                    end_col: c1,
                    kind: LinkKind::Url { uri },
                });
            }
        }
    }
    for found in find_files(&text) {
        if let Some((c0, c1)) = cols_covering(&map, found.start_byte, found.end_byte) {
            if !range_overlaps(&spans, c0, c1) {
                spans.push(LinkSpan {
                    start_col: c0,
                    end_col: c1,
                    kind: LinkKind::File {
                        path: found.path,
                        line: found.line,
                        col: found.col,
                    },
                });
            }
        }
    }
    spans.sort_by_key(|s| s.start_col);
    spans
}

fn range_overlaps(spans: &[LinkSpan], start: usize, end: usize) -> bool {
    spans.iter().any(|s| start < s.end_col && s.start_col < end)
}

fn osc_spans(cells: &[RowCell]) -> Vec<LinkSpan> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < cells.len() {
        if cells[i].hidden {
            i += 1;
            continue;
        }
        let Some(uri) = cells[i].osc_uri.clone() else {
            i += 1;
            continue;
        };
        let id = cells[i].osc_id.clone();
        let start = cells[i].col;
        let mut end = cells[i].col + cells[i].width;
        let mut shown = String::new();
        shown.push(cells[i].ch);
        i += 1;
        while i < cells.len()
            && !cells[i].hidden
            && cells[i].osc_uri.as_deref() == Some(uri.as_str())
            && cells[i].osc_id == id
            && cells[i].col <= end
        {
            end = cells[i].col + cells[i].width;
            if shown.len() < OSC_SHOWN_MAX {
                shown.push(cells[i].ch);
            }
            i += 1;
        }
        out.push(LinkSpan {
            start_col: start,
            end_col: end,
            kind: LinkKind::Osc { uri, shown },
        });
    }
    out
}

fn line_text(cells: &[RowCell]) -> (String, Vec<CharLoc>) {
    let mut text = String::new();
    let mut map = Vec::new();
    let mut expect = cells.first().map(|c| c.col).unwrap_or(0);
    for c in cells {
        while expect < c.col {
            let byte = text.len();
            text.push(' ');
            map.push(CharLoc {
                byte,
                byte_end: text.len(),
                col: expect,
                end_col: expect + 1,
            });
            expect += 1;
        }
        let byte = text.len();
        text.push(c.ch);
        map.push(CharLoc {
            byte,
            byte_end: text.len(),
            col: c.col,
            end_col: c.col + c.width,
        });
        expect = c.col + c.width;
    }
    (text, map)
}

fn cols_covering(map: &[CharLoc], start: usize, end: usize) -> Option<(usize, usize)> {
    let mut lo = None;
    let mut hi = 0usize;
    for ch in map {
        if ch.byte < end && ch.byte_end > start {
            lo = Some(lo.unwrap_or(ch.col).min(ch.col));
            hi = hi.max(ch.end_col);
        }
    }
    lo.map(|l| (l, hi))
}

fn is_url_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(
            c,
            '-' | '.'
                | '_'
                | '~'
                | ':'
                | '/'
                | '?'
                | '#'
                | '['
                | ']'
                | '@'
                | '!'
                | '$'
                | '&'
                | '\''
                | '('
                | ')'
                | '*'
                | '+'
                | ','
                | ';'
                | '%'
                | '='
        )
}

fn url_scheme_len(rest: &str) -> Option<usize> {
    // Byte compare. Slicing the `&str` at `scheme.len()` panics when the
    // next bytes are inside an Arabic letter (those are two bytes, and
    // "http://" is 7).
    let bytes = rest.as_bytes();
    for scheme in [b"https://".as_slice(), b"http://".as_slice()] {
        if bytes.len() >= scheme.len() && bytes[..scheme.len()].eq_ignore_ascii_case(scheme) {
            return Some(scheme.len());
        }
    }
    None
}

fn trim_url(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut end = bytes.len();
    while end > 0 {
        let c = bytes[end - 1];
        if matches!(c, b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'' | b'"') {
            end -= 1;
            continue;
        }
        if matches!(c, b')' | b']' | b'}') {
            let open = match c {
                b')' => b'(',
                b']' => b'[',
                _ => b'{',
            };
            let body = &bytes[..end];
            let opens = body.iter().filter(|&&b| b == open).count();
            let closes = body.iter().filter(|&&b| b == c).count();
            if closes > opens {
                end -= 1;
                continue;
            }
        }
        break;
    }
    &s[..end]
}

fn good_url(url: &str) -> bool {
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let hostport = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = hostport.rsplit('@').next().unwrap_or(hostport);
    let host = if let Some(inner) = host.strip_prefix('[') {
        inner.split(']').next().unwrap_or("")
    } else {
        host.split(':').next().unwrap_or(host)
    };
    !host.is_empty() && host != "."
}

fn find_urls(text: &str) -> Vec<(usize, usize, String)> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let b = chars[i].0;
        let rest = &text[b..];
        let prev_ok = i == 0 || !chars[i - 1].1.is_ascii_alphanumeric();
        if prev_ok {
            if let Some(scheme_len) = url_scheme_len(rest) {
                let mut j = i + scheme_len;
                while j < chars.len() && is_url_char(chars[j].1) {
                    j += 1;
                }
                let end_b = chars.get(j).map(|c| c.0).unwrap_or(text.len());
                let raw = &text[b..end_b];
                let trimmed = trim_url(raw);
                if good_url(trimmed) {
                    let trim_end = b + trimmed.len();
                    out.push((b, trim_end, trimmed.to_string()));
                    i = chars
                        .iter()
                        .position(|(cb, _)| *cb >= trim_end)
                        .unwrap_or(chars.len());
                    continue;
                }
            }
        }
        i += 1;
    }
    out
}

pub(crate) struct FileHit {
    start_byte: usize,
    end_byte: usize,
    pub(crate) path: String,
    pub(crate) line: u32,
    pub(crate) col: Option<u32>,
}

fn is_path_char(c: char) -> bool {
    if is_forbidden(c) || c.is_whitespace() {
        return false;
    }
    if c.is_ascii() {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '_' | '-' | '.' | '+' | '/' | '\\' | '~' | '@' | '%' | '$'
            )
    } else {
        c.is_alphanumeric()
    }
}

fn looks_like_path(p: &str) -> bool {
    if p.is_empty() || p == "." || p == ".." || p.len() > MAX_TARGET || p.contains("://") {
        return false;
    }
    let file = p.rsplit(['\\', '/']).next().unwrap_or(p);
    let has_sep = p.contains('\\') || p.contains('/');
    let dotted = if let Some(rest) = file.strip_prefix('.') {
        !rest.is_empty() && rest != "."
    } else {
        file.contains('.')
    };
    has_sep || dotted
}

fn previous_token_is_path(text: &str, chars: &[(usize, char)], i: usize) -> bool {
    if i == 0 || !chars[i - 1].1.is_whitespace() {
        return false;
    }
    let mut k = i - 1;
    while k > 0 && chars[k - 1].1.is_whitespace() {
        k -= 1;
    }
    if k == 0 {
        return false;
    }
    let mut t = k;
    while t > 0 && !chars[t - 1].1.is_whitespace() {
        t -= 1;
    }
    let prev = &text[chars[t].0..chars[k].0];
    let drive =
        prev.len() >= 2 && prev.as_bytes()[0].is_ascii_alphabetic() && prev.as_bytes()[1] == b':';
    prev.contains('\\') || prev.contains('/') || drive
}

fn take_path(text: &str, chars: &[(usize, char)], end: usize) -> Option<(usize, usize)> {
    if end == 0 {
        return None;
    }
    let mut i = end;
    while i > 0 {
        let ch = chars[i - 1].1;
        if ch == ':' {
            let letter_at = i.checked_sub(2);
            let letter_ok = letter_at.is_some_and(|at| chars[at].1.is_ascii_alphabetic());
            let sep_ok = chars.get(i).is_some_and(|c| c.1 == '\\' || c.1 == '/');
            let before_ok = match letter_at {
                Some(0) => true,
                Some(at) if at > 0 => !is_path_char(chars[at - 1].1),
                _ => false,
            };
            if letter_ok && sep_ok && before_ok {
                i -= 2;
            }
            break;
        }
        if !is_path_char(ch) {
            break;
        }
        i -= 1;
    }
    if i >= end {
        return None;
    }
    // Stopped on a colon we did not consume: the tail of `scheme://…`.
    if i > 0 && chars[i - 1].1 == ':' {
        return None;
    }
    // `C:\x y\a.rs:12` stops at the space and would open `y\a.rs`. If the
    // token before that space is itself a path, this match is the tail of
    // a spaced path — drop it. `see src/main.rs:10` stays: `see` is a word.
    if previous_token_is_path(text, chars, i) {
        return None;
    }
    let start = chars[i].0;
    let stop = chars[end].0;
    let path = &text[start..stop];
    if !looks_like_path(path) {
        return None;
    }
    Some((start, stop))
}

fn parse_u32(chars: &[(usize, char)], i: usize) -> Option<(u32, usize)> {
    if i >= chars.len() || !chars[i].1.is_ascii_digit() {
        return None;
    }
    let mut n: u32 = 0;
    let mut j = i;
    let mut digits = 0u32;
    while j < chars.len() && chars[j].1.is_ascii_digit() {
        digits += 1;
        if digits > 7 {
            return None;
        }
        let d = chars[j].1.to_digit(10)?;
        n = n.checked_mul(10)?.checked_add(d)?;
        j += 1;
    }
    if n == 0 || n > 9_999_999 {
        None
    } else {
        Some((n, j))
    }
}

pub(crate) fn find_files(text: &str) -> Vec<FileHit> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].1 == '(' {
            if let Some(hit) = try_paren(text, &chars, i) {
                i = index_at(&chars, hit.end_byte);
                out.push(hit);
                continue;
            }
        }
        if chars[i].1 == ':' {
            if let Some(hit) = try_colon(text, &chars, i) {
                i = index_at(&chars, hit.end_byte);
                out.push(hit);
                continue;
            }
        }
        i += 1;
    }
    out
}

fn index_at(chars: &[(usize, char)], byte: usize) -> usize {
    chars
        .iter()
        .position(|(b, _)| *b >= byte)
        .unwrap_or(chars.len())
}

fn try_colon(text: &str, chars: &[(usize, char)], i: usize) -> Option<FileHit> {
    let (line, after_line) = parse_u32(chars, i + 1)?;
    let (col, end_idx) = if chars.get(after_line).is_some_and(|c| c.1 == ':') {
        if let Some((col, after_col)) = parse_u32(chars, after_line + 1) {
            (Some(col), after_col)
        } else {
            (None, after_line)
        }
    } else {
        (None, after_line)
    };
    let (start, _) = take_path(text, chars, i)?;
    let end_byte = chars.get(end_idx).map(|c| c.0).unwrap_or(text.len());
    let path = text[start..chars[i].0].to_string();
    // `127.0.0.1:8080` is an address and its port, not a file and its line.
    if path.parse::<std::net::Ipv4Addr>().is_ok() {
        return None;
    }
    Some(FileHit {
        start_byte: start,
        end_byte,
        path,
        line,
        col,
    })
}

fn try_paren(text: &str, chars: &[(usize, char)], i: usize) -> Option<FileHit> {
    let (line, after_line) = parse_u32(chars, i + 1)?;
    let (col, after) = if chars.get(after_line).is_some_and(|c| c.1 == ',') {
        let mut k = after_line + 1;
        while chars.get(k).is_some_and(|c| c.1 == ' ') {
            k += 1;
        }
        let (col, after_col) = parse_u32(chars, k)?;
        (Some(col), after_col)
    } else {
        (None, after_line)
    };
    if chars.get(after).map(|c| c.1) != Some(')') {
        return None;
    }
    let (start, _) = take_path(text, chars, i)?;
    let end_idx = after + 1;
    let end_byte = chars.get(end_idx).map(|c| c.0).unwrap_or(text.len());
    let path = text[start..chars[i].0].to_string();
    Some(FileHit {
        start_byte: start,
        end_byte,
        path,
        line,
        col,
    })
}

/// Spans for one pane, keyed by viewport row. The window invalidates a
/// pane when its PTY wakes, when that pane scrolls, and on relayout —
/// hover and click then reuse the row instead of locking the terminal.
#[derive(Clone, Debug, Default)]
pub struct SpanCache {
    panes: HashMap<u64, HashMap<usize, Vec<LinkSpan>>>,
}

impl SpanCache {
    pub fn get(&self, pane: u64, row: usize) -> Option<Vec<LinkSpan>> {
        self.panes.get(&pane)?.get(&row).cloned()
    }

    pub fn insert(&mut self, pane: u64, row: usize, spans: Vec<LinkSpan>) {
        self.panes.entry(pane).or_default().insert(row, spans);
    }

    pub fn invalidate_pane(&mut self, pane: u64) {
        self.panes.remove(&pane);
    }

    pub fn clear(&mut self) {
        self.panes.clear();
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn elevated_links_cannot_start_user_associations_or_editor_profiles() {
        let actions = [
            Action::Browse("https://example.com".into()),
            Action::OpenPath(r"C:\file.txt".into()),
            Action::Reveal(r"C:\file.txt".into()),
            Action::Edit {
                argv: vec!["code.exe".into()],
                path: r"C:\file.txt".into(),
            },
            Action::EditDefault {
                path: r"C:\file.txt".into(),
                line: 1,
                col: None,
            },
            Action::Confirm {
                uri: "https://example.com".into(),
                host: "example.com".into(),
            },
        ];
        for action in actions {
            assert!(matches!(settle_live(action, true), Action::Refuse { .. }));
        }
        assert_eq!(
            settle_live(Action::Browse("https://example.com".into()), false),
            Action::Browse("https://example.com".into())
        );
    }
    use super::*;

    fn row(s: &str) -> Vec<RowCell> {
        s.chars()
            .enumerate()
            .map(|(i, ch)| RowCell {
                col: i,
                width: 1,
                ch,
                osc_id: None,
                osc_uri: None,
                hidden: false,
            })
            .collect()
    }

    fn span_text(s: &str, span: &LinkSpan) -> String {
        s.chars()
            .skip(span.start_col)
            .take(span.end_col - span.start_col)
            .collect()
    }

    fn urls_in(s: &str) -> Vec<String> {
        links_in_row(&row(s))
            .into_iter()
            .filter_map(|sp| match sp.kind {
                LinkKind::Url { uri } => Some(uri),
                _ => None,
            })
            .collect()
    }

    /// A partial pixel offset: the sliver at the top is the history line,
    /// not viewport row 0. The link path asks [`links_on_viewport`] for
    /// that row.
    #[test]
    fn a_partial_offset_reads_the_link_on_the_shifted_row() {
        use alacritty_terminal::grid::Dimensions;
        use alacritty_terminal::index::Column;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;

        let size = crate::term::TermSize { cols: 48, rows: 4 };
        let mut t = Term::new(
            Config::default(),
            &size,
            alacritty_terminal::event::VoidListener,
        );
        let mut parser: Processor = Processor::new();
        let text = concat!(
            "http://peek.example/old\r\n",
            "http://top.example/row0\r\n",
            "http://mid.example/row1\r\n",
            "http://low.example/row2\r\n",
        );
        parser.advance(&mut t, text.as_bytes());
        assert!(t.grid().history_size() >= 1, "the first url scrolled away");
        let peek = &t.grid()[alacritty_terminal::index::Line(-1)];
        assert_eq!(peek[Column(0)].c, 'h', "line above the viewport");

        let cell_h = 20.0;
        let shift = 8.0;
        let sliver = crate::scroll::selection_row(3.0, cell_h, shift, 4);
        let below = crate::scroll::selection_row(10.0, cell_h, shift, 4);
        assert_eq!(sliver, -1);
        assert_eq!(below, 0);
        // cell_at would have called the sliver row 0
        assert_eq!((3.0f64 / cell_h).floor() as i32, 0);

        let peek_urls: Vec<_> = links_on_viewport(&t, sliver)
            .into_iter()
            .filter_map(|sp| match sp.kind {
                LinkKind::Url { uri } => Some(uri),
                _ => None,
            })
            .collect();
        let top_urls: Vec<_> = links_on_viewport(&t, below)
            .into_iter()
            .filter_map(|sp| match sp.kind {
                LinkKind::Url { uri } => Some(uri),
                _ => None,
            })
            .collect();
        assert!(
            peek_urls.iter().any(|u| u.contains("peek.example")),
            "peek row links: {peek_urls:?}"
        );
        assert!(
            top_urls.iter().any(|u| u.contains("top.example")),
            "top row links: {top_urls:?}"
        );
        assert!(peek_urls.iter().all(|u| !u.contains("top.example")));
    }

    #[test]
    fn an_address_that_wraps_is_one_address() {
        use alacritty_terminal::term::{test::TermSize, Config};
        use alacritty_terminal::vte::ansi::Processor;
        let mut t = Term::new(
            Config::default(),
            &TermSize::new(20, 5),
            alacritty_terminal::event::VoidListener,
        );
        let mut parser: Processor = Processor::new();
        parser.advance(&mut t, b"see http://a.example/one/two/three ok\r\nnext");
        let uri = "http://a.example/one/two/three";
        let spans = |row| links_on_viewport(&t, row);
        for (row, cols) in [(0, (4, 20)), (1, (0, 14))] {
            let found = spans(row);
            assert_eq!(found.len(), 1);
            assert_eq!((found[0].start_col, found[0].end_col), cols);
            assert_eq!(found[0].kind, LinkKind::Url { uri: uri.into() });
        }
        assert!(spans(2).is_empty());
        let picks = picks_on_viewport(&t, 0);
        assert_eq!((picks.len(), picks[0].text.as_str()), (1, uri));
        assert!(picks_on_viewport(&t, 1).is_empty());
    }

    fn files_in(s: &str) -> Vec<(String, u32, Option<u32>, String)> {
        let spans = links_in_row(&row(s));
        spans
            .iter()
            .filter_map(|sp| match &sp.kind {
                LinkKind::File { path, line, col } => {
                    Some((path.clone(), *line, *col, span_text(s, sp)))
                }
                _ => None,
            })
            .collect()
    }

    fn osc_row(bytes: &[u8]) -> Vec<LinkSpan> {
        use alacritty_terminal::event::VoidListener;
        use alacritty_terminal::term::{Config, Term};
        use alacritty_terminal::vte::ansi::Processor;
        let size = crate::term::TermSize { cols: 80, rows: 6 };
        let mut term = Term::new(Config::default(), &size, VoidListener);
        let mut parser: Processor = Processor::new();
        parser.advance(&mut term, bytes);
        links_on_viewport(&term, 0)
    }

    #[test]
    fn osc8_open_and_close_become_spans() {
        // BEL terminator. The empty URI is the closer; " tail" is not a link.
        let spans = osc_row(b"\x1b]8;;https://example.com/a\x07click\x1b]8;;\x07 tail");
        assert_eq!(spans.len(), 1, "{spans:?}");
        assert_eq!((spans[0].start_col, spans[0].end_col), (0, 5));
        match &spans[0].kind {
            LinkKind::Osc { uri, shown } => {
                assert_eq!(uri, "https://example.com/a");
                assert_eq!(shown, "click");
            }
            other => panic!("{other:?}"),
        }
        // ST (ESC \) is the other terminator and yields the same span.
        let spans = osc_row(b"\x1b]8;;https://example.com/a\x1b\\click\x1b]8;;\x1b\\");
        assert_eq!(spans.len(), 1);
        assert_eq!((spans[0].start_col, spans[0].end_col), (0, 5));
    }

    #[test]
    fn osc8_visible_url_for_another_host_waits_for_the_card() {
        // NEW-07: drawn as one host, opens another → the host card
        match plan_osc("https://evil.example/login", "https://bank.example") {
            Action::Confirm { uri, host } => {
                assert_eq!(uri, "https://evil.example/login");
                assert_eq!(host, "evil.example");
            }
            other => panic!("{other:?}"),
        }
        // bare domain text counts too
        assert!(matches!(
            plan_osc("https://evil.example/", "bank.example/account"),
            Action::Confirm { .. }
        ));
        // same host (case, www, trailing dot) opens directly
        assert_eq!(
            plan_osc("https://www.Example.com/a", "https://example.com"),
            Action::Browse("https://www.Example.com/a".into())
        );
        assert_eq!(
            plan_osc("https://example.com/a", "example.com."),
            Action::Browse("https://example.com/a".into())
        );
        // ordinary link text is not a claim about the host
        for text in [
            "click here",
            "README.md",
            "build log",
            "v1.2",
            "PR #42",
            "src/main.rs",
        ] {
            assert_eq!(
                plan_osc("https://example.com/a", text),
                Action::Browse("https://example.com/a".into()),
                "{text:?}"
            );
        }
        // a refusal stays a refusal
        assert!(matches!(
            plan_osc("javascript:alert(1)", "https://bank.example"),
            Action::Refuse { .. }
        ));
    }

    #[test]
    fn osc8_two_adjacent_links_stay_separate() {
        let bytes = b"\x1b]8;id=one;https://a.example\x07AA\x1b]8;;\x07 \x1b]8;id=two;https://b.example\x07BBB\x1b]8;;\x07";
        let spans = osc_row(bytes);
        assert_eq!(spans.len(), 2, "{spans:?}");
        assert_eq!((spans[0].start_col, spans[0].end_col), (0, 2));
        assert_eq!((spans[1].start_col, spans[1].end_col), (3, 6));
        match (&spans[0].kind, &spans[1].kind) {
            (LinkKind::Osc { uri: a, .. }, LinkKind::Osc { uri: b, .. }) => {
                assert_eq!(a, "https://a.example");
                assert_eq!(b, "https://b.example");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn osc8_tooltip_shows_the_uri_not_the_label() {
        let spans = osc_row(b"\x1b]8;;https://evil.example/phish\x07click here\x1b]8;;\x07");
        assert_eq!(spans.len(), 1);
        let tip = spans[0].tooltip(None).text();
        assert!(tip.starts_with("https://evil.example"), "{tip}");
        assert!(tip.contains("phish"), "{tip}");
        assert_ne!(tip, "click here");
        // A bidi override inside the URI is visible as a marker, not as a reorder.
        let spans = osc_row(b"\x1b]8;;https://evil.example/\xE2\x80\xAEhidden\x07x\x1b]8;;\x07");
        let tip = spans[0].tooltip(None).text();
        assert!(!tip.contains('\u{202E}'), "{tip}");
        assert!(tip.contains("<RLO>"), "{tip}");
        assert!(matches!(
            spans[0].activate(None, None),
            Action::Refuse {
                reason: RefuseReason::ControlOrBidi,
                ..
            }
        ));
    }

    #[test]
    fn url_strips_trailing_punctuation() {
        for end in [".", ",", ";", ":", "!", "?", "'"] {
            let s = format!("see https://example.com/a{end} next");
            assert_eq!(
                urls_in(&s),
                vec!["https://example.com/a".to_string()],
                "trailing {end}"
            );
        }
        assert_eq!(
            urls_in("https://example.com/a?q=1&x=2"),
            vec!["https://example.com/a?q=1&x=2".to_string()]
        );
        assert_eq!(
            urls_in("HTTP://Example.COM/A"),
            vec!["HTTP://Example.COM/A".to_string()]
        );
        assert!(urls_in("nothing http:// here").is_empty());
    }

    #[test]
    fn url_keeps_balanced_parentheses() {
        assert_eq!(
            urls_in("see (https://example.com/a)."),
            vec!["https://example.com/a".to_string()]
        );
        assert_eq!(
            urls_in("https://en.wikipedia.org/wiki/Rust_(programming_language)."),
            vec!["https://en.wikipedia.org/wiki/Rust_(programming_language)".to_string()]
        );
    }

    #[test]
    fn url_stops_at_surrounding_arabic() {
        let spaced = "انظر https://example.com/docs الآن";
        assert_eq!(
            urls_in(spaced),
            vec!["https://example.com/docs".to_string()]
        );
        let spans = links_in_row(&row(spaced));
        assert_eq!(span_text(spaced, &spans[0]), "https://example.com/docs");
        // No space: Arabic still bounds the URL, it is not a URL character.
        let glued = "انظرhttps://example.com/docsالآن";
        assert_eq!(urls_in(glued), vec!["https://example.com/docs".to_string()]);
        assert!(urls_in(glued)[0].is_ascii());
    }

    #[test]
    fn an_address_and_its_port_is_not_a_file_and_its_line() {
        assert!(files_in("listening on 127.0.0.1:8080").is_empty());
        assert!(!files_in("notes-1.0.0.1.md:8").is_empty());
    }

    #[test]
    fn file_line_formats_for_rustc_gcc_msvc_and_grep() {
        assert_eq!(
            files_in("src/main.rs:10:5"),
            vec![("src/main.rs".into(), 10, Some(5), "src/main.rs:10:5".into())]
        );
        assert_eq!(
            files_in("src/main.rs:10"),
            vec![("src/main.rs".into(), 10, None, "src/main.rs:10".into())]
        );
        // gcc: column, then the diagnostic. The message is not part of the span.
        assert_eq!(
            files_in("foo.c:12:5: error: bad"),
            vec![("foo.c".into(), 12, Some(5), "foo.c:12:5".into())]
        );
        assert_eq!(
            files_in("foo.c:12: error: bad"),
            vec![("foo.c".into(), 12, None, "foo.c:12".into())]
        );
        // MSVC
        assert_eq!(
            files_in(r"src\main.cpp(10,5): error C2065"),
            vec![(
                r"src\main.cpp".into(),
                10,
                Some(5),
                r"src\main.cpp(10,5)".into()
            )]
        );
        assert_eq!(
            files_in(r"src\main.cpp(10): error"),
            vec![(r"src\main.cpp".into(), 10, None, r"src\main.cpp(10)".into())]
        );
        assert_eq!(
            files_in(r"src\main.cpp(10, 5): error"),
            vec![(
                r"src\main.cpp".into(),
                10,
                Some(5),
                r"src\main.cpp(10, 5)".into()
            )]
        );
        // grep -n, and grep --column / rustc's `-->` line
        assert_eq!(
            files_in("src/main.rs:10:fn main() {"),
            vec![("src/main.rs".into(), 10, None, "src/main.rs:10".into())]
        );
        assert_eq!(
            files_in("src/main.rs:10:4:match"),
            vec![("src/main.rs".into(), 10, Some(4), "src/main.rs:10:4".into())]
        );
        assert_eq!(
            files_in("  --> src/lib.rs:20:1"),
            vec![("src/lib.rs".into(), 20, Some(1), "src/lib.rs:20:1".into())]
        );
        assert_eq!(
            files_in(r"C:\src\main.rs:10:5"),
            vec![(
                r"C:\src\main.rs".into(),
                10,
                Some(5),
                r"C:\src\main.rs:10:5".into()
            )]
        );
        assert_eq!(
            files_in("./src/main.rs:3"),
            vec![("./src/main.rs".into(), 3, None, "./src/main.rs:3".into())]
        );
        assert_eq!(
            files_in("../lib.rs:8:1"),
            vec![("../lib.rs".into(), 8, Some(1), "../lib.rs:8:1".into())]
        );
        // Not locations: a clock, a word with a colon, a URL port.
        assert!(files_in("12:30:00").is_empty());
        assert!(files_in("error:10").is_empty());
        assert_eq!(
            urls_in("https://example.com:8080/a"),
            vec!["https://example.com:8080/a".to_string()]
        );
        assert!(files_in("https://example.com:8080/a").is_empty());
    }

    #[test]
    fn scheme_allowlist_rejects_non_http_targets() {
        for uri in [
            "javascript:alert(1)",
            "JAVASCRIPT:alert(1)",
            "ms-settings:privacy",
            "ms-msdt:id=PCWDiagnostic",
            "search-ms:query=password",
            "data:text/html,<script>",
            "vscode://file/C:/src/main.rs:10",
            "custom:open",
        ] {
            match plan_uri(uri) {
                Action::Refuse {
                    reason: RefuseReason::Scheme,
                    shown,
                } => {
                    assert!(!shown.contains('\u{202E}'), "{uri} -> {shown}");
                    assert!(!shown.to_ascii_lowercase().contains("cmd /c"), "{shown}");
                }
                other => panic!("{uri} -> {other:?}"),
            }
        }
        assert_eq!(
            plan_uri("https://example.com/a"),
            Action::Browse("https://example.com/a".into())
        );
        assert_eq!(
            plan_uri("http://example.com"),
            Action::Browse("http://example.com".into())
        );
        // A backslash is not a path separator the browser and we agree on.
        assert!(matches!(
            plan_uri(r"https://example.com\@evil.com"),
            Action::Refuse {
                reason: RefuseReason::Scheme,
                ..
            }
        ));
        assert_eq!(
            file_uri_path("file:///C:/src/main.rs").as_deref(),
            Some(r"C:\src\main.rs")
        );
        assert_eq!(
            file_uri_path("file://localhost/C:/Program%20Files/a.rs").as_deref(),
            Some(r"C:\Program Files\a.rs")
        );
        // A source file is not on the association allowlist. Reveal, and
        // the exists check is deferred to settle.
        assert!(matches!(
            plan_uri("file:///C:/bayan-qa-missing/no-such.rs"),
            Action::Reveal(ref path) if path == r"C:\bayan-qa-missing\no-such.rs"
        ));
        // Remote file host: not a local path, not opened.
        assert!(matches!(
            plan_uri("file://evil.example/share/secret"),
            Action::Refuse {
                reason: RefuseReason::BadFile,
                ..
            }
        ));
        match plan_uri("https://example.com/a") {
            Action::Browse(uri) => {
                assert!(!uri.to_ascii_lowercase().contains("cmd"));
                assert!(!uri.contains("/c"));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn control_and_bidi_characters_are_rejected() {
        for uri in [
            "https://example.com/\u{7}x",
            "https://example.com/\n",
            "https://example.com/\u{202E}moc.elpmaxe",
            "https://example.com/\u{202A}x",
            "https://example.com/\u{2066}x",
            "https://example.com/\u{2067}x",
            "https://example.com/\u{200B}x",
            "https://example.com/\u{200E}x",
            "https://example.com/\u{FEFF}x",
            "https://example.com/\u{061C}x",
            // percent-encoded RLO (UTF-8 E2 80 AE) and a NUL
            "https://example.com/%E2%80%AEhidden",
            "https://example.com/%00",
        ] {
            match plan_uri(uri) {
                Action::Refuse {
                    reason: RefuseReason::ControlOrBidi,
                    shown,
                } => {
                    assert!(!shown.chars().any(is_forbidden), "{uri} -> {shown}");
                }
                other => panic!("{uri} -> {other:?}"),
            }
        }
        assert_eq!(preview("ab\u{202E}cd", 40), "ab<RLO>cd");
    }

    #[test]
    fn uri_over_2048_bytes_is_rejected() {
        let mut over = String::from("https://example.com/");
        over.push_str(&"a".repeat(MAX_TARGET));
        assert!(over.len() > MAX_TARGET);
        assert!(matches!(
            plan_uri(&over),
            Action::Refuse {
                reason: RefuseReason::TooLong,
                ..
            }
        ));
        let mut ok = String::from("https://example.com/");
        ok.push_str(&"a".repeat(MAX_TARGET - ok.len()));
        assert_eq!(ok.len(), MAX_TARGET);
        assert_eq!(plan_uri(&ok), Action::Browse(ok));
    }

    #[test]
    fn editor_template_expands_to_argv_not_a_shell() {
        let argv = expand_editor(
            r#"code -g {file}:{line}:{col}"#,
            r"C:\src\main.rs",
            Some(10),
            Some(4),
        )
        .unwrap();
        assert_eq!(
            argv,
            vec![
                "code".to_string(),
                "-g".to_string(),
                r"C:\src\main.rs:10:4".to_string()
            ]
        );
        let cmd = editor_command(&argv).unwrap();
        assert_eq!(cmd.get_program(), std::ffi::OsStr::new("code"));
        let args: Vec<_> = cmd.get_args().map(|a| a.to_owned()).collect();
        assert_eq!(
            args,
            vec![
                std::ffi::OsString::from("-g"),
                std::ffi::OsString::from(r"C:\src\main.rs:10:4"),
            ]
        );
        assert!(!cmd.get_args().any(|a| a == "/c" || a == "start"));

        // A quoted program with spaces is one argument. The path's spaces
        // stay inside the substituted argument, they do not split it.
        let argv = expand_editor(
            r#""C:\Program Files\Microsoft VS Code\Code.exe" -g {file}:{line}:{col}"#,
            r"C:\src\my file.rs",
            Some(12),
            Some(3),
        )
        .unwrap();
        assert_eq!(argv[0], r"C:\Program Files\Microsoft VS Code\Code.exe");
        assert_eq!(argv[2], r"C:\src\my file.rs:12:3");
        let cmd = editor_command(&argv).unwrap();
        assert_eq!(
            cmd.get_program(),
            std::ffi::OsStr::new(r"C:\Program Files\Microsoft VS Code\Code.exe")
        );
        assert_eq!(cmd.get_args().count(), 2);

        // No column: the colon that only introduced {col} is not left behind.
        let argv = expand_editor("code -g {file}:{line}:{col}", "a.rs", Some(4), None).unwrap();
        assert_eq!(argv[2], "a.rs:4");

        // A shell is not an editor, even written as an argument vector.
        assert!(editor_command(&[
            "cmd".into(),
            "/c".into(),
            "start".into(),
            "https://x".into()
        ])
        .is_none());
        assert!(editor_command(&[
            r"C:\Windows\System32\cmd.exe".into(),
            "/c".into(),
            "start".into(),
            r"C:\src\a.rs".into()
        ])
        .is_none());
        let spans = links_in_row(&row("src/main.rs:10:4"));
        assert!(matches!(
            spans[0].activate(Some(r"C:\work"), Some(r"cmd /c start {file}")),
            Action::Refuse {
                reason: RefuseReason::Editor,
                ..
            }
        ));
    }

    #[test]
    fn relative_path_resolves_against_cwd_hook() {
        assert_eq!(cwd_hook(Some(r"  C:\src  ")).as_deref(), Some(r"C:\src"));
        assert_eq!(cwd_hook(Some("")), None);
        assert_eq!(cwd_hook(None), None);
        assert_eq!(cwd_hook(Some("C:\\src\u{202E}")), None);
        assert_eq!(cwd_hook(Some(r"\\evil\share")), None);
        assert_eq!(
            resolve_against_cwd("src/main.rs", Some(r"C:\work")).as_deref(),
            Some(r"C:\work\src\main.rs")
        );
        assert_eq!(
            resolve_against_cwd(r".\src\main.rs", Some(r"C:\work")).as_deref(),
            Some(r"C:\work\src\main.rs")
        );
        // Drive root keeps its slash; joining must not produce `\\`.
        assert_eq!(
            resolve_against_cwd(r"src\a.rs", Some(r"D:\")).as_deref(),
            Some(r"D:\src\a.rs")
        );
        // The file is not on disk. The intent is still Edit; settle is
        // what raises the missing-file card, so the UI thread does not stat.
        let spans = links_in_row(&row("src/main.rs:10:4"));
        match spans[0].activate(Some(r"C:\work"), Some("code -g {file}:{line}:{col}")) {
            Action::Edit { path, .. } => {
                assert_eq!(path, r"C:\work\src\main.rs");
                assert!(matches!(
                    settle(
                        Action::Edit {
                            argv: vec!["code".into()],
                            path: path.clone(),
                        },
                        |_| false,
                        |_| None,
                        || None,
                    ),
                    Action::Refuse {
                        reason: RefuseReason::Missing,
                        ..
                    }
                ));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            spans[0].tooltip(Some(r"C:\work")).text(),
            r"C:\work\src\main.rs:10:4"
        );
    }

    #[test]
    fn code_cmd_resolves_to_the_sibling_code_exe() {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("bayan-link-{n}"));
        let bin = root.join("bin");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(bin.join("code.cmd"), b"@echo off\r\n").unwrap();
        std::fs::write(root.join("Code.exe"), b"MZ").unwrap();
        let found = find_code_exe_in(std::iter::once(&bin));
        let found = found.expect("sibling Code.exe");
        assert_eq!(found.file_name().and_then(|s| s.to_str()), Some("Code.exe"));
        let _ = std::fs::remove_dir_all(&root);
        // A cmd shim with no real exe is not an editor we can spawn.
        // Its parent must not be the directory that holds Code.exe above:
        // `..\Code.exe` is how the shim case resolves, and Windows will
        // see that file.
        let alone_root = std::env::temp_dir().join(format!("bayan-link-nocode-{n}"));
        let alone = alone_root.join("bin");
        let _ = std::fs::remove_dir_all(&alone_root);
        std::fs::create_dir_all(&alone).unwrap();
        std::fs::write(alone.join("code.cmd"), b"@echo off\r\n").unwrap();
        assert!(find_code_exe_in(std::iter::once(&alone)).is_none());
        let _ = std::fs::remove_dir_all(&alone_root);
    }

    #[test]
    fn an_elevated_editor_lookup_ignores_path_and_user_installs() {
        let root = std::env::temp_dir().join(format!("bayan-code-elev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let path_bin = root.join("user-path");
        let program_files = root.join("Program Files");
        let local = root.join("Local");
        let install = program_files.join("Microsoft VS Code");
        let user_install = local.join("Programs").join("Microsoft VS Code");
        std::fs::create_dir_all(&path_bin).unwrap();
        std::fs::create_dir_all(&install).unwrap();
        std::fs::create_dir_all(&user_install).unwrap();
        std::fs::write(path_bin.join("Code.exe"), b"MZ").unwrap();
        std::fs::write(user_install.join("Code.exe"), b"MZ").unwrap();
        let trusted = trusted_vscode_dirs(Some(&program_files), None);
        assert!(
            trusted.iter().all(|dir| !dir.starts_with(&local)),
            "LocalAppData is not a trusted editor folder"
        );
        assert!(
            code_exe_from(true, [&path_bin, &user_install], trusted.iter()).is_none(),
            "PATH and the user installer are not elevated editors"
        );
        assert!(code_exe_from(false, std::iter::once(&path_bin), trusted.iter()).is_some());
        std::fs::write(install.join("Code.exe"), b"MZ").unwrap();
        let trusted = trusted_vscode_dirs(Some(&program_files), None);
        let found = code_exe_from(true, std::iter::once(&path_bin), trusted.iter()).unwrap();
        assert_eq!(found, install.join("Code.exe"));
        let file = r"C:\src\main.rs";
        match settle_edit_default(
            file.to_string(),
            10,
            None,
            &|_: &str| true,
            &|_: &str| None,
            &|| None,
            true,
        ) {
            Action::Confirm { uri, host } => {
                assert_eq!(uri, file);
                assert_eq!(host, file);
            }
            other => panic!("expected a confirm card, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rtl_click_lands_on_the_link_under_the_glyph() {
        use crate::mouse::{column_for_click, GlyphBox};
        // The link is logical columns 3 and 4. The shaped RTL line draws
        // those on the left — the same boxes the mouse-reporting hit test
        // uses. `x / cell_w` at x = 2 would be column 0, which is not the link.
        let span = LinkSpan {
            start_col: 3,
            end_col: 5,
            kind: LinkKind::Url {
                uri: "https://example.com".into(),
            },
        };
        let boxes = [
            GlyphBox {
                x0: 40.0,
                x1: 50.0,
                col: 0,
            },
            GlyphBox {
                x0: 0.0,
                x1: 10.0,
                col: 4,
            },
            GlyphBox {
                x0: 10.0,
                x1: 20.0,
                col: 3,
            },
        ];
        let left = column_for_click(2.0, &boxes, 10.0, 5, 80, 0);
        assert_eq!(left, 4);
        assert_eq!((2.0_f32 / 10.0).floor() as usize, 0);
        assert!(span.contains(left));
        assert!(!span.contains(0), "a grid multiply would miss the link");
        let right = column_for_click(45.0, &boxes, 10.0, 5, 80, 0);
        assert_eq!(right, 0);
        assert!(!span.contains(right));
        // An LTR run is not mirrored onto the link.
        let ltr = [
            GlyphBox {
                x0: 0.0,
                x1: 10.0,
                col: 0,
            },
            GlyphBox {
                x0: 10.0,
                x1: 20.0,
                col: 1,
            },
        ];
        assert!(!span.contains(column_for_click(1.0, &ltr, 10.0, 2, 80, 0)));
    }

    #[test]
    fn ctrl_click_opens_a_link_and_shift_keeps_selection() {
        // Tracking on: a plain click is the program's, even on a link.
        assert_eq!(
            click_owner(false, true, false, false, true),
            ClickOwner::Program
        );
        // Ctrl+click is the link, tracking or not.
        assert_eq!(
            click_owner(false, true, false, true, true),
            ClickOwner::Link
        );
        assert_eq!(
            click_owner(false, false, false, true, true),
            ClickOwner::Link
        );
        // Shift keeps local selection, and it wins over Ctrl.
        assert_eq!(
            click_owner(false, true, true, false, true),
            ClickOwner::Local
        );
        assert_eq!(
            click_owner(false, true, true, true, true),
            ClickOwner::Local
        );
        assert_eq!(
            click_owner(false, false, true, true, true),
            ClickOwner::Local
        );
        // Ctrl+click on a cell that is not a link still reports.
        assert_eq!(
            click_owner(false, true, false, true, false),
            ClickOwner::Program
        );
        // No tracking, no ctrl: selection, link or not.
        assert_eq!(
            click_owner(false, false, false, false, true),
            ClickOwner::Local
        );
        assert_eq!(
            click_owner(false, false, false, false, false),
            ClickOwner::Local
        );
    }

    #[test]
    fn overlay_blocks_a_ctrl_click_on_a_link() {
        // The refused-link card, the paste guard, settings, the cockpit:
        // Ctrl+click underneath does not open, and it does not fall
        // through into a selection or a mouse report.
        assert_eq!(
            click_owner(true, true, false, true, true),
            ClickOwner::Blocked
        );
        assert_eq!(
            click_owner(true, false, false, true, true),
            ClickOwner::Blocked
        );
        assert_eq!(
            click_owner(true, true, true, true, true),
            ClickOwner::Blocked
        );
        assert_eq!(
            click_owner(true, false, false, false, false),
            ClickOwner::Blocked
        );
    }

    #[test]
    fn route_reports_ctrl_as_a_modifier_the_link_decision_is_separate() {
        // Route does not know about links. Ctrl is a modifier bit on the
        // report. The window asks click_owner first and only calls press
        // when the owner is the program — the cell is the same one.
        let mut route = crate::mouse::Route::default();
        let proto = crate::mouse::Proto {
            clicks: true,
            sgr: true,
            ..crate::mouse::Proto::default()
        };
        let cell = crate::mouse::Cell {
            pane: 1,
            row: 0,
            col: 4,
        };
        let out = route.press(
            cell,
            crate::mouse::Btn::Left,
            proto,
            crate::mouse::Mods {
                ctrl: true,
                ..crate::mouse::Mods::default()
            },
        );
        let bytes = out.expect("tracking consumes the press").expect("SGR");
        assert_eq!(bytes.pane, 1);
        assert_eq!(bytes.bytes, b"\x1b[<16;5;1M");
        assert_eq!(
            click_owner(false, true, false, true, true),
            ClickOwner::Link
        );
    }

    #[test]
    fn editor_config_key_round_trips() {
        let cfg: crate::config::UserConfig =
            serde_json::from_str(r#"{"editor":"code -g {file}:{line}:{col}"}"#).unwrap();
        assert_eq!(cfg.editor.as_deref(), Some("code -g {file}:{line}:{col}"));
        assert!(crate::config::UserConfig::default().editor.is_none());
    }

    /// A drive path under the temp dir, created for the test. Each call
    /// gets its own directory so the suite can run in parallel.
    fn scratch(name: &str) -> (String, String) {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("bayan-link-qa-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&path, b"x").unwrap();
        let raw = path.display().to_string();
        let raw = raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string();
        let full = crate::term::accept_local_cwd(&raw).expect("temp file is a drive path");
        let cwd = full
            .rsplit_once('\\')
            .map(|(d, _)| d.to_string())
            .expect("parent");
        (cwd, full)
    }

    #[test]
    fn unc_paths_are_not_opened() {
        for uri in [
            "file://///evil/share/x.txt",
            "file:///%5C%5Cevil%5Cshare%5Cx.txt",
            "file://localhost/%5C%5Cevil%5Cshare%5Cx.txt",
            "file://localhost/%2F%2Fevil%2Fshare%2Fx.txt",
            r"file:///\\evil\share\x",
            r"file:///\\?\UNC\evil\s",
            r"file:///\\.\UNC\evil\s",
            r"file:///\??\UNC\evil\s",
        ] {
            assert!(
                file_uri_path(uri).is_none(),
                "decoded a UNC path from {uri}"
            );
            assert!(
                matches!(
                    plan_uri(uri),
                    Action::Refuse {
                        reason: RefuseReason::BadFile,
                        ..
                    }
                ),
                "{uri} -> {:?}",
                plan_uri(uri)
            );
        }
        for path in [
            r"\\?\UNC\evil\s",
            r"\\evil\share\a.rs",
            "//evil/share/a.rs",
            r"\\.\pipe\bayan",
            r"\??\C:\Windows\a.rs",
            r"\\?\C:\Windows\a.rs",
        ] {
            assert_eq!(resolve_against_cwd(path, Some(r"C:\work")), None, "{path}");
            assert_eq!(local_file_probe(path), Probe::NotLocal, "stat of {path}");
        }
        assert_eq!(cwd_hook(Some(r"\\evil\share")), None);
        assert_eq!(cwd_hook(Some(r"//evil/share")), None);
        assert_eq!(cwd_hook(Some(r"\\?\UNC\evil\s")), None);
        assert_eq!(cwd_hook(Some(r"\\.\C:\x")), None);
        assert_eq!(cwd_hook(Some(r"\??\C:\x")), None);

        let spans = links_in_row(&row(r"\\evil\share\a.rs:12"));
        assert_eq!(spans.len(), 1, "{spans:?}");
        assert!(matches!(
            spans[0].activate(Some(r"C:\work"), Some("code -g {file}:{line}:{col}")),
            Action::Refuse {
                reason: RefuseReason::BadFile,
                ..
            }
        ));
        let spans = links_in_row(&row("//evil/share/a.rs:3"));
        assert_eq!(spans.len(), 1, "{spans:?}");
        assert!(matches!(
            spans[0].activate(None, Some(r"C:\Program Files\Code.exe")),
            Action::Refuse {
                reason: RefuseReason::BadFile,
                ..
            }
        ));
        // Not an editor argument and not an association open.
        assert!(!matches!(
            spans[0].activate(Some(r"C:\work"), None),
            Action::OpenPath(_) | Action::Edit { .. } | Action::Reveal(_) | Action::Browse(_)
        ));
    }

    #[test]
    fn dangerous_extensions_are_not_association_opened() {
        // The old blocklist, kept as a fixture, plus the extensions that
        // used to reach ShellExecuteW, plus PATHEXT's built-in default
        // and a custom PATHEXT-shaped extension. None of them are
        // association-opened. No extension is not, either.
        let exts = [
            ".com",
            ".exe",
            ".bat",
            ".cmd",
            ".lnk",
            ".url",
            ".hta",
            ".scr",
            ".msi",
            ".ps1",
            ".vbs",
            ".vbe",
            ".js",
            ".jse",
            ".wsf",
            ".wsh",
            ".cpl",
            ".appref-ms",
            ".library-ms",
            ".search-ms",
            ".settingcontent-ms",
            ".application",
            ".reg",
            ".pif",
            ".msc",
            ".chm",
            ".jar",
            ".diagcab",
            ".website",
            ".wsc",
            ".sct",
            ".xbap",
            ".mht",
            ".msp",
            ".msu",
            ".ppkg",
            ".msix",
            ".appx",
            ".appinstaller",
            ".rdp",
            ".theme",
            ".themepack",
            ".scf",
            ".searchConnector-ms",
            ".iso",
            ".img",
            ".vhd",
            ".vhdx",
            ".foo",
            ".csv",
            ".svg",
            "",
        ];
        for ext in exts {
            let uri = format!("file:///C:/qa/evil{ext}");
            match plan_uri(&uri) {
                Action::Reveal(path) => {
                    assert!(!path.to_ascii_lowercase().contains("cmd /c"), "{path}");
                    let settled = settle(
                        Action::Reveal(path),
                        |_| true,
                        |_| None,
                        || panic!("reveal must not search for an editor"),
                    );
                    assert!(
                        matches!(settled, Action::Reveal(_)),
                        "{ext} settled to {settled:?}"
                    );
                }
                Action::Refuse { .. } => {}
                other => panic!("{ext} -> {other:?}"),
            }
            if !ext.is_empty() {
                let upper = format!("file:///C:/qa/evil{}", ext.to_ascii_uppercase());
                assert!(
                    matches!(plan_uri(&upper), Action::Reveal(_) | Action::Refuse { .. }),
                    "{upper}"
                );
                assert!(!matches!(plan_uri(&upper), Action::OpenPath(_)), "{upper}");
            }
        }
        // Final extension wins. A trailing dot is ignored, the way Windows ignores it.
        assert!(matches!(
            plan_uri("file:///C:/qa/evil.exe.txt"),
            Action::OpenPath(ref p) if p.ends_with(r"evil.exe.txt")
        ));
        assert!(matches!(
            plan_uri("file:///C:/qa/evil.txt.exe"),
            Action::Reveal(_)
        ));
        assert!(matches!(
            plan_uri("file:///C:/qa/evil.exe."),
            Action::Reveal(_)
        ));
        // Enter on a refusal does not open. A confirm card is the one that does.
        assert_eq!(card_decision(true, false, false), CardDecision::Dismiss);
        assert_eq!(card_decision(false, true, false), CardDecision::Dismiss);
    }

    #[test]
    fn file_line_goes_to_the_editor_or_explorer_select() {
        let (cwd, bat) = scratch("setup.bat");
        let leaf = bat.rsplit('\\').next().unwrap();
        let spans = links_in_row(&row(&format!("{leaf}:1")));
        assert_eq!(spans.len(), 1, "{spans:?}");
        // No editor yet: the intent defers exists and code.exe to the link thread.
        match spans[0].activate(Some(&cwd), None) {
            Action::EditDefault { path, line, col } => {
                assert_eq!(path, bat);
                assert_eq!(line, 1);
                assert!(col.is_none());
                let settled = settle(
                    Action::EditDefault { path, line, col },
                    |_| true,
                    |_| None,
                    || None,
                );
                match settled {
                    Action::Reveal(path) => {
                        assert_eq!(path, bat);
                        assert_eq!(select_arg(&path), format!(r#"/select,"{path}""#));
                        let prog = explorer_exe(Some(r"C:\Windows"));
                        assert_eq!(prog, r"C:\Windows\explorer.exe");
                        assert!(!prog.to_ascii_lowercase().contains("cmd"));
                        assert!(!select_arg(&path).contains("/c"));
                        assert!(runs_off_ui_thread(&Action::Reveal(path)));
                    }
                    other => panic!("{other:?}"),
                }
            }
            other => panic!("{other:?}"),
        }
        // CI's temp dir is 8.3 (`RUNNER~1`): expand it the way the link thread does.
        let long = win_long_path(&bat).unwrap_or_else(|| bat.clone());
        let code = || Some(r"C:\Program Files\Code.exe".to_string());
        match settle(
            spans[0].activate(Some(&cwd), None),
            |_| true,
            win_long_path,
            code,
        ) {
            Action::Edit { argv, path } => {
                assert_eq!(path, long);
                assert_eq!(argv[0], r"C:\Program Files\Code.exe");
                assert_eq!(argv[1], "-g");
                assert_eq!(argv[2], format!("{long}:1"));
                assert!(editor_command(&argv).is_some());
            }
            other => panic!("{other:?}"),
        }
        // Configured editor, still no association fallback.
        match spans[0].activate(Some(&cwd), Some("code -g {file}:{line}:{col}")) {
            Action::Edit { argv, path } => {
                assert_eq!(path, bat);
                assert_eq!(argv[0], "code");
                assert_eq!(argv[2], format!("{bat}:1"));
            }
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn relative_path_without_cwd_is_refused() {
        assert_eq!(resolve_against_cwd("src/main.rs", None), None);
        assert_eq!(resolve_against_cwd(r".\src\main.rs", None), None);
        let spans = links_in_row(&row("src/main.rs:10:4"));
        assert!(matches!(
            spans[0].activate(None, Some("code -g {file}:{line}:{col}")),
            Action::Refuse {
                reason: RefuseReason::BadFile,
                ..
            }
        ));
        assert!(matches!(
            spans[0].activate(None, None),
            Action::Refuse {
                reason: RefuseReason::BadFile,
                ..
            }
        ));
        // A reported UNC cwd is not a directory to join onto.
        assert!(matches!(
            spans[0].activate(Some(r"\\evil\share"), Some("code -g {file}:{line}")),
            Action::Refuse {
                reason: RefuseReason::BadFile,
                ..
            }
        ));
    }

    #[test]
    fn a_path_off_the_local_drives_is_refused_not_revealed() {
        // The probe found a junction to a share, or a mapped network drive.
        // Every action that would touch the path refuses with NotLocal;
        // a `~` component does not turn it into a reveal.
        let not_local = |_: &str| Probe::NotLocal;
        let is_not_local = |a: &Action| {
            matches!(
                a,
                Action::Refuse {
                    reason: RefuseReason::NotLocal,
                    ..
                }
            )
        };
        for action in [
            Action::OpenPath(r"C:\proj\notes.txt".into()),
            Action::Reveal(r"C:\proj\tool.exe".into()),
            Action::Reveal(r"C:\PROGRA~1\proj\a.txt".into()),
            Action::Edit {
                argv: vec!["code".into(), r"C:\proj\a.rs".into()],
                path: r"C:\proj\a.rs".into(),
            },
            Action::EditDefault {
                path: r"C:\proj\a.rs".into(),
                line: 3,
                col: None,
            },
        ] {
            let settled = settle(action.clone(), not_local, |_| None, || None);
            assert!(is_not_local(&settled), "{action:?} -> {settled:?}");
        }
        assert!(!RefuseReason::NotLocal.label().is_empty());
    }

    #[test]
    fn missing_file_is_refused() {
        let missing_txt = plan_uri(r"file:///C:/bayan-qa-missing/no-such.txt");
        assert!(
            matches!(missing_txt, Action::OpenPath(_)),
            "{missing_txt:?}"
        );
        assert!(matches!(
            settle(missing_txt, |_| false, |_| None, || None),
            Action::Refuse {
                reason: RefuseReason::Missing,
                ..
            }
        ));
        let spans = links_in_row(&row(r"C:\bayan-qa-missing\no-such.rs:3"));
        match spans[0].activate(Some(r"D:\other"), Some("code -g {file}:{line}")) {
            Action::Edit { path, .. } => {
                assert!(matches!(
                    settle(
                        Action::Edit {
                            argv: vec!["code".into()],
                            path,
                        },
                        |_| false,
                        |_| None,
                        || None,
                    ),
                    Action::Refuse {
                        reason: RefuseReason::Missing,
                        ..
                    }
                ));
            }
            other => panic!("{other:?}"),
        }
        match spans[0].activate(Some(r"D:\other"), None) {
            Action::EditDefault { path, line, col } => {
                assert!(matches!(
                    settle(
                        Action::EditDefault { path, line, col },
                        |_| false,
                        |_| None,
                        || None,
                    ),
                    Action::Refuse {
                        reason: RefuseReason::Missing,
                        ..
                    }
                ));
            }
            other => panic!("{other:?}"),
        }
        // A real text file is still an association intent. An executable
        // is revealed, even when it exists.
        let (txt_dir, txt) = scratch("note.txt");
        let uri = format!("file:///{}", txt.replace('\\', "/"));
        assert_eq!(plan_uri(&uri), Action::OpenPath(txt));
        let (exe_dir, exe) = scratch("evil.exe");
        let uri = format!("file:///{}", exe.replace('\\', "/"));
        match plan_uri(&uri) {
            Action::Reveal(path) => {
                assert_eq!(path, exe);
                assert!(matches!(
                    settle(Action::Reveal(path), |_| true, |_| None, || None),
                    Action::Reveal(_)
                ));
            }
            other => panic!("{other:?}"),
        }
        let _ = std::fs::remove_dir_all(&txt_dir);
        let _ = std::fs::remove_dir_all(&exe_dir);
    }

    #[test]
    fn editor_placeholder_is_substituted_once() {
        let argv = expand_editor(
            "code -g {file}:{line}:{col}",
            r"C:\src\a{line}b.rs",
            Some(9),
            Some(2),
        )
        .unwrap();
        assert_eq!(argv[2], r"C:\src\a{line}b.rs:9:2");
        let argv = expand_editor("code {file}", r"C:\src\a{file}b.rs", None, None).unwrap();
        assert_eq!(argv[1], r"C:\src\a{file}b.rs");
        // The colon that only introduced an empty placeholder is still dropped,
        // and it is the template's colon, not a colon inside the path.
        let argv = expand_editor(
            "code -g {file}:{line}:{col}",
            r"C:\src\a{line}b.rs",
            Some(4),
            None,
        )
        .unwrap();
        assert_eq!(argv[2], r"C:\src\a{line}b.rs:4");
    }

    #[test]
    fn absolute_path_cannot_become_an_editor_flag() {
        let (cwd, full) = scratch("-n.rs");
        let spans = links_in_row(&row("-n.rs:2"));
        match spans[0].activate(Some(&cwd), Some("code -g {file}:{line}")) {
            Action::Edit { argv, path } => {
                assert_eq!(path, full);
                assert_eq!(argv[0], "code");
                assert_eq!(argv[1], "-g");
                assert_eq!(argv[2], format!("{full}:2"));
                assert!(argv[2].as_bytes()[1] == b':', "{argv:?}");
                assert!(!argv[2].starts_with('-'), "{argv:?}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            resolve_against_cwd("-n.rs", Some(&cwd)).as_deref(),
            Some(full.as_str())
        );
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn stray_percent_is_not_a_control_character() {
        assert_eq!(
            plan_uri("http://a/100%"),
            Action::Browse("http://a/100%".into())
        );
        // Not two hex digits: a literal percent, not "control characters".
        assert_eq!(
            plan_uri("https://example.com/%ZZ"),
            Action::Browse("https://example.com/%ZZ".into())
        );
        assert_eq!(
            plan_uri("https://example.com/%E"),
            Action::Browse("https://example.com/%E".into())
        );
        match plan_uri("https://example.com/%00") {
            Action::Refuse {
                reason: RefuseReason::ControlOrBidi,
                ..
            } => {}
            other => panic!("encoded NUL -> {other:?}"),
        }
        match plan_uri("https://example.com/%E2%80%AEhidden") {
            Action::Refuse {
                reason: RefuseReason::ControlOrBidi,
                shown,
            } => {
                // The card shows the escape, not a live RLO.
                assert!(shown.contains("%E2%80%AE"), "{shown}");
                assert!(!shown.contains('\u{202E}'), "{shown}");
            }
            other => panic!("encoded RLO -> {other:?}"),
        }
    }

    #[test]
    fn extra_invisible_characters_are_forbidden() {
        let chars = [
            '\u{00AD}',
            '\u{034F}',
            '\u{2061}',
            '\u{2062}',
            '\u{2063}',
            '\u{2064}',
            '\u{FFF9}',
            '\u{FFFA}',
            '\u{FFFB}',
            '\u{E0000}',
            '\u{E0001}',
            '\u{E007F}',
        ];
        for c in chars {
            assert!(is_forbidden(c), "U+{:04X}", c as u32);
            let uri = format!("https://example.com/{c}x");
            match plan_uri(&uri) {
                Action::Refuse {
                    reason: RefuseReason::ControlOrBidi,
                    shown,
                } => assert!(!shown.chars().any(is_forbidden), "{shown}"),
                other => panic!("U+{:04X} -> {other:?}", c as u32),
            }
        }
        assert!(!is_forbidden('a'));
        assert!(!is_forbidden('ع'));
    }

    #[test]
    fn path_with_a_space_is_not_a_partial_link() {
        assert!(
            files_in(r"C:\x y\a.rs:12").is_empty(),
            "the tail of a spaced path must not be a link"
        );
        assert!(files_in(r"C:\x y\a.rs(12, 1)").is_empty());
        assert_eq!(
            files_in("see src/main.rs:10"),
            vec![("src/main.rs".into(), 10, None, "src/main.rs:10".into())]
        );
        assert_eq!(
            files_in(r"error at C:\src\a.rs:10"),
            vec![(r"C:\src\a.rs".into(), 10, None, r"C:\src\a.rs:10".into())]
        );
    }

    #[test]
    fn hidden_cells_are_not_links() {
        let mut cells = row("click");
        for c in &mut cells {
            c.osc_id = Some("id".into());
            c.osc_uri = Some("https://example.com/secret".into());
        }
        cells[2].hidden = true;
        let spans = links_in_row(&cells);
        assert!(spans.iter().all(|s| !s.contains(2)), "{spans:?}");
        assert!(spans.iter().any(|s| s.contains(0)), "{spans:?}");
        assert!(spans.iter().any(|s| s.contains(4)), "{spans:?}");
        let mut all_hidden = cells.clone();
        for c in &mut all_hidden {
            c.hidden = true;
        }
        assert!(links_in_row(&all_hidden).is_empty());
    }

    #[test]
    fn link_row_cache_reuses_spans_until_invalidated() {
        let mut cache = SpanCache::default();
        let mut builds = 0u32;
        let sample = vec![LinkSpan {
            start_col: 0,
            end_col: 4,
            kind: LinkKind::Url {
                uri: "https://example.com".into(),
            },
        }];
        let first = {
            builds += 1;
            cache.insert(7, 0, sample.clone());
            cache.get(7, 0).unwrap()
        };
        assert_eq!(first, sample);
        assert_eq!(cache.get(7, 0), Some(sample.clone()));
        assert_eq!(builds, 1, "a hit must not rebuild the row");
        assert!(cache.get(7, 1).is_none());
        cache.invalidate_pane(7);
        assert!(cache.get(7, 0).is_none(), "damage drops the pane");
        cache.insert(7, 0, sample.clone());
        cache.insert(8, 0, sample.clone());
        cache.clear();
        assert!(cache.get(7, 0).is_none());
        assert!(cache.get(8, 0).is_none());
    }

    #[test]
    fn shell_helpers_include_script_hosts() {
        for name in [
            "mshta",
            "mshta.exe",
            r"C:\Windows\System32\mshta.exe",
            "wscript",
            "wscript.exe",
            "cscript",
            "cscript.exe",
            "rundll32",
            "rundll32.exe",
            r"C:\Windows\SysWOW64\rundll32.exe",
            "regsvr32",
            "regsvr32.exe",
            "msiexec",
            "msiexec.exe",
            "mmc",
            "mmc.exe",
            "hh",
            "hh.exe",
            r"C:\Windows\hh.exe",
        ] {
            assert!(
                editor_command(&[name.into(), r"C:\src\a.rs".into()]).is_none(),
                "{name} was accepted as an editor"
            );
        }
    }

    #[test]
    fn userinfo_highlights_the_real_host_and_asks() {
        let spans = links_in_row(&row("see http://good.com@evil.com/a next"));
        assert_eq!(spans.len(), 1, "{spans:?}");
        let tip = spans[0].tooltip(None);
        assert!(tip.host.starts_with("http://evil.com"), "{}", tip.host);
        assert!(tip.text().contains("good.com@evil.com"), "{}", tip.text());
        match spans[0].activate(None, None) {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "evil.com");
                assert_eq!(uri, "http://good.com@evil.com/a");
                assert!(!runs_off_ui_thread(&Action::Confirm {
                    uri: uri.clone(),
                    host: host.clone(),
                }));
                assert_eq!(card_decision(true, false, true), CardDecision::Open);
                assert_eq!(card_decision(false, true, true), CardDecision::Dismiss);
                assert_eq!(card_decision(false, false, true), CardDecision::Ignore);
            }
            other => panic!("{other:?}"),
        }
        // No userinfo: open, and the tooltip names the full host.
        assert_eq!(
            plan_uri("https://evil.com/a"),
            Action::Browse("https://evil.com/a".into())
        );
        let plain = links_in_row(&row("https://evil.com/a"));
        let plain_tip = plain[0].tooltip(None).text();
        assert!(plain_tip.starts_with("https://evil.com"), "{plain_tip}");
        assert!(plain_tip.ends_with("evil.com/a"), "{plain_tip}");
        // user:pass@host is the same card. The host is after the last @.
        match plan_uri("http://user:secret@good.com@evil.com/x") {
            Action::Confirm { host, .. } => assert_eq!(host, "evil.com"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn opens_leave_the_ui_thread() {
        assert!(runs_off_ui_thread(&Action::Browse(
            "https://example.com".into()
        )));
        assert!(runs_off_ui_thread(&Action::OpenPath(r"C:\a.txt".into())));
        assert!(runs_off_ui_thread(&Action::Reveal(r"C:\a.txt".into())));
        assert!(runs_off_ui_thread(&Action::Edit {
            argv: vec!["code".into()],
            path: r"C:\a.txt".into(),
        }));
        assert!(runs_off_ui_thread(&Action::EditDefault {
            path: r"C:\a.rs".into(),
            line: 1,
            col: None,
        }));
        assert!(!runs_off_ui_thread(&Action::Refuse {
            reason: RefuseReason::Scheme,
            shown: String::new(),
        }));
        assert!(!runs_off_ui_thread(&Action::Confirm {
            uri: "http://a@b".into(),
            host: "b".into(),
        }));
        assert!(!perform_open(&Action::Refuse {
            reason: RefuseReason::Scheme,
            shown: "x".into(),
        }));
        assert!(!perform_open(&Action::Confirm {
            uri: "http://a@b".into(),
            host: "b".into(),
        }));
        assert!(!perform_open(&Action::EditDefault {
            path: r"C:\a.rs".into(),
            line: 1,
            col: None,
        }));
    }

    #[test]
    fn association_allowlist_opens_only_documents_and_media() {
        for ext in [
            ".txt", ".md", ".log", ".json", ".pdf", ".png", ".jpg", ".jpeg", ".gif", ".webp",
            ".bmp",
        ] {
            let uri = format!("file:///C:/qa/note{ext}");
            match plan_uri(&uri) {
                Action::OpenPath(path) => {
                    assert!(path.to_ascii_lowercase().ends_with(ext), "{path}");
                    assert!(matches!(
                        settle(Action::OpenPath(path.clone()), |_| false, |_| None, || None),
                        Action::Refuse {
                            reason: RefuseReason::Missing,
                            ..
                        }
                    ));
                    assert!(matches!(
                        settle(Action::OpenPath(path), |_| true, |_| None, || None),
                        Action::OpenPath(_)
                    ));
                }
                other => panic!("{ext} -> {other:?}"),
            }
            let upper = format!("file:///C:/qa/note{}", ext.to_ascii_uppercase());
            assert!(matches!(plan_uri(&upper), Action::OpenPath(_)), "{upper}");
        }
        for ext in [".csv", ".svg"] {
            for uri in [
                format!("file:///C:/qa/note{ext}"),
                format!("file:///C:/qa/note{}", ext.to_ascii_uppercase()),
            ] {
                assert!(
                    matches!(plan_uri(&uri), Action::Reveal(_)),
                    "{uri} -> {:?}",
                    plan_uri(&uri)
                );
                assert!(!matches!(plan_uri(&uri), Action::OpenPath(_)), "{uri}");
            }
        }
    }

    #[test]
    fn ads_colon_after_the_drive_is_rejected() {
        assert_eq!(crate::term::accept_local_cwd(r"C:\a.txt:evil.exe"), None);
        assert_eq!(crate::term::accept_local_cwd(r"C:\evil.exe::$DATA"), None);
        assert!(leaf_for_extension(r"C:\a.txt:evil.exe").is_empty());
        assert!(!leaf_for_extension(r"C:\a.txt:evil.exe").ends_with(".txt"));
        assert!(matches!(
            plan_uri("file:///C:/a.txt:evil.exe"),
            Action::Refuse {
                reason: RefuseReason::BadFile,
                ..
            }
        ));
        assert!(matches!(
            plan_uri("file:///C:/a.txt%3Aevil.exe"),
            Action::Refuse {
                reason: RefuseReason::BadFile,
                ..
            }
        ));
        assert!(!matches!(
            plan_uri("file:///C:/a.txt:evil.exe"),
            Action::OpenPath(_)
        ));
    }

    #[test]
    fn short_names_are_expanded_before_open() {
        let open = settle(
            Action::OpenPath(r"C:\X~1.APP".into()),
            |_| true,
            |_| Some(r"C:\notes.txt".into()),
            || None,
        );
        assert_eq!(open, Action::OpenPath(r"C:\notes.txt".into()));

        let exe = settle(
            Action::Reveal(r"C:\X~1.APP".into()),
            |_| true,
            |_| Some(r"C:\evil.exe".into()),
            || None,
        );
        assert!(matches!(exe, Action::Reveal(ref p) if p == r"C:\evil.exe"));

        let unexpanded = settle(
            Action::OpenPath(r"C:\X~1.TXT".into()),
            |_| true,
            |_| None,
            || None,
        );
        assert!(matches!(unexpanded, Action::Reveal(_)), "{unexpanded:?}");

        let calls = std::cell::RefCell::new(Vec::new());
        let unc = settle(
            Action::OpenPath(r"C:\X~1.APP".into()),
            |p| {
                assert!(!p.starts_with(r"\\"), "must not stat {p}");
                calls.borrow_mut().push(p.to_string());
                true
            },
            |_| Some(r"\\evil\share\a.txt".into()),
            || None,
        );
        assert!(matches!(
            unc,
            Action::Refuse {
                reason: RefuseReason::BadFile,
                ..
            }
        ));
        assert_eq!(calls.borrow().as_slice(), [r"C:\X~1.APP".to_string()]);

        let missing = settle(
            Action::OpenPath(r"C:\NOTEXIST~1.TXT".into()),
            |_| false,
            |_| panic!("a missing short name is not expanded"),
            || None,
        );
        assert!(
            matches!(missing, Action::Reveal(_)),
            "unexpanded tilde reveals, {missing:?}"
        );
    }

    #[test]
    fn explorer_select_rejects_injection() {
        for bad in [
            r"C:\x,/root,\\evil\share",
            r"C:\foo\\bar",
            r"C:\foo//bar",
            "C:\\foo\"bar",
            r"C:\..\..\evil",
        ] {
            assert_eq!(cwd_hook(Some(bad)), None, "{bad}");
            assert_eq!(crate::term::accept_local_cwd(bad), None, "{bad}");
        }
        assert_eq!(
            crate::term::accept_local_cwd(r"C:\a\..\b").as_deref(),
            Some(r"C:\b")
        );
        assert_eq!(
            explorer_exe(Some(r"C:\Windows")),
            r"C:\Windows\explorer.exe"
        );
        assert_eq!(explorer_exe(Some(r"C:\evil")), r"C:\Windows\explorer.exe");
        assert_eq!(
            explorer_exe(Some(r"\\evil\share")),
            r"C:\Windows\explorer.exe"
        );
        assert_eq!(
            explorer_exe(Some(r"C:\Windows\..\evil")),
            r"C:\Windows\explorer.exe"
        );
        assert_eq!(explorer_exe(None), r"C:\Windows\explorer.exe");
        assert_eq!(select_arg(r"C:\qa\note.txt"), r#"/select,"C:\qa\note.txt""#);
        let prog = explorer_exe(Some(r"C:\Windows"));
        assert!(prog.to_ascii_lowercase().ends_with(r"\explorer.exe"));
        assert!(!prog.to_ascii_lowercase().contains("cmd"));
    }

    #[test]
    fn enter_on_an_uppercase_scheme_opens_the_browser() {
        let uri = "HTTPS://u@host/";
        // The old Enter check was case-sensitive and would reveal this.
        assert!(!uri.starts_with("https://"));
        assert!(!uri.starts_with("http://"));
        let open = confirm_open_from_uri(uri);
        assert_eq!(open, ConfirmOpen::Browse(uri.to_string()));
        assert_eq!(confirm_enter(&open), Action::Browse(uri.to_string()));
        assert!(confirm_enter_settles(&open));
    }

    #[test]
    fn enter_on_an_elevated_missing_editor_only_reveals() {
        let path = r"C:\Users\me\.bayan\config.json";
        let open = ConfirmOpen::RevealOnly(path.to_string());
        assert_eq!(confirm_enter(&open), Action::Reveal(path.to_string()));
        assert!(
            !confirm_enter_settles(&open),
            "Enter must not send this card through settle"
        );
        let reclassified = settle(
            Action::Reveal(path.to_string()),
            |_| true,
            |p: &str| Some(p.to_string()),
            || None,
        );
        assert!(
            matches!(reclassified, Action::OpenPath(ref got) if got == path),
            "settle would association-open the json file"
        );
    }

    #[test]
    fn a_planted_windir_does_not_choose_explorer() {
        let root = std::env::temp_dir().join(format!("bayan-windir-{}", std::process::id()));
        let windows = root.join("Windows");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&windows).unwrap();
        let planted = windows.display().to_string();
        let previous = std::env::var_os("WINDIR");
        std::env::set_var("WINDIR", &windows);
        let got = explorer_program();
        match &previous {
            Some(value) => std::env::set_var("WINDIR", value),
            None => std::env::remove_var("WINDIR"),
        }
        let planted_exe = format!(r"{planted}\explorer.exe");
        assert_ne!(
            got, planted_exe,
            "WINDIR is user-writable and must not choose explorer.exe"
        );
        assert!(got.to_ascii_lowercase().ends_with(r"\explorer.exe"));
        assert!(!got.to_ascii_lowercase().contains("users"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn idn_host_confirms_with_punycode() {
        assert_eq!(punycode_encode("münchen").as_deref(), Some("mnchen-3ya"));
        assert_eq!(punycode_encode("bücher").as_deref(), Some("bcher-kva"));
        match plan_uri("http://münchen.example/a") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "xn--mnchen-3ya.example");
                assert!(uri.contains("xn--mnchen-3ya.example"), "{uri}");
                assert!(!uri.contains('ü'), "{uri}");
                assert_eq!(uri, "http://xn--mnchen-3ya.example/a");
            }
            other => panic!("{other:?}"),
        }
        match plan_uri("http://user:secret@münchen.example:8080/a?q=1") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "xn--mnchen-3ya.example");
                assert_eq!(uri, "http://user:secret@xn--mnchen-3ya.example:8080/a?q=1");
            }
            other => panic!("{other:?}"),
        }
        match plan_uri("http://xn--mnchen-3ya.example/a") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "xn--mnchen-3ya.example");
                assert_eq!(uri, "http://xn--mnchen-3ya.example/a");
            }
            other => panic!("{other:?}"),
        }
        let tip = host_tooltip("http://münchen.example/a");
        assert!(
            tip.host.starts_with("http://xn--mnchen-3ya.example"),
            "{}",
            tip.host
        );
    }

    #[test]
    fn card_keys_say_whether_enter_opens() {
        let (ar, en) = card_key_lines(true);
        assert!(ar.contains("Enter يفتح"), "{ar}");
        assert!(en.contains("Enter opens"), "{en}");
        assert_eq!(card_title_prefix(true), "تأكد قبل الفتح");
        let (ar, en) = card_key_lines(false);
        assert!(ar.contains("Enter يغلق"), "{ar}");
        assert!(en.contains("Enter closes"), "{en}");
        assert_eq!(card_title_prefix(false), "رابط مرفوض");
        assert_ne!(card_key_lines(true), card_key_lines(false));
        assert_eq!(card_decision(true, false, true), CardDecision::Open);
        assert_eq!(card_decision(true, false, false), CardDecision::Dismiss);
        assert_eq!(card_decision(false, true, true), CardDecision::Dismiss);
    }

    /// Already rejected by `file_uri_path` before any stat or `ShellExecuteW`.
    /// No `OpenPath`, and no reveal of a network path.
    fn assert_file_link_refused(uri: &str) {
        assert!(
            file_uri_path(uri).is_none(),
            "decoded a path from {uri}: {:?}",
            file_uri_path(uri)
        );
        match plan_uri(uri) {
            Action::Refuse {
                reason: RefuseReason::BadFile,
                ..
            } => {}
            Action::OpenPath(path) => panic!("{uri} OpenPath {path}"),
            Action::Reveal(path) => panic!("{uri} revealed {path}"),
            other => panic!("{uri} -> {other:?}"),
        }
    }

    #[test]
    fn file_five_slash_unc_is_refused() {
        assert_file_link_refused("file://///evil.example/share/secret");
    }

    #[test]
    fn file_localhost_encoded_slashes_are_refused() {
        assert_file_link_refused("file://localhost/%2F%2Fevil.example/share/x");
    }

    #[test]
    fn file_empty_host_encoded_slashes_are_refused() {
        assert_file_link_refused("file:///%2F%2Fevil.example/share/x");
    }

    #[test]
    fn file_localhost_encoded_backslashes_are_refused() {
        assert_file_link_refused("file://localhost/%5C%5Cevil.example/share/x");
    }

    #[test]
    fn file_unc_variants_are_refused() {
        for uri in [
            "file://localhost/%2f%2fevil.example/share/x.txt",
            "file://localhost/%2F%2fevil.example/share/x",
            "file://localhost/%5c%5cevil.example/share/x.txt",
            "file:///%2f%5cEvil.example/share/x.txt",
            "file://localhost/%5C%2Fevil.example/share/x",
            "file://localhost/%252F%252Fevil.example/share/x.txt",
            "file:///%252F%252Fevil.example/share/x",
            "file://localhost/%255C%255Cevil.example/share/x.txt",
            r"file:///\\evil.example\share\secret",
            r"file://localhost/\\evil.example\share\x",
            r"file:///\evil.example\share\x.txt",
            "file:////evil.example/share/secret",
            "file:////evil.example/share/secret.txt",
            "file://////evil.example/share/secret.txt",
            "file://?/UNC/evil.example/share/x",
            "file://?/UNC/evil.example/share/x.txt",
            "file:///?/UNC/evil.example/share/x.txt",
            r"file:///\\?\UNC\evil.example\share\x.txt",
            r"file:///\??\UNC\evil\s",
        ] {
            assert_file_link_refused(uri);
        }
    }

    #[test]
    fn percent_encoded_host_confirms_with_punycode() {
        match plan_uri("https://%D0%B0pple.com/") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "xn--pple-43d.com");
                assert_eq!(uri, "https://xn--pple-43d.com/");
                assert!(!uri.to_ascii_lowercase().contains("%d0%b0"), "{uri}");
            }
            other => panic!("{other:?}"),
        }
        let tip = host_tooltip("https://%D0%B0pple.com/");
        assert!(
            tip.host.starts_with("https://xn--pple-43d.com"),
            "{}",
            tip.host
        );
        match plan_uri("http://good.com@%D0%B0pple.com/a") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "xn--pple-43d.com");
                assert_eq!(uri, "http://good.com@xn--pple-43d.com/a");
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(
            plan_uri("https://100%.example/"),
            Action::Refuse {
                reason: RefuseReason::Scheme,
                ..
            }
        ));
        match plan_uri("https://apple%2ecom/a") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "apple.com");
                assert_eq!(uri, "https://apple.com/a");
                assert!(!uri.contains('%'), "{uri}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            plan_uri("https://[::1]/"),
            Action::Browse("https://[::1]/".into())
        );
    }

    #[test]
    fn percent_encoded_ascii_host_confirms_with_decoded_name() {
        let cases = [
            (
                "https://%65vil.example/secret",
                "evil.example",
                "https://evil.example/secret",
            ),
            (
                "https://login.microsoft.com%2eevil.example/",
                "login.microsoft.com.evil.example",
                "https://login.microsoft.com.evil.example/",
            ),
            (
                "https://login.microsoft.com%2Eevil.example/",
                "login.microsoft.com.evil.example",
                "https://login.microsoft.com.evil.example/",
            ),
            ("https://%61pple.com/", "apple.com", "https://apple.com/"),
            (
                "https://user:secret@%65vil.example:8443/a?q=1",
                "evil.example",
                "https://user:secret@evil.example:8443/a?q=1",
            ),
            // The colons were already in the raw host, so this is an IPv6
            // literal, not a port smuggled by `%3A`. The opened URI keeps
            // the brackets and the port.
            ("https://[fe80::%31]/", "fe80::1", "https://[fe80::1]/"),
            (
                "https://[fe80::%31]:443/a",
                "fe80::1",
                "https://[fe80::1]:443/a",
            ),
        ];
        for (input, host, opened) in cases {
            match plan_uri(input) {
                Action::Confirm { uri, host: got } => {
                    assert_eq!(got, host, "{input}");
                    assert_eq!(uri, opened, "{input}");
                    assert!(!uri.contains('%'), "{input} opened {uri}");
                    let opened_host = http_authority(&uri).expect("opened uri");
                    assert_eq!(
                        display_host(&opened_host.host).as_deref(),
                        Some(got.as_str()),
                        "{input}"
                    );
                    assert_eq!(opened_host.port, http_authority(input).expect("input").port);
                    assert!(!runs_off_ui_thread(&Action::Confirm {
                        uri: uri.clone(),
                        host: got.clone(),
                    }));
                }
                other => panic!("{input} -> {other:?}"),
            }
            let tip = host_tooltip(input);
            assert!(
                tip.host.contains(&format!("://{host}"))
                    || tip.host.contains(&format!("://[{host}]")),
                "{input} tooltip {}",
                tip.host
            );
        }
        // A `%` in the path is not a host. This still opens with no card.
        assert_eq!(
            plan_uri("https://example.com/%65vil"),
            Action::Browse("https://example.com/%65vil".into())
        );
        assert_eq!(
            plan_uri("https://example.com/"),
            Action::Browse("https://example.com/".into())
        );
        let plain = host_tooltip("https://example.com/");
        assert_eq!(plain.host, "https://example.com");
        assert_eq!(plain.rest, "/");
    }

    #[test]
    fn punycode_label_confirms_before_open() {
        match plan_uri("https://XN--pple-43d.com/") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "XN--pple-43d.com");
                assert_eq!(uri, "https://XN--pple-43d.com/");
            }
            other => panic!("{other:?}"),
        }
        match plan_uri("https://sub.xn--80ak6aa92e.com/") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "sub.xn--80ak6aa92e.com");
                assert_eq!(uri, "https://sub.xn--80ak6aa92e.com/");
            }
            other => panic!("{other:?}"),
        }
        // The label is `xn--` only after decoding. The card shows that
        // name, and the opened URI is rebuilt from it.
        match plan_uri("https://sub.%78n--80ak6aa92e.com/a") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "sub.xn--80ak6aa92e.com");
                assert_eq!(uri, "https://sub.xn--80ak6aa92e.com/a");
            }
            other => panic!("{other:?}"),
        }
        let tip = host_tooltip("https://XN--pple-43d.com/");
        assert!(
            tip.host.starts_with("https://XN--pple-43d.com"),
            "{}",
            tip.host
        );
    }

    #[test]
    fn encoded_separator_or_empty_label_host_is_refused() {
        for uri in [
            "https://evil%5Cshare.example/secret",
            "https://%5C%5Cevil.example/share",
            "https://evil%2Fshare.example/secret",
            "https://%2F%2Fevil.example/share",
            "https://evil%2e%2eexample/",
            "https://evil..example/",
            "https://.evil.example/",
            "https://example.com../",
            "https://evil.example../",
            // A colon that exists only after decoding is a smuggled port.
            "https://[%3A%3A1]/",
            "https://evil.example%3A443/",
        ] {
            match plan_uri(uri) {
                Action::Refuse {
                    reason: RefuseReason::Scheme,
                    ..
                } => {}
                Action::Browse(opened) => panic!("{uri} opened {opened}"),
                Action::Confirm { uri: opened, host } => {
                    panic!("{uri} confirmed {host} as {opened}")
                }
                other => panic!("{uri} -> {other:?}"),
            }
        }
    }

    #[test]
    fn bracket_junk_does_not_open_a_different_host() {
        for uri in [
            "https://[%61pple.com].evil.net/login",
            "https://%61pple.com:x].evil.net/",
            "https://a@[%61pple.com].evil.net/p?q#f",
            "https://user:pw@%61pple.com:x].evil.net/",
            "https://%67ood.com]evil.net/",
            "https://%5Bfe80::1%5D/",
            "https://%65vil.example:80:90/",
        ] {
            match plan_uri(uri) {
                Action::Refuse {
                    reason: RefuseReason::Scheme,
                    ..
                } => {}
                Action::Browse(opened) => panic!("{uri} opened {opened}"),
                Action::Confirm { uri: opened, host } => {
                    panic!("{uri} card {host} opened {opened}")
                }
                other => panic!("{uri} -> {other:?}"),
            }
            let tip = host_tooltip(uri).text();
            assert!(!tip.starts_with("apple.com "), "{uri} tooltip {tip}");
            assert!(!tip.starts_with("[fe80 "), "{uri} tooltip {tip}");
        }
    }

    #[test]
    fn trailing_dot_and_ipv6_port_still_open() {
        assert_eq!(
            plan_uri("https://example.com./"),
            Action::Browse("https://example.com./".into())
        );
        assert_eq!(
            plan_uri("https://evil.example./path"),
            Action::Browse("https://evil.example./path".into())
        );
        assert_eq!(
            plan_uri("https://[::1]:8080/"),
            Action::Browse("https://[::1]:8080/".into())
        );
        match plan_uri("https://example.com%2e/") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "example.com.");
                assert_eq!(uri, "https://example.com./");
                let opened = http_authority(&uri).expect("opened");
                assert_eq!(display_host(&opened.host).as_deref(), Some(host.as_str()));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn opened_matches_card_compares_canonical_hosts() {
        assert!(!opened_matches_card(
            "https://apple.com.evil.net/",
            "apple.com",
            ""
        ));
        assert!(!opened_matches_card(
            "https://evil.example:90/",
            "evil.example",
            ":80"
        ));
        assert!(opened_matches_card(
            "https://evil.example:80/",
            "evil.example",
            ":80"
        ));
        // A re-split of the opened URI would say `2130706433` ≠ `127.0.0.1`.
        // The browser opens the same address, so the canonical forms match.
        assert!(opened_matches_card("https://2130706433/", "127.0.0.1", ""));
        assert!(opened_matches_card("https://2130706433/", "2130706433", ""));
        assert!(!opened_matches_card("https://2130706433/", "apple.com", ""));
    }

    #[test]
    fn noncanonical_ipv4_confirms_with_dotted_decimal() {
        let cases = [
            (
                "https://apple.com@2130706433/",
                "127.0.0.1",
                "https://apple.com@127.0.0.1/",
            ),
            (
                "https://user:pw@0x7f.0.0.1/a?q=1",
                "127.0.0.1",
                "https://user:pw@127.0.0.1/a?q=1",
            ),
            ("https://%30x7f.0.0.1/", "127.0.0.1", "https://127.0.0.1/"),
            (
                "https://%31%32%37%2e%31/",
                "127.0.0.1",
                "https://127.0.0.1/",
            ),
            ("https://0177.0.0.1/", "127.0.0.1", "https://127.0.0.1/"),
            ("https://0x7f.1/", "127.0.0.1", "https://127.0.0.1/"),
            ("https://127.1/", "127.0.0.1", "https://127.0.0.1/"),
            ("https://127.0.0.1./", "127.0.0.1", "https://127.0.0.1/"),
        ];
        for (input, host, opened) in cases {
            match plan_uri(input) {
                Action::Confirm { uri, host: got } => {
                    assert_eq!(got, host, "{input}");
                    assert_eq!(uri, opened, "{input}");
                    assert!(opened_matches_card(&uri, &got, ""), "{input}");
                    let again = http_authority(&uri).expect("opened");
                    assert_eq!(again.host, got, "{input}");
                    assert!(!uri.contains("2130706433"), "{uri}");
                    assert!(!uri.to_ascii_lowercase().contains("0x7f"), "{uri}");
                    assert!(!uri.contains("0177"), "{uri}");
                }
                other => panic!("{input} -> {other:?}"),
            }
            let tip = host_tooltip(input);
            assert!(
                tip.host.contains(&format!("://{host}")),
                "{input} tooltip {}",
                tip.host
            );
        }
        assert_eq!(
            plan_uri("https://127.0.0.1/"),
            Action::Browse("https://127.0.0.1/".into())
        );
        assert_eq!(
            plan_uri("https://127.0.0.1:8080/"),
            Action::Browse("https://127.0.0.1:8080/".into())
        );
        assert_eq!(
            plan_uri("https://my_host.example/"),
            Action::Browse("https://my_host.example/".into())
        );
        assert_eq!(
            serialize_ipv4(parse_ipv4("2130706433").unwrap()),
            "127.0.0.1"
        );
        assert_eq!(
            serialize_ipv4(parse_ipv4("0x7f.0.0.1").unwrap()),
            "127.0.0.1"
        );
        assert_eq!(
            serialize_ipv4(parse_ipv4("0177.0.0.1").unwrap()),
            "127.0.0.1"
        );
        assert_eq!(serialize_ipv4(parse_ipv4("127.1").unwrap()), "127.0.0.1");
        assert!(parse_ipv4("1.2.3.4.5").is_none());
        assert!(parse_ipv4("4294967296").is_none());
        assert!(parse_ipv4("256.1").is_none());
        assert!(parse_ipv4("08").is_none());
    }

    #[test]
    fn invalid_ipv4_and_host_charset_are_refused() {
        for uri in [
            "https://1.2.3.4.5/",
            "https://256.1/",
            "https://127.0.0.999/",
            "https://08/",
            "https://4294967296/",
            "https://not-an-ip.1/",
            "https://example.com.0/",
            "https://ex'ample.com/",
            "https://ex*ample.com/",
            "https://ex,ample.com/",
            "https://ex;ample.com/",
            "https://ex%22ample.com/",
            "https://ex%7Bample.com/",
            "https://ex%5Cample.com/",
            "https://ex%20ample.com/",
            "https://[::1']/",
            "https://[gggg::1]/",
        ] {
            match plan_uri(uri) {
                Action::Refuse {
                    reason: RefuseReason::Scheme,
                    ..
                } => {}
                Action::Browse(opened) => panic!("{uri} opened {opened}"),
                Action::Confirm { uri: opened, host } => {
                    panic!("{uri} card {host} opened {opened}")
                }
                other => panic!("{uri} -> {other:?}"),
            }
        }
    }

    #[test]
    fn bare_colon_is_an_empty_port() {
        assert_eq!(
            plan_uri("https://example.com:/"),
            Action::Browse("https://example.com:/".into())
        );
        assert_eq!(
            plan_uri("https://example.com:/path"),
            Action::Browse("https://example.com:/path".into())
        );
        assert_eq!(
            plan_uri("https://[::1]:/"),
            Action::Browse("https://[::1]:/".into())
        );
        match plan_uri("https://%65xample.com:/a") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "example.com");
                assert_eq!(uri, "https://example.com/a");
                assert!(opened_matches_card(&uri, &host, ""));
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn confirm_card_keeps_the_full_host() {
        let host = format!("login.microsoft.com.{}.evil.example", "a".repeat(180));
        let input = format!("https://user@{host}/secret?x=1");
        match plan_uri(&input) {
            Action::Confirm { uri, host: got } => {
                assert_eq!(got, host);
                assert!(got.ends_with("evil.example"), "{got}");
                let card = confirm_card_shown(&got, &uri);
                assert!(card.contains(&host), "{card}");
                let first = card.lines().next().unwrap();
                assert_eq!(first, host);
                assert!(first.ends_with("evil.example"));
                assert!(!first.contains('…'));
                let truncated = preview(&format!("{host} — {uri}"), 160);
                assert!(
                    !truncated.contains("evil.example"),
                    "the old 160-char card hid the real suffix: {truncated}"
                );
            }
            other => panic!("{other:?}"),
        }
        let long_path = format!("https://example.com/{}", "p".repeat(200));
        let card = confirm_card_shown("example.com", &long_path);
        assert!(card.starts_with("example.com\n"));
        assert!(card.contains('…'));
        assert!(card.matches('p').count() < 200);
    }

    #[test]
    fn long_or_deep_host_confirms_and_tooltip_keeps_the_suffix() {
        // login.microsoft.com. + three 63-char labels + .evil.example = 224.
        let host = format!(
            "login.microsoft.com.{}.{}.{}.evil.example",
            "a".repeat(63),
            "b".repeat(63),
            "c".repeat(63),
        );
        assert_eq!(host.chars().count(), 224, "{host}");
        let input = format!("https://{host}/secret");
        match plan_uri(&input) {
            Action::Confirm { uri, host: got } => {
                assert_eq!(got, host);
                assert!(got.ends_with("evil.example"), "{got}");
                assert_eq!(uri, input);
            }
            other => panic!("{other:?}"),
        }
        let tip = host_tooltip(&input);
        let text = tip.text();
        assert!(text.ends_with("evil.example/secret"), "{text}");
        assert!(text.contains('…'), "{text}");
        assert!(
            text.chars().count() <= 200,
            "tooltip len {}",
            text.chars().count()
        );
        let tail_at = text.rfind("evil.example").expect("suffix");
        let ellipsis_at = text.find('…').expect("elided");
        assert!(ellipsis_at < tail_at, "{text}");

        // Lengths are literals on purpose: a test that reads the limit
        // constant still passes if that constant moves.
        // `.evil.example` is 13 characters, so these lengths are exact.
        let tail = ".evil.example";
        for (n, confirm) in [
            (12usize, false),
            (32, false),
            (64, false),
            (65, true),
            (100, true),
            (180, true),
        ] {
            let varied = if n == 12 {
                "evil.example".to_string()
            } else {
                format!("{}{tail}", "d".repeat(n - tail.len()))
            };
            assert_eq!(varied.chars().count(), n);
            let uri = format!("https://{varied}/");
            let tip = host_tooltip(&uri).text();
            assert!(tip.ends_with("evil.example/"), "len {n} tooltip {tip}");
            assert!(tip.chars().count() <= 200, "len {n} tooltip len");
            if confirm {
                assert!(
                    matches!(plan_uri(&uri), Action::Confirm { .. }),
                    "len {n} should confirm"
                );
            } else {
                assert!(
                    matches!(plan_uri(&uri), Action::Browse(_)),
                    "len {n} should open"
                );
                assert!(
                    tip.contains(&varied),
                    "short tooltip dropped the host: {tip}"
                );
            }
        }
        // Four labels open. Five labels ask. A trailing dot is the DNS root,
        // not a fifth label.
        assert!(matches!(plan_uri("https://a.b.c.d/"), Action::Browse(_)));
        assert!(matches!(plan_uri("https://a.b.c.d./"), Action::Browse(_)));
        assert!(matches!(
            plan_uri("https://a.b.c.d.e/"),
            Action::Confirm { .. }
        ));
        let dotted = host_tooltip("https://a.b.c.d./");
        assert_eq!(dotted.host, "https://a.b.c.d.");
        let deep_tip = host_tooltip("https://a.b.c.d.e/x").text();
        assert!(deep_tip.contains("a.b.c.d.e"), "{deep_tip}");
        assert!(deep_tip.ends_with("d.e/x"), "{deep_tip}");

        for (uri, host) in [
            ("https://github.com/", "github.com"),
            ("https://docs.rs/", "docs.rs"),
            ("https://github.com/jaqop/Bayan", "github.com"),
        ] {
            assert!(
                matches!(plan_uri(uri), Action::Browse(_)),
                "{uri} should open with no card"
            );
            let tip = host_tooltip(uri);
            assert!(tip.host.contains(host), "{uri} tooltip {}", tip.host);
            assert!(!tip.text().contains('…'), "{uri} tooltip {}", tip.text());
            assert!(tip.text().chars().count() <= 200);
        }

        let with_port = host_tooltip("https://evil.example:8443/x");
        assert_eq!(with_port.host, "https://evil.example:8443");
        assert_eq!(with_port.rest, "/x");
        let v6 = host_tooltip("https://[2001:DB8::A:b]:8443/");
        assert_eq!(v6.host, "https://[2001:DB8::A:b]:8443");

        let long_path = format!("https://example.com/{}", "p".repeat(300));
        let cut = host_tooltip(&long_path);
        assert!(cut.host.contains("example.com"), "{}", cut.host);
        assert!(
            cut.rest.chars().count() <= 80,
            "path {}",
            cut.rest.chars().count()
        );
        assert!(cut.rest.contains('…'), "{}", cut.rest);
        assert!(cut.text().chars().count() <= 200);
        assert!(cut.rest.matches('p').count() < 300);
    }

    #[test]
    fn status_bar_keeps_the_full_host_in_a_narrow_pane() {
        let uri = format!("https://evil.example/{}.github.com/login", "a".repeat(60));
        let parts = host_tooltip(&uri);
        assert_eq!(parts.host, "https://evil.example");
        assert!(matches!(plan_uri(&uri), Action::Browse(_)));
        for cols in [40usize, 80] {
            let shown = fit_status_bar(&parts, cols).text();
            assert!(
                shown.starts_with("https://evil.example"),
                "cols {cols}: {shown}"
            );
            assert!(
                !shown.contains("github.com"),
                "cols {cols} hid the host behind the path: {shown}"
            );
        }
    }

    #[test]
    fn ipv4_tooltip_keeps_the_host_before_an_rtl_path() {
        for path in [
            "/א/github.com/login",
            "/ا/github.com/login",
            "/א/ا/github.com/login",
        ] {
            let uri = format!("https://1.2.3.4{path}");
            assert!(
                matches!(plan_uri(&uri), Action::Browse(_)),
                "{uri} should open with no card"
            );
            let parts = host_tooltip(&uri);
            assert_eq!(parts.host, "https://1.2.3.4", "{}", parts.host);
            let text = parts.text();
            let host_at = text.find("1.2.3.4").expect("host");
            let tail_at = text.find("github.com").expect("path");
            assert!(host_at < tail_at, "{text}");
            assert!(text.starts_with("https://"), "{text}");
        }
    }

    #[test]
    fn ipv4_overflow_is_refused_and_canonical_forms_parse() {
        assert_eq!(
            serialize_ipv4(parse_ipv4("0x7f000001").unwrap()),
            "127.0.0.1"
        );
        assert_eq!(serialize_ipv4(parse_ipv4("0X7F.1").unwrap()), "127.0.0.1");
        assert_eq!(serialize_ipv4(parse_ipv4("0x").unwrap()), "0.0.0.0");
        match plan_uri("https://0x7f000001/") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "127.0.0.1");
                assert_eq!(uri, "https://127.0.0.1/");
            }
            other => panic!("{other:?}"),
        }
        match plan_uri("https://0X7F.1/") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "127.0.0.1");
                assert_eq!(uri, "https://127.0.0.1/");
            }
            other => panic!("{other:?}"),
        }
        match plan_uri("https://0x/") {
            Action::Confirm { uri, host } => {
                assert_eq!(host, "0.0.0.0");
                assert_eq!(uri, "https://0.0.0.0/");
            }
            other => panic!("{other:?}"),
        }
        let overflow_hex = format!("https://0x{}/", "f".repeat(40));
        let overflow_oct = format!("https://0{}/", "7".repeat(50));
        for uri in [
            "https://1.256.1.1/",
            "https://1.1.1.256/",
            "https://1.2.3.4.0/",
            overflow_hex.as_str(),
            overflow_oct.as_str(),
        ] {
            match plan_uri(uri) {
                Action::Refuse {
                    reason: RefuseReason::Scheme,
                    ..
                } => {}
                Action::Browse(opened) => panic!("{uri} opened as a name {opened}"),
                Action::Confirm { uri: opened, host } => {
                    panic!("{uri} card {host} opened {opened}")
                }
                other => panic!("{uri} -> {other:?}"),
            }
        }
    }
}
