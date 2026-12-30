//! Rust port of `scripts/gui-smoke.ps1` + its scenarios: launch a dev-hooks
//! release in a fresh profile, drive it with BAYAN_* hooks or a real click,
//! capture the PID-owned HWND with a DPI-aware PrintWindow, and assert
//! pixels. Only the spawned child is killed; the user's ~/.bayan is untouched.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

type HWND = isize;
type HANDLE = isize;
type BOOL = i32;
type HDC = isize;
type HBITMAP = isize;
type HGDIOBJ = isize;

#[repr(C)]
struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}
#[repr(C)]
struct Point {
    x: i32,
    y: i32,
}
#[repr(C)]
struct BitmapInfoHeader {
    bi_size: u32,
    bi_width: i32,
    bi_height: i32,
    bi_planes: u16,
    bi_bit_count: u16,
    bi_compression: u32,
    bi_size_image: u32,
    bi_x_pels: i32,
    bi_y_pels: i32,
    bi_clr_used: u32,
    bi_clr_important: u32,
}

#[link(name = "user32")]
extern "system" {
    fn SetProcessDpiAwarenessContext(v: isize) -> BOOL;
    fn EnumWindows(cb: extern "system" fn(HWND, isize) -> BOOL, l: isize) -> BOOL;
    fn GetWindowThreadProcessId(h: HWND, pid: *mut u32) -> u32;
    fn IsWindowVisible(h: HWND) -> BOOL;
    fn GetClientRect(h: HWND, r: *mut Rect) -> BOOL;
    fn ClientToScreen(h: HWND, p: *mut Point) -> BOOL;
    fn SetCursorPos(x: i32, y: i32) -> BOOL;
    fn mouse_event(flags: u32, dx: u32, dy: u32, data: u32, extra: usize);
    fn SetForegroundWindow(h: HWND) -> BOOL;
    fn PrintWindow(h: HWND, hdc: HDC, flags: u32) -> BOOL;
    fn GetDpiForWindow(h: HWND) -> u32;
    fn GetDC(h: HWND) -> HDC;
    fn ReleaseDC(h: HWND, hdc: HDC) -> i32;
}
#[link(name = "gdi32")]
extern "system" {
    fn CreateCompatibleDC(hdc: HDC) -> HDC;
    fn DeleteDC(hdc: HDC) -> BOOL;
    fn CreateCompatibleBitmap(hdc: HDC, w: i32, h: i32) -> HBITMAP;
    fn SelectObject(hdc: HDC, obj: HGDIOBJ) -> HGDIOBJ;
    fn DeleteObject(obj: HGDIOBJ) -> BOOL;
    fn GetDIBits(hdc: HDC, bmp: HBITMAP, start: u32, lines: u32, bits: *mut u8, bmi: *mut BitmapInfoHeader, usage: u32) -> i32;
}

struct Bmp {
    w: usize,
    h: usize,
    /// BGRA, top-down.
    px: Vec<u8>,
}
impl Bmp {
    fn pixel(&self, x: usize, y: usize) -> (u8, u8, u8) {
        let i = (y * self.w + x) * 4;
        (self.px[i + 2], self.px[i + 1], self.px[i])
    }
    fn ink_count(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> usize {
        let (br, bg, bb) = self.pixel(x0, y0);
        let mut n = 0;
        let mut y = y0;
        while y <= y1 {
            let mut x = x0;
            while x <= x1 {
                let (r, g, b) = self.pixel(x, y);
                if (r as i32 - br as i32).abs() > 12 || (g as i32 - bg as i32).abs() > 12 || (b as i32 - bb as i32).abs() > 12 {
                    n += 1;
                }
                x += 2;
            }
            y += 2;
        }
        n
    }
    /// Is anything drawn between two columns of one row of pixels?
    fn has_ink(&self, x0: usize, x1: usize, y: usize) -> bool {
        self.ink_count(x0, y, x1, y) > 0
    }
    fn uniform(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> bool {
        self.ink_count(x0, y0, x1, y1) == 0
    }
}

fn capture(hwnd: HWND) -> Result<(Bmp, u32), String> {
    unsafe {
        let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
        GetClientRect(hwnd, &mut r);
        let w = (r.right - r.left) as usize;
        let h = (r.bottom - r.top) as usize;
        if w < 100 || h < 100 {
            return Err(format!("client rect too small: {w}x{h}"));
        }
        let screen = GetDC(0);
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w as i32, h as i32);
        let old = SelectObject(mem, bmp);
        let ok = PrintWindow(hwnd, mem, 2);
        let mut px = vec![0u8; w * h * 4];
        let mut bmi: BitmapInfoHeader = std::mem::zeroed();
        bmi.bi_size = std::mem::size_of::<BitmapInfoHeader>() as u32;
        bmi.bi_width = w as i32;
        bmi.bi_height = -(h as i32); // top-down
        bmi.bi_planes = 1;
        bmi.bi_bit_count = 32;
        bmi.bi_compression = 0;
        GetDIBits(mem, bmp, 0, h as u32, px.as_mut_ptr(), &mut bmi, 0);
        SelectObject(mem, old);
        DeleteObject(bmp);
        DeleteDC(mem);
        ReleaseDC(0, screen);
        if ok == 0 {
            return Err("PrintWindow refused the capture".into());
        }
        let mut dpi = GetDpiForWindow(hwnd);
        if dpi < 96 {
            dpi = 96;
        }
        Ok((Bmp { w, h, px }, dpi))
    }
}

fn write_bmp(path: &Path, b: &Bmp) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = fs::File::create(path)?;
    let off = 14 + 40;
    let size = off + b.px.len();
    f.write_all(b"BM")?;
    f.write_all(&(size as u32).to_le_bytes())?;
    f.write_all(&[0u8; 4])?;
    f.write_all(&(off as u32).to_le_bytes())?;
    f.write_all(&40u32.to_le_bytes())?;
    f.write_all(&(b.w as i32).to_le_bytes())?;
    f.write_all(&(-(b.h as i32)).to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&32u16.to_le_bytes())?;
    f.write_all(&0u32.to_le_bytes())?;
    f.write_all(&(b.px.len() as u32).to_le_bytes())?;
    f.write_all(&[0u8; 16])?;
    f.write_all(&b.px)?;
    Ok(())
}

struct FindCtx {
    pid: u32,
    found: HWND,
}
extern "system" fn find_cb(h: HWND, l: isize) -> BOOL {
    unsafe {
        let ctx = &mut *(l as *mut FindCtx);
        let mut pid = 0;
        GetWindowThreadProcessId(h, &mut pid);
        if pid == ctx.pid && IsWindowVisible(h) != 0 {
            ctx.found = h;
            return 0;
        }
    }
    1
}
fn find_window(pid: u32) -> HWND {
    let mut ctx = FindCtx { pid, found: 0 };
    unsafe { EnumWindows(find_cb, &mut ctx as *mut FindCtx as isize) };
    ctx.found
}

fn click(hwnd: HWND, bmp_w: usize, bmp_h: usize, fx: f64, fy: f64, right: bool) {
    unsafe {
        let mut p = Point { x: (bmp_w as f64 * fx) as i32, y: (bmp_h as f64 * fy) as i32 };
        ClientToScreen(hwnd, &mut p);
        SetCursorPos(p.x, p.y);
        std::thread::sleep(Duration::from_millis(250));
        let (down, up) = if right { (0x0008, 0x0010) } else { (0x0002, 0x0004) };
        mouse_event(down, 0, 0, 0, 0);
        std::thread::sleep(Duration::from_millis(100));
        mouse_event(up, 0, 0, 0, 0);
    }
}

/// Slowly, as a hand does: the window has to see the pointer on its way.
fn drag(hwnd: HWND, size: (f64, f64), from: (f64, f64), to: (f64, f64)) {
    let go = |part: f64| {
        let (x, y) = (from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part);
        let mut p = Point { x: (size.0 * x) as i32, y: (size.1 * y) as i32 };
        unsafe {
            ClientToScreen(hwnd, &mut p);
            SetCursorPos(p.x, p.y);
        }
        std::thread::sleep(Duration::from_millis(60));
    };
    go(0.0);
    std::thread::sleep(Duration::from_millis(250));
    unsafe { mouse_event(0x0002, 0, 0, 0, 0) };
    (1..=20).for_each(|i| go(i as f64 / 20.0));
    std::thread::sleep(Duration::from_millis(250));
    unsafe { mouse_event(0x0004, 0, 0, 0, 0) };
}

#[derive(Clone, Copy, PartialEq)]
enum Click {
    /// Right-clicks at a fraction of the window, and how many.
    Right(f64, f64, u32),
    /// Press the left button at one place, and let go at another.
    Drag((f64, f64), (f64, f64)),
    /// The first button of the confirm card.
    Confirm,
}

/// The accent of the default dark and light themes (`skin.rs`), which fills a
/// confirm card's first button.
const ACCENTS: [(u8, u8, u8); 2] = [(0x6d, 0xc1, 0x74), (0x19, 0x78, 0x34)];

/// The middle of a confirm card's first button, found by its fill, lit or not.
/// Only runs of 12 pixels count, so an icon or a letter in the accent does not.
fn card_button(b: &Bmp) -> Option<(f64, f64)> {
    let near = |p: (u8, u8, u8), q: (u8, u8, u8)| p.0.abs_diff(q.0) <= 2 && p.1.abs_diff(q.1) <= 2 && p.2.abs_diff(q.2) <= 2;
    let (mut n, mut x0, mut y0, mut x1, mut y1) = (0, b.w, b.h, 0, 0);
    for y in 0..b.h {
        let mut run = 0;
        for x in 0..=b.w {
            if x < b.w && ACCENTS.iter().any(|&q| near(b.pixel(x, y), q)) {
                run += 1;
                continue;
            }
            if run >= 12 {
                n += run;
                (x0, y0, x1, y1) = (x0.min(x - run), y0.min(y), x1.max(x - 1), y1.max(y));
            }
            run = 0;
        }
    }
    (n > 500).then(|| ((x0 + x1) as f64 / 2.0 / b.w as f64, (y0 + y1) as f64 / 2.0 / b.h as f64))
}

/// In a scenario's `env`: text to put on the clipboard before its clicks.
const CLIPBOARD: &str = "SMOKE_CLIPBOARD";

fn set_clipboard(text: &str) -> Result<(), String> {
    use std::io::Write;
    let mut clip = Command::new("clip.exe").stdin(Stdio::piped()).spawn().map_err(|e| e.to_string())?;
    clip.stdin.take().unwrap().write_all(text.as_bytes()).map_err(|e| e.to_string())?;
    match clip.wait() {
        Ok(s) if s.success() => Ok(()),
        other => Err(format!("clip.exe: {other:?}")),
    }
}

struct Scenario {
    name: &'static str,
    env: Vec<(&'static str, String)>,
    settle: u64,
    ci_safe: bool,
    click: Option<Click>,
    /// Files planted under the fresh home before launch: (relative path, body).
    plant: Vec<(&'static str, &'static str)>,
    /// A directory under the fresh home passed as the pane's `-d` start folder.
    cwd: Option<&'static str>,
    assert: Box<dyn Fn(&Bmp, u32) -> Result<(), String>>,
}

fn band(b: &Bmp, dpi: u32, x0: f64, y0: f64, x1: f64, y1: f64) -> (usize, usize, usize, usize) {
    let _ = dpi;
    (
        (b.w as f64 * x0) as usize,
        (b.h as f64 * y0) as usize,
        (b.w as f64 * x1) as usize,
        (b.h as f64 * y1) as usize,
    )
}

fn assert_ink_region(x0: f64, y0: f64, x1: f64, y1: f64) -> impl Fn(&Bmp, u32) -> Result<(), String> {
    move |b, dpi| {
        let (a, c, d, e) = band(b, dpi, x0, y0, x1, y1);
        if b.uniform(a, c, d, e) {
            Err(format!("region ({a},{c})-({d},{e}) is uniform: nothing drawn"))
        } else {
            Ok(())
        }
    }
}

/// The line between two panes side by side, low in the middle of the window.
/// It is a hairline, and `ink_count` steps over every other pixel, so each
/// column is read here. An administrator notice dims it: any step counts, as
/// long as the same column has it on three rows.
fn seam(b: &Bmp) -> Result<(), String> {
    let columns = (b.w * 48 / 100)..(b.w * 52 / 100);
    let row = |part: usize| -> Vec<(u8, u8, u8)> {
        columns.clone().map(|x| b.pixel(x, b.h * part / 100)).collect()
    };
    let rows = [row(82), row(87), row(92)];
    let differs = |r: &[(u8, u8, u8)], i: usize| {
        let (a, g) = (r[i], r[0]);
        a.0.abs_diff(g.0) > 6 || a.1.abs_diff(g.1) > 6 || a.2.abs_diff(g.2) > 6
    };
    if (0..rows[0].len()).any(|i| rows.iter().all(|r| differs(r, i))) {
        return Ok(());
    }
    Err(format!("no line between the panes in columns {columns:?}: {:?}", rows[1]))
}

/// Report `state`, then run `then`.
fn agent_command(state: &str, then: &str) -> String {
    format!("Write-Host -NoNewline \"$([char]27)]7501;state={state}:app=probe$([char]7)\"; {then}\r")
}

/// The dot of a program that waits, in the default dark and light themes.
const WAITING: [(i32, i32, i32); 2] = [(0xe3, 0xb3, 0x41), (0x8f, 0x5f, 0x00)];

/// Is the attention dot on screen? Text may have its colour too, so look for
/// its shape: no letter holds a solid block of 6 by 6 pixels. The
/// administrator notice of a hosted runner dims the cockpit to about half, so
/// the proportions of the colour count and not its brightness.
fn amber_dot(b: &Bmp) -> bool {
    const SIDE: usize = 6;
    let like = |p: &[u8], (r, g, bl): (i32, i32, i32)| {
        let [blue, green, red] = [p[0], p[1], p[2]].map(i32::from);
        red >= 56 && (green * r - red * g).abs() <= r * 6 && (blue * r - red * bl).abs() <= r * 6
    };
    let amber: Vec<bool> = b.px.chunks_exact(4).map(|p| WAITING.iter().any(|&w| like(p, w))).collect();
    let rows: Vec<&[bool]> = amber.chunks_exact(b.w).collect();
    rows.windows(SIDE).any(|band| (0..=b.w.saturating_sub(SIDE)).any(|x| band.iter().all(|r| r[x..].iter().take(SIDE).all(|&on| on))))
}

fn red_border_check(b: &Bmp) -> Result<(), String> {
    let mut hits: Vec<(usize, usize)> = Vec::new();
    for y in 0..b.h {
        for x in 0..b.w {
            let (r, g, bl) = b.pixel(x, y);
            if (r as i32 - 255).abs() <= 4 && g <= 4 && bl <= 4 {
                hits.push((x, y));
            }
        }
    }
    if hits.len() < 30 {
        return Err(format!("only {} red pixels: the borders never drew", hits.len()));
    }
    hits.sort_by_key(|&(x, y)| (y, x));
    let mut bands: Vec<usize> = Vec::new();
    let mut cur: Option<(usize, usize)> = None; // (y1, minx)
    for (x, y) in hits {
        match cur {
            Some((y1, mn)) if y <= y1 + 3 => cur = Some((y, mn.min(x))),
            Some((_, mn)) => {
                bands.push(mn);
                cur = Some((y, x));
            }
            None => cur = Some((y, x)),
        }
    }
    if let Some((_, mn)) = cur {
        bands.push(mn);
    }
    if bands.len() != 3 {
        return Err(format!("expected 3 border bands, found {}", bands.len()));
    }
    let mn = *bands.iter().min().unwrap();
    let mx = *bands.iter().max().unwrap();
    if mx - mn > 2 {
        return Err(format!("border columns disagree: x = {bands:?}"));
    }
    Ok(())
}

const CMD_CONFIG: &str = "{\"font_family\":\"Kawkab Mono\",\"font_size\":16.0,\"padding\":0,\"opacity\":1.0,\"cursor_blink\":false,\"shell\":\"cmd.exe\",\"fg\":\"#ffffff\",\"bg\":\"#000000\"}";

fn scenarios() -> Vec<Scenario> {
    vec![
        Scenario {
            name: "selftest-red",
            env: vec![("BAYAN_TYPE", "echo \"$([char]27)[48;2;255;0;0m$([char]27)[2J\"\r".into())],
            settle: 10,
            ci_safe: false,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, dpi| {
                let top = (60.0 * dpi as f64 / 96.0) as usize;
                let gh = b.h - top;
                for (fx, fy) in [(0.25, 0.30), (0.50, 0.50), (0.75, 0.70)] {
                    let x = (b.w as f64 * fx) as usize;
                    let y = top + (gh as f64 * fy) as usize;
                    let (r, g, bl) = b.pixel(x, y);
                    if (r as i32 - 255).abs() > 2 || g > 2 || bl > 2 {
                        return Err(format!("pixel ({x},{y}) = ({r},{g},{bl}), want (255,0,0) +/-2"));
                    }
                }
                Ok(())
            }),
        },
        Scenario {
            name: "arabic-connected",
            env: vec![("BAYAN_TYPE", "Write-Host \"$([char]27)[12;10Hمرحبا بالعالم هذا نثر\"\r".into())],
            settle: 10,
            ci_safe: false,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, dpi| {
                let (a, c, d, e) = band(b, dpi, 0.05, 0.62, 0.95, 0.67);
                let n = b.ink_count(a, c, d, e);
                if n < 100 {
                    Err(format!("Arabic line drew only {n} ink samples (want >= 100)"))
                } else {
                    Ok(())
                }
            }),
        },
        Scenario {
            name: "tui-border-columns",
            env: vec![("BAYAN_TYPE", "Write-Host \"$([char]27)[10;1H│ 1. Trust folder$([char]27)[10;41H$([char]27)[38;2;255;0;0m│$([char]27)[0m\"; Write-Host \"$([char]27)[13;1H│ 2. (سلام abc مرحبا)$([char]27)[13;41H$([char]27)[38;2;255;0;0m│$([char]27)[0m\"; Write-Host \"$([char]27)[16;1H│ 3. plain ascii row$([char]27)[16;41H$([char]27)[38;2;255;0;0m│$([char]27)[0m\"\r".into())],
            settle: 10,
            ci_safe: false,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, _dpi| red_border_check(b)),
        },
        Scenario {
            name: "cjk-columns",
            env: vec![("BAYAN_TYPE", "Write-Host \"$([char]27)[10;1H│ 1. Trust folder$([char]27)[10;41H$([char]27)[38;2;255;0;0m│$([char]27)[0m\"; Write-Host \"$([char]27)[13;1H│ 2. (你好世界 テスト 한국어)$([char]27)[13;41H$([char]27)[38;2;255;0;0m│$([char]27)[0m\"; Write-Host \"$([char]27)[16;1H│ 3. plain ascii row$([char]27)[16;41H$([char]27)[38;2;255;0;0m│$([char]27)[0m\"\r".into())],
            settle: 10,
            ci_safe: false,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, _dpi| red_border_check(b)),
        },
        Scenario {
            name: "rtl-flush-right",
            env: vec![("BAYAN_TYPE", "echo مرحبا بالعالم هذا نثر طويل يكفي\r".into())],
            settle: 10,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, _dpi| {
                // find an ink row-band flush right with nothing at left
                let (br, bg, bb) = b.pixel(2, (b.h as f64 * 0.95) as usize);
                let mut y = (b.h as f64 * 0.08) as usize;
                let mut cur: Option<(usize, usize)> = None;
                let mut bands: Vec<(usize, usize)> = Vec::new();
                while y < (b.h as f64 * 0.60) as usize {
                    let mut minx = None;
                    let mut maxx = 0;
                    let mut x = 2;
                    while x < b.w - 2 {
                        let (r, g, bl) = b.pixel(x, y);
                        if (r as i32 - br as i32).abs() > 12 || (g as i32 - bg as i32).abs() > 12 || (bl as i32 - bb as i32).abs() > 12 {
                            minx.get_or_insert(x);
                            maxx = x;
                        }
                        x += 2;
                    }
                    if let Some(mn) = minx {
                        match cur {
                            None => cur = Some((mn, maxx)),
                            Some((a, c)) => cur = Some((a.min(mn), c.max(maxx))),
                        }
                    } else if let Some(band) = cur.take() {
                        bands.push(band);
                    }
                    y += 2;
                }
                if let Some(band) = cur {
                    bands.push(band);
                }
                for (mn, mx) in bands {
                    if mn > (b.w as f64 * 0.55) as usize && mx > (b.w as f64 * 0.96) as usize {
                        return Ok(());
                    }
                }
                Err("no RTL flush-right row band".into())
            }),
        },
        Scenario {
            // Needs a standard token: an administrator window suggests
            // nothing. The suggestion runs to the pane's right edge, where
            // only its faded letters are, at 45% of white on black.
            name: "command-suggestion",
            env: vec![("BAYAN_TYPE", "echo sugg".into())],
            settle: 8,
            ci_safe: false,
            click: None,
            plant: vec![
                (".bayan/config.json", "{\"font_family\":\"Kawkab Mono\",\"font_size\":16.0,\"padding\":0,\"opacity\":1.0,\"cursor_blink\":false,\"shell\":\"cmd.exe\",\"fg\":\"#ffffff\",\"bg\":\"#000000\",\"aliases\":{\"gs\":\"git status\"}}"),
                (
                    ".bayan/history.txt",
                    "c\techo suggested words that go on and on and on until the row of this pane has no room left for another word of them and is cut\n",
                ),
            ],
            cwd: Some(".bayan"),
            assert: Box::new(|b, dpi| {
                let top = (60.0 * dpi as f64 / 96.0) as usize;
                // the scrollbar and the window's edge are further right
                let (from, to) = ((b.w as f64 * 0.90) as usize, (b.w as f64 * 0.97) as usize);
                let brightest = (top..b.h / 2)
                    .flat_map(|y| (from..to).map(move |x| (x, y)))
                    .map(|(x, y)| b.pixel(x, y).1)
                    .max()
                    .unwrap_or(0);
                if (90..=140).contains(&brightest) {
                    Ok(())
                } else {
                    Err(format!("the brightest pixel where the suggestion ends is {brightest}, not a faded letter"))
                }
            }),
        },
        Scenario {
            // A standard token too. Tab writes the rest of the branch's name
            // in full letters, and the branch stands faded at the far end.
            name: "git-tab",
            env: vec![("PROMPT", "$G$S".into()), ("BAYAN_TYPE", "git switch fea".into()), ("BAYAN_COMPLETE", "1".into())],
            settle: 8,
            ci_safe: false,
            click: None,
            plant: vec![
                (".bayan/config.json", CMD_CONFIG),
                ("repo/.git/HEAD", "ref: refs/heads/main\n"),
                ("repo/.git/refs/heads/main", "0\n"),
                ("repo/.git/packed-refs", "# pack-refs with: peeled\n0 refs/heads/feature/written-by-tab\n"),
            ],
            cwd: Some("repo"),
            assert: Box::new(|b, dpi| {
                let top = (60.0 * dpi as f64 / 96.0) as usize;
                let brightest = |from: f64, to: f64| {
                    let (from, to) = ((b.w as f64 * from) as usize, (b.w as f64 * to) as usize);
                    let px = (top..b.h / 2).flat_map(|y| (from..to).map(move |x| (x, y)));
                    px.map(|(x, y)| b.pixel(x, y).1).max().unwrap_or(0)
                };
                let (name, branch) = (brightest(0.24, 0.32), brightest(0.88, 0.98));
                if name > 200 && (90..=140).contains(&branch) {
                    Ok(())
                } else {
                    Err(format!("the name Tab writes is at {name}, not white; the branch at {branch}, not faded"))
                }
            }),
        },
        Scenario {
            // Two commands start so: Tab opens the list.
            name: "git-tab-list",
            env: vec![("PROMPT", "$G$S".into()), ("BAYAN_TYPE", "git sta".into()), ("BAYAN_COMPLETE", "1".into())],
            settle: 8,
            ci_safe: false,
            click: None,
            plant: vec![(".bayan/config.json", CMD_CONFIG)],
            cwd: Some(".bayan"),
            assert: Box::new(assert_ink_region(0.35, 0.10, 0.65, 0.40)),
        },
        Scenario {
            // the driver takes the GPU away after the first picture: the
            // prompt has to be on screen all the same
            name: "lost-gpu",
            env: vec![("BAYAN_SHADER", "1".into()), ("BAYAN_LOSE_GPU", "1".into())],
            settle: 8,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(assert_ink_region(0.04, 0.08, 0.40, 0.18)),
        },
        Scenario {
            // A split tab is closed and reopened: a prompt in each half again.
            name: "reopen-tab",
            env: vec![("BAYAN_SPLIT", "1".into()), ("BAYAN_REOPEN", "1".into())],
            settle: 8,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, dpi| {
                // the prompts are on the first rows, right under the tab bar
                assert_ink_region(0.04, 0.08, 0.40, 0.18)(b, dpi)?;
                assert_ink_region(0.55, 0.08, 0.90, 0.18)(b, dpi)?;
                // and nothing but the seam between two panes is down here,
                // below the card of an administrator window
                seam(b)
            }),
        },
        Scenario {
            // The first of two tabs is dragged with the real pointer to the
            // right edge of the other one: both prompts are on screen after.
            name: "dock-tab",
            env: vec![("BAYAN_TABS", "2".into())],
            settle: 8,
            ci_safe: true,
            click: Some(Click::Drag((0.09, 0.03), (0.95, 0.5))),
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, dpi| {
                assert_ink_region(0.04, 0.08, 0.40, 0.18)(b, dpi)?;
                assert_ink_region(0.55, 0.08, 0.90, 0.18)(b, dpi)?;
                seam(b)
            }),
        },
        Scenario {
            name: "cyrillic-ltr",
            env: vec![("BAYAN_TYPE", "echo Привет мир это длинная строка текста\r".into())],
            settle: 10,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, _dpi| {
                let (br, bg, bb) = b.pixel(2, (b.h as f64 * 0.95) as usize);
                let mut y = (b.h as f64 * 0.08) as usize;
                let mut cur: Option<(usize, usize)> = None;
                let mut bands: Vec<(usize, usize)> = Vec::new();
                while y < (b.h as f64 * 0.60) as usize {
                    let mut minx = None;
                    let mut maxx = 0;
                    let mut x = 2;
                    while x < b.w - 2 {
                        let (r, g, bl) = b.pixel(x, y);
                        if (r as i32 - br as i32).abs() > 12 || (g as i32 - bg as i32).abs() > 12 || (bl as i32 - bb as i32).abs() > 12 {
                            minx.get_or_insert(x);
                            maxx = x;
                        }
                        x += 2;
                    }
                    if let Some(mn) = minx {
                        match cur {
                            None => cur = Some((mn, maxx)),
                            Some((a, c)) => cur = Some((a.min(mn), c.max(maxx))),
                        }
                    } else if let Some(band) = cur.take() {
                        bands.push(band);
                    }
                    y += 2;
                }
                if let Some(band) = cur {
                    bands.push(band);
                }
                for (mn, mx) in bands {
                    if mn < (b.w as f64 * 0.10) as usize && mx < (b.w as f64 * 0.60) as usize {
                        return Ok(());
                    }
                }
                Err("no LTR left-aligned Cyrillic band".into())
            }),
        },
        Scenario {
            name: "context-menu",
            env: vec![(CLIPBOARD, "x".into())],
            settle: 4,
            ci_safe: true,
            click: Some(Click::Right(0.5, 0.5, 2)),
            plant: vec![],
            cwd: None,
            assert: Box::new(assert_ink_region(0.55, 0.30, 0.95, 0.80)),
        },
        Scenario {
            // One right-click pastes: 1500 letters wrap over many rows of a
            // window that otherwise holds one prompt. No menu may open.
            name: "right-click-paste",
            env: vec![(CLIPBOARD, "W".repeat(1500))],
            settle: 4,
            ci_safe: true,
            click: Some(Click::Right(0.5, 0.9, 1)),
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, dpi| {
                assert_ink_region(0.10, 0.25, 0.90, 0.35)(b, dpi)?;
                let (x0, y0, x1, y1) = band(b, dpi, 0.05, 0.85, 0.95, 0.97);
                if b.uniform(x0, y0, x1, y1) {
                    Ok(())
                } else {
                    Err("something is drawn under the pointer: a menu?".into())
                }
            }),
        },
        Scenario {
            // A picture on the clipboard: a right-click types the path of the
            // file it was saved in. A standard token: an administrator window
            // writes nothing into the folder.
            name: "paste-picture",
            env: vec![("PROMPT", "$G$S".into()), ("BAYAN_PASTE", "@picture".into())],
            settle: 8,
            ci_safe: false,
            click: None,
            plant: vec![(".bayan/config.json", CMD_CONFIG)],
            cwd: None,
            assert: Box::new(|b, dpi| {
                let top = (60.0 * dpi as f64 / 96.0) as usize;
                let (from, to) = ((b.w as f64 * 0.15) as usize, (b.w as f64 * 0.40) as usize);
                let mut px = (top..b.h / 2).flat_map(|y| (from..to).map(move |x| (x, y)));
                if px.any(|(x, y)| b.pixel(x, y).1 > 200) {
                    Ok(())
                } else {
                    Err("no path after the prompt".into())
                }
            }),
        },
        Scenario {
            name: "palette",
            env: vec![("BAYAN_PALETTE", "1".into())],
            settle: 3,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(assert_ink_region(0.30, 0.25, 0.70, 0.60)),
        },
        Scenario {
            // Of 194 lines, 6 hold the query: a row that copies them, the 6,
            // and the foot of the card right after. There is room for more,
            // so in a list that was not filtered the foot is further down.
            name: "output-lines",
            env: vec![("BAYAN_TYPE", "1..194 | % { \"line $_ of the output\" }".into()), ("BAYAN_OUTPUT_LINES", "line 19".into())],
            settle: 12,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, dpi| {
                let rows = |x0: f64, x1: f64, y1: f64| {
                    let (x0, y0, x1, y1) = band(b, dpi, x0, 0.36, x1, y1);
                    let inked = |y: usize| b.has_ink(x0, x1, y);
                    (y0..y1).filter(|&y| inked(y) && !inked(y - 1)).count()
                };
                // Only the first word of each is read: an administrator's
                // notice covers the rest. The foot starts left of the lines.
                match (rows(0.196, 0.222, 0.67), rows(0.172, 0.195, 0.73)) {
                    (6, 1) => Ok(()),
                    found => Err(format!("(lines, feet) = {found:?}, not (6, 1)")),
                }
            }),
        },
        Scenario {
            // M42: the project-search palette walks the pane's folder on a
            // background thread and renders hits. The planted tree carries a
            // plain Arabic line, a diacritized one, an alef variant and a
            // match in a subfolder; the bare query must match ALL FOUR
            // (tashkeel-insensitive loose matching, recursion) while the
            // unrelated file stays out. Four hit rows draw far more ink than
            // the one short status row a no-match palette shows.
            name: "project-search",
            env: vec![("BAYAN_PROJECT_SEARCH", "مرحبا".into())],
            settle: 4,
            ci_safe: true,
            click: None,
            plant: vec![
                ("proj/notes.txt", "hello from the planted tree\nمرحبا بالعالم\n"),
                ("proj/diacritics.txt", "مَرْحَبًا بِالْعَالَم\n"),
                ("proj/alef.txt", "مرحباً بالعالم\n"),
                ("proj/sub/deep.txt", "مرحبا من المجلد الفرعي\n"),
                ("proj/other.txt", "unrelated content\n"),
            ],
            cwd: Some("proj"),
            assert: Box::new(|b, dpi| {
                let (a, c, d, e) = band(b, dpi, 0.06, 0.18, 0.94, 0.85);
                let n = b.ink_count(a, c, d, e);
                // Calibrated locally: four hit rows ink ~86k samples, the
                // no-match status row ~54k; 68k keeps >20% margin both ways.
                if n < 68000 {
                    Err(format!("project-search card drew only {n} ink samples (want >= 68000): hits missing?"))
                } else {
                    Ok(())
                }
            }),
        },
        Scenario {
            name: "guard-card",
            env: vec![("BAYAN_GUARD", "1".into())],
            settle: 3,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(assert_ink_region(0.30, 0.25, 0.70, 0.60)),
        },
        Scenario {
            // A real left click on "Enter confirm" sends the three lines the
            // card held, and the card goes.
            name: "paste-card-click",
            env: vec![("BAYAN_GUARD", "1".into())],
            settle: 4,
            ci_safe: true,
            click: Some(Click::Confirm),
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, dpi| {
                if card_button(b).is_some() {
                    return Err("the card is still up".into());
                }
                assert_ink_region(0.0, 0.20, 0.10, 0.28)(b, dpi)
            }),
        },
        Scenario {
            name: "settings-english",
            env: vec![("BAYAN_SETTINGS", "1".into()), ("BAYAN_LANG", "en".into())],
            settle: 3,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(assert_ink_region(0.20, 0.15, 0.80, 0.80)),
        },
        Scenario {
            name: "atlas-stress",
            env: vec![("BAYAN_ATLAS_STRESS", "1".into())],
            settle: 4,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(assert_ink_region(0.10, 0.20, 0.90, 0.80)),
        },
        Scenario {
            // OSC 7501 through the console host: the cockpit's dot turns amber
            // while the program waits. The command does not return, because the
            // next prompt would end the status.
            name: "agent-waiting",
            env: vec![("BAYAN_COCKPIT", "1".into()), ("BAYAN_TYPE", agent_command("blocked", "Start-Sleep 60"))],
            settle: 10,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, _dpi| if amber_dot(b) { Ok(()) } else { Err("no amber dot: the cockpit does not show the waiting program".into()) }),
        },
        Scenario {
            // Control: the same command with a program that needs nobody.
            name: "agent-working",
            env: vec![("BAYAN_COCKPIT", "1".into()), ("BAYAN_TYPE", agent_command("working", "Start-Sleep 60"))],
            settle: 10,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, _dpi| if amber_dot(b) { Err("amber dot: a working program counts as waiting".into()) } else { Ok(()) }),
        },
        Scenario {
            // The waiting program has ended, so nothing waits any more.
            name: "agent-gone",
            env: vec![("BAYAN_COCKPIT", "1".into()), ("BAYAN_TYPE", agent_command("blocked", "Clear-Host"))],
            settle: 10,
            ci_safe: true,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, _dpi| if amber_dot(b) { Err("amber dot: the ended program still counts as waiting".into()) } else { Ok(()) }),
        },
        Scenario {
            // A1: Kitty graphics (t=d raw RGB) must survive the pinned ConPTY
            // host's VT passthrough and land as pixels. Requires the pinned
            // conhost beside the binary (inbox conhost strips APC).
            name: "kitty-image",
            env: vec![("BAYAN_TYPE", "Write-Host \"$([char]27)_Ga=T,f=24,s=2,v=2,i=1;/wAA/wAA/wAA/wAA$([char]27)\\\"\r".into())],
            settle: 6,
            ci_safe: false,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, _dpi| {
                let mut n = 0;
                for y in 0..b.h {
                    for x in 0..b.w {
                        let (r, g, bl) = b.pixel(x, y);
                        if (r as i32 - 255).abs() <= 4 && g <= 4 && bl <= 4 {
                            n += 1;
                        }
                    }
                }
                if n < 4 {
                    Err(format!("kitty image drew only {n} red pixels (want >= 4); APC not delivered?"))
                } else {
                    Ok(())
                }
            }),
        },
        Scenario {
            // Phase B: agents (Pi) wrap redraws in synchronized output
            // (DEC 2026). Bayan must accept the private mode and render the
            // wrapped update correctly (no glitch / dropped frame).
            name: "sync-output",
            env: vec![("BAYAN_TYPE", "Write-Host \"$([char]27)[?2026h$([char]27)[48;2;255;0;0m$([char]27)[2J$([char]27)[?2026l\"\r".into())],
            settle: 10,
            ci_safe: false,
            click: None,
            plant: vec![],
            cwd: None,
            assert: Box::new(|b, dpi| {
                let top = (60.0 * dpi as f64 / 96.0) as usize;
                let gh = b.h - top;
                let x = (b.w as f64 * 0.5) as usize;
                let y = top + (gh as f64 * 0.5) as usize;
                let (r, g, bl) = b.pixel(x, y);
                if (r as i32 - 255).abs() > 2 || g > 2 || bl > 2 {
                    Err(format!("DEC 2026-wrapped redraw lost pixels: ({r},{g},{bl})"))
                } else {
                    Ok(())
                }
            }),
        },
    ]
}

pub fn run(args: &[String]) -> i32 {
    unsafe { SetProcessDpiAwarenessContext(-4) };
    let binary = args.windows(2).find(|w| w[0] == "--binary").map(|w| w[1].clone()).unwrap_or_else(|| "target/release/bayan.exe".into());
    let only = args.windows(2).find(|w| w[0] == "--scenario").map(|w| w[1].clone());
    let ci_safe = args.iter().any(|a| a == "--ci-safe");
    let exe = match fs::canonicalize(&binary) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("::error::{e}");
            return 2;
        }
    };
    // `--keep <folder>`: every capture, not only those of failed scenarios.
    let keep = args.windows(2).find(|w| w[0] == "--keep").map(|w| PathBuf::from(&w[1]));
    let mut all_pass = true;
    for sc in scenarios() {
        if let Some(o) = &only {
            if o != sc.name {
                continue;
            }
        }
        if ci_safe && !sc.ci_safe {
            continue;
        }
        let ok = run_scenario(&exe, &sc, keep.as_deref());
        if !ok {
            all_pass = false;
        }
    }
    if all_pass {
        0
    } else {
        1
    }
}

fn run_scenario(exe: &Path, sc: &Scenario, keep: Option<&Path>) -> bool {
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
    let root = std::env::temp_dir().join(format!("bayan-smoke-{nanos:x}"));
    let home = root.join("home");
    let temp = root.join("temp");
    let result = (|| -> Result<(), String> {
        fs::create_dir_all(home.join(".bayan")).and_then(|_| fs::create_dir_all(&temp)).map_err(|e| e.to_string())?;
        fs::write(home.join(".bayan").join("config.json"), "{\"font_family\":\"Kawkab Mono\",\"font_size\":16.0,\"padding\":0,\"opacity\":1.0,\"cursor_blink\":false,\"shell\":\"powershell.exe\",\"scroll\":{\"smooth\":false}}").map_err(|e| e.to_string())?;
        fs::write(home.join(".bayan").join("session.json"), "{\"tabs\":[],\"active\":0,\"window\":{\"x\":50,\"y\":50,\"w\":1000,\"h\":700,\"maximized\":false}}").map_err(|e| e.to_string())?;
        for (rel, body) in &sc.plant {
            let p = home.join(rel);
            if let Some(parent) = p.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::write(&p, body).map_err(|e| e.to_string())?;
        }
        let log = temp.join("bayan_profile.log");
        let stderr_path = root.join("stderr.txt");
        let stderr_file = fs::File::create(&stderr_path).map_err(|e| e.to_string())?;
        let mut cmd = Command::new(exe);
        if let Some(dir) = sc.cwd {
            cmd.arg("-d").arg(home.join(dir));
        }
        cmd.env("USERPROFILE", &home)
            .env("HOME", &home)
            .env("TEMP", &temp)
            .env("TMP", &temp)
            .env("BAYAN_PROFILE", "1")
            .env("BAYAN_SHOW_NOW", "1")
            .stderr(Stdio::from(stderr_file));
        for (k, v) in &sc.env {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let deadline = Instant::now() + Duration::from_secs(30);
        let mut ready = false;
        while Instant::now() < deadline {
            if let Ok(Some(_)) = child.try_wait() {
                return Err("Bayan exited before capture".into());
            }
            if let Ok(t) = fs::read_to_string(&log) {
                if t.contains(" ms  renderer ready") {
                    ready = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        if !ready {
            let _ = child.kill();
            let _ = child.wait();
            return Err("window never reached renderer ready".into());
        }
        std::thread::sleep(Duration::from_secs(sc.settle));
        let pid = child.id();
        let hwnd = find_window(pid);
        if hwnd == 0 {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!("no visible window owned by PID {pid}"));
        }
        if let Some(action) = sc.click {
            if let Some((_, text)) = sc.env.iter().find(|(k, _)| *k == CLIPBOARD) {
                set_clipboard(text)?;
            }
            unsafe { SetForegroundWindow(hwnd) };
            std::thread::sleep(Duration::from_millis(400));
            let mut r = Rect { left: 0, top: 0, right: 0, bottom: 0 };
            unsafe { GetClientRect(hwnd, &mut r) };
            let at = |fx: f64, fy: f64, right: bool| click(hwnd, (r.right - r.left) as usize, (r.bottom - r.top) as usize, fx, fy, right);
            // A hosted runner is an administrator, and Bayan says so on a
            // card that takes every click meant for the terminal. Close it
            // with its button. For `Confirm` the scenario's own card follows.
            let mut answered = 0;
            while let Some((fx, fy)) = card_button(&capture(hwnd)?.0) {
                if answered == 3 {
                    return Err("a card stays up after its button was clicked".into());
                }
                at(fx, fy, false);
                answered += 1;
                std::thread::sleep(Duration::from_millis(1000));
            }
            match action {
                Click::Confirm if answered == 0 => return Err("no card button on screen".into()),
                Click::Confirm => {}
                Click::Drag(from, to) => drag(hwnd, ((r.right - r.left) as f64, (r.bottom - r.top) as f64), from, to),
                Click::Right(fx, fy, clicks) => {
                    for i in 0..clicks {
                        // Slower than any double click: the second one must
                        // open the menu however late it comes.
                        if i > 0 {
                            std::thread::sleep(Duration::from_secs(2));
                        }
                        at(fx, fy, true);
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(1200));
        }
        let (bmp, dpi) = capture(hwnd)?;
        let _ = child.kill();
        let _ = child.wait();
        if let Some(dir) = keep {
            fs::create_dir_all(dir).and_then(|_| write_bmp(&dir.join(format!("{}.bmp", sc.name)), &bmp)).map_err(|e| e.to_string())?;
        }
        let res = (sc.assert)(&bmp, dpi);
        if res.is_err() {
            let _ = write_bmp(&root.join(format!("{}.bmp", sc.name)), &bmp);
        }
        res
    })();
    if result.is_ok() {
        let _ = fs::remove_dir_all(&root);
    }
    match result {
        Ok(()) => {
            println!("PASS {}", sc.name);
            true
        }
        Err(e) => {
            println!("FAIL {}: {e} (artifacts: {})", sc.name, root.display());
            // what Bayan itself said, which is gone with the runner
            for line in fs::read_to_string(root.join("stderr.txt")).unwrap_or_default().lines().take(20) {
                println!("  {line}");
            }
            false
        }
    }
}
