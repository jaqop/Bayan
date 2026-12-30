//! Screen-reader tree for NVDA, JAWS and Narrator.
//!
//! AccessKit turns this tree into UI Automation on Windows. Until the
//! first client asks for the tree, `update_if_active` does not run the
//! builder. On Windows that client leaves the adapter active for the
//! rest of the session (the deactivate message is ignored), so later
//! frames are gated by [`TreePace`]: an unchanged stamp does not rebuild,
//! and a moving one is published at about 10 Hz with a trailing update
//! so the last state is not dropped.
//!
//! Pane text is the grid's storage order. That is the logical order the
//! program emitted. The renderer reorders Arabic for the screen; a reader
//! must not be handed that visual order, or Arabic is spoken backwards.
//! Claude's visual grid is the exception, restored with the same map the
//! copy path uses.
//!
//! A flood (`cargo build`) must not raise a text-changed or live-region
//! event per line. [`OutputGate`] keeps the document on the last published
//! snapshot until [`GAP_MS`] has elapsed, then publishes one tail. An OSC
//! 133 finish replaces that tail with a single exit-code sentence.

use accesskit::{
    Live, Node, NodeId, Rect, Role, TextDirection, TextPosition, TextSelection, TreeId, TreeInfo,
    TreeUpdate,
};
#[cfg(test)]
use alacritty_terminal::event::EventListener;
use alacritty_terminal::index::Point;
use alacritty_terminal::selection::SelectionRange;
use alacritty_terminal::term::cell::Flags;
#[cfg(test)]
use alacritty_terminal::term::Term;

use crate::bidi;
use crate::lang::{self, tr};

/// How long a burst of output is held before one announcement.
pub const GAP_MS: u64 = 500;

/// Minimum gap between tree builds once a client is connected. 100ms is
/// about 10 Hz: a `cargo build` redraws far faster than a reader can use.
pub const TREE_MIN_MS: u64 = 100;

/// Lines kept in one announcement. Older lines are counted, not read.
const TAIL_LINES: usize = 8;

/// Characters kept in that tail, from the end.
const TAIL_CHARS: usize = 280;

/// `word_starts` is a `u8` index, so a run stays under 256 characters.
const RUN_CHARS: usize = 200;

const ID_ROOT: NodeId = NodeId(1);
const ID_TABS: NodeId = NodeId(2);
const ID_LIVE: NodeId = NodeId(3);
const ID_PALETTE: NodeId = NodeId(4);
const ID_DIALOG: NodeId = NodeId(5);
const ID_PALETTE_LIST: NodeId = NodeId(6);
const ID_PALETTE_QUERY: NodeId = NodeId(7);
const ID_DIALOG_BODY: NodeId = NodeId(8);
const ID_SIDE: NodeId = NodeId(9);

pub fn tab_node(index: usize) -> NodeId {
    NodeId(0x0001_0000 + index as u64)
}

pub fn pane_node(tab: usize, pane: usize) -> NodeId {
    NodeId(0x0002_0000 + (tab as u64) * 64 + pane as u64)
}

fn run_node(tab: usize, pane: usize, line: usize, part: usize) -> NodeId {
    // Paragraphs can span many physical rows. Four part bits were only
    // enough for 3200 characters and aliased the next paragraph after that.
    // Separate 16-bit tab/line, 4-bit pane, and 24-bit part namespaces.
    NodeId(
        0x1000_0000_0000_0000
            | ((tab as u64) << 44)
            | ((pane as u64) << 40)
            | ((line as u64) << 24)
            | part as u64,
    )
}

fn side_node(index: usize) -> NodeId {
    NodeId(0x0008_0000 + index as u64)
}

fn option_node(index: usize) -> NodeId {
    NodeId(0x0004_0000 + index as u64)
}

pub fn tab_list_name() -> &'static str {
    tr("التبويبات", "Tabs")
}

pub fn pane_name(index: usize, count: usize) -> String {
    if count <= 1 {
        tr("اللوحة", "Pane").to_string()
    } else {
        lang::trf("اللوحة {n}", "Pane {n}", &[("n", &(index + 1).to_string())])
    }
}

pub fn palette_name() -> &'static str {
    tr("لوحة الأوامر", "Command palette")
}

pub fn menu_name() -> &'static str {
    tr("القائمة", "Menu")
}

pub fn live_name() -> &'static str {
    tr("المخرجات الجديدة", "New output")
}

/// The live-region label that announces `next` after `on_screen`. AccessKit
/// raises UIA LiveRegionChanged only when the name string differs, so a
/// repeat gets a trailing ASCII space: unspoken, and unlike U+200B it is
/// not printed as an escape by braille tables.
pub fn live_label(on_screen: &str, mut next: String) -> String {
    if next == on_screen {
        next.push(' ');
    }
    next
}

pub fn paste_dialog_name() -> &'static str {
    tr("تأكيد اللصق", "Confirm paste")
}

pub fn search_name() -> &'static str {
    tr("بحث", "Search")
}

/// The close card's question, shared with the drawn card.
pub fn close_pane_message(cmd: &str) -> String {
    lang::trf(
        "الأمر «{cmd}» ما يزال يعمل — إغلاق اللوحة؟",
        "“{cmd}” is still running — close the pane?",
        &[("cmd", cmd)],
    )
}

/// `tab` is the tab card; the window card names Bayan.
pub fn close_count_message(n: usize, tab: bool) -> String {
    let n = n.to_string();
    if tab {
        lang::trf(
            "{n} أمر ما يزال يعمل — إغلاق التبويب؟",
            "{n} command(s) still running — close the tab?",
            &[("n", &n)],
        )
    } else {
        lang::trf(
            "{n} أمر ما يزال يعمل — إغلاق بيان؟",
            "{n} command(s) still running — close Bayan?",
            &[("n", &n)],
        )
    }
}

/// The card before several tabs close at once.
pub fn close_beside_message(n: usize) -> String {
    lang::trf(
        "{n} أمر ما يزال يعمل — إغلاق هذه التبويبات؟",
        "{n} command(s) still running — close these tabs?",
        &[("n", &n.to_string())],
    )
}

/// One spoken sentence for an OSC 133 D. The exit code is in the sentence
/// so a reader does not have to guess success from the title alone.
pub fn finish_sentence(exit: Option<i32>, command: &str) -> String {
    let head = match exit {
        Some(0) => tr("اكتمل الأمر", "Command finished"),
        Some(_) => tr("فشل الأمر", "Command failed"),
        None => tr("انتهى الأمر", "Command ended"),
    };
    let code = match exit {
        Some(n) => lang::trf("رمز الخروج {n}", "exit code {n}", &[("n", &n.to_string())]),
        None => tr("بدون رمز خروج", "no exit code").to_string(),
    };
    let cmd = command.trim();
    if cmd.is_empty() {
        format!("{head}، {code}")
    } else if lang::rtl() {
        format!("{head}: {cmd}، {code}")
    } else {
        format!("{head}: {cmd}, {code}")
    }
}

/// One stored cell, spacer cells already dropped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GridCell {
    pub col: usize,
    pub ch: char,
    pub width: usize,
    pub extra: String,
}

/// A visible row in logical order, with the column each character covers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogicalLine {
    pub text: String,
    pub cols: Vec<usize>,
    pub widths: Vec<usize>,
}

/// Storage order, trimmed of the blank cells a row is padded with.
/// `claude` runs the visual-to-logical map; every other program is already
/// logical and must be left alone.
#[cfg(test)]
fn logical_line(cells: &[GridCell], claude: bool) -> LogicalLine {
    logical_row(cells, claude, true, &[])
}

fn logical_row(
    cells: &[GridCell],
    claude: bool,
    trim_padding: bool,
    rule: &[usize],
) -> LogicalLine {
    let mut ordered = cells.to_vec();
    ordered.sort_by_key(|c| c.col);
    let mut text = String::new();
    let mut cols = Vec::new();
    let mut widths = Vec::new();
    let mut expect = 0usize;
    for cell in &ordered {
        let width = cell.width.max(1);
        while expect < cell.col {
            text.push(' ');
            cols.push(expect);
            widths.push(1);
            expect += 1;
        }
        text.push(cell.ch);
        cols.push(cell.col);
        widths.push(width);
        expect = cell.col + width;
        for ch in cell.extra.chars() {
            text.push(ch);
            cols.push(cell.col);
            widths.push(0);
        }
    }
    let (text, cols, widths) = if claude {
        match bidi::restore_row_map(&text, rule) {
            Some((logical, map)) => {
                let mut ncols = Vec::with_capacity(map.len());
                let mut nwidths = Vec::with_capacity(map.len());
                for i in map {
                    ncols.push(cols.get(i).copied().unwrap_or(0));
                    nwidths.push(widths.get(i).copied().unwrap_or(1));
                }
                (logical, ncols, nwidths)
            }
            None => (text, cols, widths),
        }
    } else {
        (text, cols, widths)
    };
    let mut line = LogicalLine { text, cols, widths };
    while trim_padding && line.text.ends_with(' ') {
        line.text.pop();
        line.cols.pop();
        line.widths.pop();
    }
    line
}

/// Cells copied out of the grid. No BiDi work: that happens after the lock.
#[derive(Clone, Debug)]
pub struct RawPane {
    pub rows: Vec<Vec<GridCell>>,
    /// A full grid row can continue without a newline. Preserve the source
    /// column span for caret/selection mapping after joining those rows.
    pub columns: usize,
    pub wrapped: Vec<bool>,
    pub cursor: Option<(usize, usize)>,
    pub selection: Option<((usize, usize), (usize, usize))>,
}

/// Logical paragraphs in the visible pane, caret and inclusive selection.
/// A joined row's columns are offset by its original grid-row width, so
/// positions still identify the source cells rather than visual glyphs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneText {
    pub lines: Vec<LogicalLine>,
    pub cursor: Option<(usize, usize)>,
    pub selection: Option<((usize, usize), (usize, usize))>,
}

/// Copy the visible grid out of the frame photograph. No BiDi work: that
/// happens in [`pane_text`], long after the locks are dropped. A frame that
/// was never captured (no redraw yet) yields an empty pane.
pub fn copy_pane(frame: &crate::pane_frame::PaneFrame) -> RawPane {
    let off = frame.display_offset as i32;
    let rows = frame.rows;
    let columns = frame.columns;
    // The photograph's wrapped[r] is the PREVIOUS row's flag; the reader
    // joins on a row's own flag, which is wrapped[r + 1]. Before the first
    // capture there is no photograph: the rows read as unwrapped.
    let wrapped = frame
        .wrapped
        .get(1..rows + 1)
        .map(|w| w.to_vec())
        .unwrap_or_else(|| vec![false; rows]);
    let mut cells = vec![Vec::new(); rows];
    for (li, span) in frame.row_spans.iter().enumerate() {
        for fc in &frame.cells[span.start..span.end] {
            if fc
                .flags
                .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
            {
                continue;
            }
            let hidden = fc.flags.intersects(Flags::HIDDEN);
            let ch = if hidden { ' ' } else { fc.c };
            let width = fc.w();
            let extra = if hidden {
                String::new()
            } else {
                fc.zw.iter().collect()
            };
            cells[li].push(GridCell {
                col: fc.col,
                ch,
                width,
                extra,
            });
        }
    }
    RawPane {
        rows: cells,
        columns,
        wrapped,
        cursor: viewport_cursor(frame.cursor.point, off, rows),
        selection: frame
            .selection_range
            .and_then(|sel| viewport_selection(sel, off, rows)),
    }
}

/// Logical paragraphs from a [`copy_pane`] snapshot. Only soft wraps join;
/// explicit newlines and their blank lines remain. `claude` retains its
/// existing per-row visual-order restoration.
pub fn pane_text(raw: RawPane, claude: bool) -> PaneText {
    let mut lines: Vec<LogicalLine> = Vec::new();
    let mut source_rows = Vec::with_capacity(raw.rows.len());
    let mut offset = 0;
    for (row, cells) in raw.rows.iter().enumerate() {
        // Visual-order application output keeps its existing per-row
        // restoration. Normal terminal output is already logical Unicode.
        let continued = !claude && row > 0 && raw.wrapped[row - 1];
        if continued {
            offset += raw.columns;
        } else {
            offset = 0;
            lines.push(LogicalLine {
                text: String::new(),
                cols: Vec::new(),
                widths: Vec::new(),
            });
        }
        let rule = if claude {
            crate::bidi_table::nearest_rule(raw.rows.len(), row, |i| {
                raw.rows[i].iter().map(|c| (c.col, c.ch))
            })
        } else {
            Vec::new()
        };
        let logical = logical_row(cells, claude, claude || !raw.wrapped[row], &rule);
        let paragraph = lines.len() - 1;
        let line = &mut lines[paragraph];
        line.text.push_str(&logical.text);
        line.cols
            .extend(logical.cols.iter().map(|col| offset + col));
        line.widths.extend(logical.widths);
        source_rows.push((paragraph, offset));
    }
    let map_point = |(row, col): (usize, usize)| {
        source_rows
            .get(row)
            .map(|&(paragraph, offset)| (paragraph, offset.saturating_add(col)))
    };
    PaneText {
        lines,
        cursor: raw.cursor.and_then(map_point),
        selection: raw
            .selection
            .and_then(|(start, end)| Some((map_point(start)?, map_point(end)?))),
    }
}

/// Copy and restore. The window drops the lock between the two steps, so
/// this combined helper is for tests.
#[cfg(test)]
fn read_pane<T: EventListener>(term: &Term<T>, claude: bool) -> PaneText {
    let mut frame = crate::pane_frame::PaneFrame::new();
    frame.capture_grid(term);
    pane_text(copy_pane(&frame), claude)
}

fn viewport_cursor(point: Point, off: i32, rows: usize) -> Option<(usize, usize)> {
    let v = point.line.0 + off;
    (v >= 0 && (v as usize) < rows).then_some((v as usize, point.column.0))
}

/// Inclusive endpoints. A range that misses the viewport entirely is none;
/// a range that crosses the edge is clipped to the visible rows.
fn viewport_selection(
    sel: SelectionRange,
    off: i32,
    rows: usize,
) -> Option<((usize, usize), (usize, usize))> {
    if rows == 0 {
        return None;
    }
    let a = sel.start.line.0 + off;
    let b = sel.end.line.0 + off;
    if b < 0 || a >= rows as i32 {
        return None;
    }
    let a_row = a.max(0) as usize;
    let b_row = (b as usize).min(rows - 1);
    let a_col = if a < 0 { 0 } else { sel.start.column.0 };
    let b_col = if b >= rows as i32 {
        usize::MAX
    } else {
        sel.end.column.0
    };
    Some(((a_row, a_col), (b_row, b_col)))
}

/// Lines added under `prev` by a scroll, not an in-place edit of the last
/// row (that is the user typing). The first snapshot returns nothing: a
/// reader connecting mid-session must not hear the whole screen.
pub fn appended_lines(prev: &[String], next: &[String]) -> Vec<String> {
    if prev.is_empty() {
        return Vec::new();
    }
    if next.len() >= prev.len() && next[..prev.len()] == prev[..] {
        return next[prev.len()..].to_vec();
    }
    // The last paragraph may have grown across soft wraps before its real
    // newline arrives. Announce the completed paragraph, not each edit.
    let last = prev.len() - 1;
    if next.len() > prev.len()
        && next[..last] == prev[..last]
        && next[last].starts_with(&prev[last])
    {
        return next[last..].to_vec();
    }
    let max_k = prev.len().min(next.len());
    for k in 1..=max_k {
        let tail = &prev[k..];
        if tail.is_empty() {
            break;
        }
        if next.len() >= tail.len() && next[..tail.len()] == tail[..] {
            return next[tail.len()..].to_vec();
        }
    }
    Vec::new()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Finish {
    exit: Option<i32>,
    command: String,
}

/// Coalesces output lines and a command-finish sentence.
#[derive(Clone, Debug, Default)]
struct Announcer {
    lines: Vec<String>,
    skipped: usize,
    started_ms: Option<u64>,
    finish: Option<Finish>,
}

impl Announcer {
    fn push_lines(&mut self, fresh: &[String], now_ms: u64) {
        for line in fresh {
            let line = line.trim_end();
            if line.is_empty() {
                continue;
            }
            if self.started_ms.is_none() {
                self.started_ms = Some(now_ms);
            }
            self.lines.push(line.to_string());
            if self.lines.len() > TAIL_LINES {
                let drop_n = self.lines.len() - TAIL_LINES;
                self.lines.drain(..drop_n);
                self.skipped += drop_n;
            }
        }
    }

    fn command_finished(&mut self, exit: Option<i32>, command: &str, now_ms: u64) {
        if self.started_ms.is_none() {
            self.started_ms = Some(now_ms);
        }
        self.finish = Some(Finish {
            exit,
            command: command.trim().to_string(),
        });
        // The flood is not also read. The finish sentence is the announcement.
        self.lines.clear();
        self.skipped = 0;
    }

    fn poll(&mut self, now_ms: u64) -> Option<String> {
        if let Some(finish) = self.finish.take() {
            self.started_ms = None;
            self.lines.clear();
            self.skipped = 0;
            return Some(finish_sentence(finish.exit, &finish.command));
        }
        let due = self
            .started_ms
            .is_some_and(|t| now_ms.saturating_sub(t) >= GAP_MS);
        if !due || self.lines.is_empty() {
            return None;
        }
        let text = coalesce_tail(&self.lines, self.skipped);
        self.lines.clear();
        self.skipped = 0;
        self.started_ms = None;
        Some(text)
    }

    fn is_pending(&self) -> bool {
        self.finish.is_some() || self.started_ms.is_some()
    }

    /// Absolute millisecond at which [`Self::poll`] will yield, if anything is held.
    fn flush_at_ms(&self) -> Option<u64> {
        if self.finish.is_some() {
            return Some(0);
        }
        self.started_ms.map(|t| t.saturating_add(GAP_MS))
    }
}

fn coalesce_tail(lines: &[String], skipped: usize) -> String {
    let mut chosen: Vec<&str> = lines.iter().map(String::as_str).collect();
    while chosen.len() > 1
        && chosen.iter().map(|s| s.chars().count() + 1).sum::<usize>() > TAIL_CHARS
    {
        chosen.remove(0);
    }
    let omitted = skipped + lines.len() - chosen.len();
    let mut body = chosen.join("\n");
    if let Some((start, _)) = body
        .char_indices()
        .rev()
        .nth(TAIL_CHARS - 1)
        .filter(|(i, _)| *i > 0)
    {
        let boundary = if body[..start].ends_with(char::is_whitespace) {
            Some(start)
        } else {
            body[start..].find(char::is_whitespace).map(|i| start + i)
        };
        let tail = boundary.map(|i| body[i..].trim_start()).unwrap_or("");
        body = if tail.is_empty() {
            tr(
                "مخرجات طويلة؛ راجع المستند لقراءتها",
                "Long output; review the document to read it",
            )
            .into()
        } else {
            format!("… {tail}")
        };
    }
    if omitted == 0 {
        body
    } else {
        let older = lang::trf(
            "… {n} سطراً أقدم",
            "… {n} earlier lines",
            &[("n", &omitted.to_string())],
        );
        format!("{older}\n{body}")
    }
}

/// What [`OutputGate::push`] tells the tree builder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GateUpdate {
    /// False while a burst is held: the document stays on the previous
    /// snapshot so UI Automation does not raise text-changed per line.
    pub refresh_document: bool,
    /// A new live-region name, when one announcement is due.
    pub live: Option<String>,
}

/// Whether to build the tree now, and when a held change should be sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pace {
    pub publish: bool,
    /// Absolute time on the caller's clock. `None` when nothing is held.
    pub wake_ms: Option<u64>,
}

/// At most one publish per [`TREE_MIN_MS`]. A fingerprint that arrives
/// inside the window replaces the held one and is sent when the window
/// ends, so the last state of a burst is always published.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TreePace {
    last_fp: Option<u64>,
    last_ms: Option<u64>,
    held: Option<u64>,
}

impl TreePace {
    pub fn consider(&mut self, fp: u64, now_ms: u64) -> Pace {
        if self.last_fp == Some(fp) {
            self.held = None;
            return Pace {
                publish: false,
                wake_ms: None,
            };
        }
        self.held = Some(fp);
        let ready = self
            .last_ms
            .is_none_or(|t| now_ms.saturating_sub(t) >= TREE_MIN_MS);
        if ready {
            self.last_fp = self.held.take();
            self.last_ms = Some(now_ms);
            return Pace {
                publish: true,
                wake_ms: None,
            };
        }
        Pace {
            publish: false,
            wake_ms: self.last_ms.map(|t| t.saturating_add(TREE_MIN_MS)),
        }
    }

    /// A build that happened for the announcement timer, not because the
    /// pace opened a slot. The fingerprint is consumed either way.
    pub fn note_published(&mut self, fp: u64, now_ms: u64) {
        self.last_fp = Some(fp);
        self.last_ms = Some(now_ms);
        self.held = None;
    }
}

/// Cursor, scroll, and selection of one pane. Not the cells: those are
/// what a full rebuild copies, and a stamp must stay cheap.
pub fn pane_stamp(frame: &crate::pane_frame::PaneFrame) -> u64 {
    let point = frame.grid_cursor;
    let mut h = stamp_mix(0, point.line.0 as u64);
    h = stamp_mix(h, point.column.0 as u64);
    h = stamp_mix(h, frame.display_offset);
    match frame.selection_range {
        Some(sel) => {
            h = stamp_mix(h, 1);
            h = stamp_mix(h, sel.start.line.0 as u64);
            h = stamp_mix(h, sel.start.column.0 as u64);
            h = stamp_mix(h, sel.end.line.0 as u64);
            h = stamp_mix(h, sel.end.column.0 as u64);
            stamp_mix(h, u64::from(sel.is_block))
        }
        None => stamp_mix(h, 0),
    }
}

pub fn stamp_mix(h: u64, v: u64) -> u64 {
    h.wrapping_mul(0x100000001b3) ^ v
}

pub fn stamp_str(mut h: u64, text: &str) -> u64 {
    h = stamp_mix(h, text.len() as u64);
    for b in text.bytes() {
        h = stamp_mix(h, u64::from(b));
    }
    h
}

/// Diff, hold, and flush. The document text moves only when
/// [`GateUpdate::refresh_document`] is set.
#[derive(Clone, Debug, Default)]
pub struct OutputGate {
    announcer: Announcer,
    seen: Vec<String>,
    seeded: bool,
}

impl OutputGate {
    pub fn push(&mut self, lines: &[String], now_ms: u64) -> GateUpdate {
        if !self.seeded {
            self.seeded = true;
            self.seen = lines.to_vec();
            return GateUpdate {
                refresh_document: true,
                live: None,
            };
        }
        let fresh = appended_lines(&self.seen, lines);
        self.seen = lines.to_vec();
        self.announcer.push_lines(&fresh, now_ms);
        let live = self.announcer.poll(now_ms);
        let refresh_document = live.is_some() || !self.announcer.is_pending();
        GateUpdate {
            refresh_document,
            live,
        }
    }

    pub fn command_finished(&mut self, exit: Option<i32>, command: &str, now_ms: u64) {
        self.announcer.command_finished(exit, command, now_ms);
    }

    pub fn flush_at_ms(&self) -> Option<u64> {
        self.announcer.flush_at_ms()
    }

    /// A different pane must not be diffed against this one's lines.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// One tab in the bar.
#[derive(Clone, Debug)]
pub struct TabItem {
    pub index: usize,
    pub name: String,
    pub selected: bool,
}

/// One pane of the active tab.
#[derive(Clone, Debug)]
pub struct PaneItem {
    pub index: usize,
    pub name: String,
    pub text: PaneText,
    /// The focused caret's box in logical window pixels (x, y, w, h), set only
    /// for the focused pane. Giving the focused document node these bounds lets
    /// Windows Magnifier track the caret. `None` leaves the node unbounded.
    pub caret_bounds: Option<(i32, i32, i32, i32)>,
}

/// The command palette, or the right-click menu when `menu` is set.
#[derive(Clone, Debug)]
pub struct PaletteItem {
    pub name: String,
    pub query: String,
    pub rows: Vec<String>,
    pub selected: usize,
    pub menu: bool,
}

/// A confirm card or an error card.
#[derive(Clone, Debug)]
pub struct DialogItem {
    pub name: String,
    pub body: String,
}

/// The open side panel: its list, and the rows on screen. A folder can hold
/// thousands, and the keyboard's row is always one of those on screen.
#[derive(Clone, Debug)]
pub struct SideItem {
    pub name: String,
    /// Index in the whole list, name, depth, and whether a folder is open.
    pub rows: Vec<(usize, String, i32, Option<bool>)>,
    pub count: usize,
    /// The keyboard's row, `None` while the keys are the terminal's.
    pub selected: Option<usize>,
}

/// Everything the tree is built from. Strings are already in the UI language.
#[derive(Clone, Debug)]
pub struct View {
    pub tabs: Vec<TabItem>,
    pub active_tab: usize,
    pub panes: Vec<PaneItem>,
    pub focused_pane: usize,
    pub live: String,
    pub side: Option<SideItem>,
    pub palette: Option<PaletteItem>,
    pub dialog: Option<DialogItem>,
}

/// Full tree. AccessKit's proxy activation returns no initial tree, so
/// every update from Bayan is a full tree.
pub fn build_tree(view: &View) -> TreeUpdate {
    let mut nodes = Vec::new();
    let mut root_children = Vec::new();

    let mut tab_ids = Vec::new();
    for tab in &view.tabs {
        let id = tab_node(tab.index);
        tab_ids.push(id);
        let mut node = Node::new(Role::Tab);
        node.set_label(tab.name.clone());
        if tab.selected {
            node.set_selected(true);
            for pane in &view.panes {
                node.push_child(pane_node(view.active_tab, pane.index));
            }
        }
        nodes.push((id, node));
    }
    let mut tabs = Node::new(Role::TabList);
    tabs.set_label(tab_list_name());
    tabs.set_children(tab_ids);
    nodes.push((ID_TABS, tabs));
    root_children.push(ID_TABS);

    let nested = view.tabs.iter().any(|tab| tab.selected);
    for pane in &view.panes {
        let id = pane_node(view.active_tab, pane.index);
        nodes.extend(pane_nodes(view.active_tab, pane));
        if !nested {
            root_children.push(id);
        }
    }

    let mut live = Node::new(Role::Log);
    live.set_label(view.live.clone());
    live.set_live(Live::Polite);
    nodes.push((ID_LIVE, live));
    root_children.push(ID_LIVE);

    if let Some(side) = &view.side {
        nodes.extend(side_nodes(side));
        root_children.push(ID_SIDE);
    }
    if let Some(palette) = &view.palette {
        nodes.extend(palette_nodes(palette));
        root_children.push(ID_PALETTE);
    }
    if let Some(dialog) = &view.dialog {
        nodes.extend(dialog_nodes(dialog));
        root_children.push(ID_DIALOG);
    }

    let mut root = Node::new(Role::Window);
    root.set_label("Bayan — بيان");
    root.set_children(root_children);
    nodes.push((ID_ROOT, root));

    TreeUpdate {
        nodes,
        tree: Some(TreeInfo::new(ID_ROOT)),
        tree_id: TreeId::ROOT,
        focus: focus_of(view),
    }
}

fn focus_of(view: &View) -> NodeId {
    if view.dialog.is_some() {
        return ID_DIALOG;
    }
    if let Some(palette) = &view.palette {
        if palette.rows.is_empty() {
            return ID_PALETTE;
        }
        let sel = palette.selected.min(palette.rows.len() - 1);
        return option_node(sel);
    }
    if let Some(side) = &view.side {
        if let Some(at) = side.selected {
            let there = side.rows.iter().any(|row| row.0 == at);
            return if there { side_node(at) } else { ID_SIDE };
        }
    }
    if view.panes.is_empty() {
        return ID_ROOT;
    }
    let pane = view.focused_pane.min(view.panes.len() - 1);
    let index = view.panes[pane].index;
    pane_node(view.active_tab, index)
}

fn pane_nodes(tab: usize, pane: &PaneItem) -> Vec<(NodeId, Node)> {
    let mut runs = Vec::new();
    let mut children = Vec::new();
    for (li, line) in pane.text.lines.iter().enumerate() {
        let built = split_runs(tab, pane.index, li, line);
        let dir = text_direction(&line.text);
        for (i, run) in built.iter().enumerate() {
            let mut node = Node::new(Role::TextRun);
            node.set_value(run.value.clone());
            node.set_character_lengths(run.lengths.clone());
            node.set_word_starts(run.words.clone());
            node.set_text_direction(dir);
            if let Some(language) = run.language {
                node.set_language(language);
            }
            if let Some(next) = built.get(i + 1) {
                node.set_next_on_line(next.id);
            }
            if i > 0 {
                node.set_previous_on_line(built[i - 1].id);
            }
            children.push(run.id);
            runs.push((run.id, node));
        }
    }
    if children.is_empty() {
        let id = run_node(tab, pane.index, 0, 0);
        let mut node = Node::new(Role::TextRun);
        node.set_value("\n");
        node.set_character_lengths(vec![1]);
        node.set_text_direction(TextDirection::LeftToRight);
        children.push(id);
        runs.push((id, node));
    }

    let mut doc = Node::new(Role::Document);
    doc.set_label(pane.name.clone());
    doc.set_children(children.clone());
    // The focused pane's document is the tree's focus node; bounding it to the
    // caret lets Windows Magnifier follow the caret. Only the focused pane
    // carries caret_bounds.
    if let Some((x, y, w, h)) = pane.caret_bounds {
        doc.set_bounds(Rect::new(
            x as f64,
            y as f64,
            (x + w) as f64,
            (y + h) as f64,
        ));
    }
    // No SetTextSelection: ActionRequested does not handle it, so a reader
    // must not be told it can move the selection.
    doc.set_font_family("monospace");
    if let Some((anchor, focus)) = text_selection(tab, pane) {
        doc.set_text_selection(TextSelection { anchor, focus });
    }
    let mut out = runs;
    out.push((pane_node(tab, pane.index), doc));
    out
}

struct BuiltRun {
    id: NodeId,
    value: String,
    lengths: Vec<u8>,
    words: Vec<u8>,
    language: Option<&'static str>,
}

struct RunSpan {
    start: usize,
    end: usize,
    language: Option<&'static str>,
}

/// Script tags let the reader select its own installed voices. Neutral
/// characters stay with their surrounding run; other scripts stay untagged.
fn run_spans(chars: &[char]) -> Vec<RunSpan> {
    let mut spans = Vec::new();
    let mut start = 0;
    let mut language = None;
    let mut has_letters = false;
    for (i, &ch) in chars.iter().enumerate() {
        let next = if ch.is_ascii_alphabetic() {
            Some("en-US")
        } else if ch.is_alphabetic() {
            if bidi::is_arabic_letter(ch) {
                Some("ar-SA")
            } else if matches!(ch, '\u{0590}'..='\u{05FF}' | '\u{FB1D}'..='\u{FB4F}') {
                Some("he-IL")
            } else {
                None
            }
        } else {
            language
        };
        if i - start >= RUN_CHARS || (next != language && has_letters) {
            spans.push(RunSpan {
                start,
                end: i,
                language,
            });
            start = i;
            has_letters = false;
        }
        language = next;
        has_letters |= ch.is_alphabetic();
    }
    spans.push(RunSpan {
        start,
        end: chars.len(),
        language,
    });
    spans
}

fn split_runs(tab: usize, pane: usize, line: usize, src: &LogicalLine) -> Vec<BuiltRun> {
    let chars: Vec<char> = src.text.chars().collect();
    let spans = run_spans(&chars);
    let mut runs = Vec::with_capacity(spans.len());
    for (part, span) in spans.iter().enumerate() {
        let mut value: String = chars[span.start..span.end].iter().collect();
        let last = part + 1 == spans.len();
        if last {
            value.push('\n');
        }
        let lengths: Vec<u8> = value.chars().map(|c| c.len_utf8() as u8).collect();
        let words = word_starts(&value);
        runs.push(BuiltRun {
            id: run_node(tab, pane, line, part),
            value,
            lengths,
            words,
            language: span.language,
        });
    }
    runs
}

fn word_starts(value: &str) -> Vec<u8> {
    let mut starts = Vec::new();
    let mut in_word = false;
    for (i, ch) in value.chars().enumerate() {
        if i > u8::MAX as usize {
            break;
        }
        if ch == '\n' {
            break;
        }
        if ch.is_whitespace() {
            in_word = false;
        } else if !in_word {
            if i > 0 {
                starts.push(i as u8);
            }
            in_word = true;
        }
    }
    starts
}

/// First strong character. This is metadata for the run; the string itself
/// stays in logical order.
fn text_direction(text: &str) -> TextDirection {
    for ch in text.chars() {
        if bidi::is_rtl_script(ch) {
            return TextDirection::RightToLeft;
        }
        if ch.is_alphabetic() {
            return TextDirection::LeftToRight;
        }
    }
    TextDirection::LeftToRight
}

/// Character under `col`, or the line break when the caret sits past the row.
fn char_index_at(line: &LogicalLine, col: usize) -> usize {
    for (i, (&c, &w)) in line.cols.iter().zip(line.widths.iter()).enumerate() {
        if w == 0 {
            continue;
        }
        // columns go down inside restored Arabic, so the first that ends past
        // `col` can be another letter
        if (c..c + w).contains(&col) {
            return i;
        }
    }
    line.cols.len()
}

fn position_at(
    tab: usize,
    pane: usize,
    line_index: usize,
    line: &LogicalLine,
    col: usize,
    after_cell: bool,
) -> TextPosition {
    let mut index = char_index_at(line, col);
    if after_cell && index < line.cols.len() {
        let owner = line.cols[index];
        while index < line.cols.len() && line.cols[index] == owner {
            index += 1;
        }
    }
    let chars: Vec<_> = line.text.chars().collect();
    let spans = run_spans(&chars);
    let part = spans
        .iter()
        .position(|span| index < span.end)
        .unwrap_or(spans.len() - 1);
    let local = index - spans[part].start;
    TextPosition {
        node: run_node(tab, pane, line_index, part),
        character_index: local,
    }
}

fn text_selection(tab: usize, pane: &PaneItem) -> Option<(TextPosition, TextPosition)> {
    let lines = &pane.text.lines;
    if lines.is_empty() {
        return None;
    }
    if let Some((anchor, focus)) = pane.text.selection {
        let anchor = point_on(tab, pane.index, lines, anchor, false);
        let focus = point_on(tab, pane.index, lines, focus, true);
        return Some((anchor, focus));
    }
    let (row, col) = pane.text.cursor?;
    let row = row.min(lines.len() - 1);
    let at = position_at(tab, pane.index, row, &lines[row], col, false);
    Some((at, at))
}

fn point_on(
    tab: usize,
    pane: usize,
    lines: &[LogicalLine],
    (row, col): (usize, usize),
    after_cell: bool,
) -> TextPosition {
    let row = row.min(lines.len() - 1);
    position_at(tab, pane, row, &lines[row], col, after_cell)
}

fn side_nodes(side: &SideItem) -> Vec<(NodeId, Node)> {
    let mut nodes = Vec::new();
    for (index, name, depth, open) in &side.rows {
        let mut node = Node::new(Role::TreeItem);
        node.set_label(name.clone());
        node.set_level(*depth as usize + 1);
        node.set_position_in_set(*index);
        if let Some(open) = open {
            node.set_expanded(*open);
        }
        node.set_selected(side.selected == Some(*index));
        nodes.push((side_node(*index), node));
    }
    let mut list = Node::new(Role::Tree);
    list.set_label(side.name.clone());
    list.set_size_of_set(side.count);
    list.set_children(nodes.iter().map(|(id, _)| *id).collect::<Vec<_>>());
    nodes.push((ID_SIDE, list));
    nodes
}

fn palette_nodes(palette: &PaletteItem) -> Vec<(NodeId, Node)> {
    let mut nodes = Vec::new();
    let mut row_ids = Vec::new();
    let sel = if palette.rows.is_empty() {
        0
    } else {
        palette.selected.min(palette.rows.len() - 1)
    };
    for (i, row) in palette.rows.iter().enumerate() {
        let id = option_node(i);
        let mut node = Node::new(if palette.menu {
            Role::MenuItem
        } else {
            Role::ListBoxOption
        });
        node.set_label(row.clone());
        if i == sel && !palette.rows.is_empty() {
            node.set_selected(true);
        }
        row_ids.push(id);
        nodes.push((id, node));
    }
    if palette.menu {
        let mut menu = Node::new(Role::Menu);
        menu.set_label(palette.name.clone());
        menu.set_children(row_ids);
        nodes.push((ID_PALETTE, menu));
        return nodes;
    }
    let mut query = Node::new(Role::SearchInput);
    query.set_label(search_name());
    query.set_value(palette.query.clone());
    nodes.push((ID_PALETTE_QUERY, query));
    let mut list = Node::new(Role::ListBox);
    list.set_label(palette.name.clone());
    list.set_children(row_ids);
    nodes.push((ID_PALETTE_LIST, list));
    let mut dialog = Node::new(Role::Dialog);
    dialog.set_label(palette.name.clone());
    dialog.set_children(vec![ID_PALETTE_QUERY, ID_PALETTE_LIST]);
    nodes.push((ID_PALETTE, dialog));
    nodes
}

fn dialog_nodes(dialog: &DialogItem) -> Vec<(NodeId, Node)> {
    let mut body = Node::new(Role::Label);
    body.set_label(dialog.body.clone());
    let mut node = Node::new(Role::Dialog);
    node.set_label(dialog.name.clone());
    node.push_child(ID_DIALOG_BODY);
    vec![(ID_DIALOG_BODY, body), (ID_DIALOG, node)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{self, Lang};
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::vte::ansi::{Processor, StdSyncHandler};

    struct LangGuard(Lang);
    impl Drop for LangGuard {
        fn drop(&mut self) {
            lang::set(self.0);
        }
    }
    fn with_lang(lang: Lang) -> LangGuard {
        let prev = lang::get();
        lang::set(lang);
        LangGuard(prev)
    }

    fn cells_of(text: &str) -> Vec<GridCell> {
        text.chars()
            .enumerate()
            .map(|(col, ch)| GridCell {
                col,
                ch,
                width: 1,
                extra: String::new(),
            })
            .collect()
    }

    fn find(update: &TreeUpdate, id: NodeId) -> &Node {
        update
            .nodes
            .iter()
            .find(|(nid, _)| *nid == id)
            .map(|(_, node)| node)
            .unwrap_or_else(|| panic!("missing node {id:?}"))
    }

    fn line_of(text: &str) -> LogicalLine {
        logical_line(&cells_of(text), false)
    }

    fn one_pane(
        text: &str,
        cursor: (usize, usize),
        selection: Option<((usize, usize), (usize, usize))>,
    ) -> View {
        View {
            tabs: vec![TabItem {
                index: 0,
                name: "المستندات".into(),
                selected: true,
            }],
            active_tab: 0,
            panes: vec![PaneItem {
                index: 0,
                name: pane_name(0, 1),
                text: PaneText {
                    lines: vec![line_of(text)],
                    cursor: Some(cursor),
                    selection,
                },
                caret_bounds: None,
            }],
            focused_pane: 0,
            live: live_name().into(),
            side: None,
            palette: None,
            dialog: None,
        }
    }

    #[test]
    fn the_side_panel_is_a_tree_and_has_the_focus_only_while_the_keys_are_there() {
        let mut view = one_pane("hello", (0, 2), None);
        view.side = Some(SideItem {
            name: "Files".into(),
            rows: vec![
                (4, "src".into(), 0, Some(true)),
                (5, "main.rs".into(), 1, None),
            ],
            count: 9,
            selected: None,
        });
        let tree = build_tree(&view);
        assert_eq!(tree.focus, pane_node(0, 0));
        assert_eq!(find(&tree, ID_SIDE).size_of_set(), Some(9));
        assert_eq!(find(&tree, side_node(4)).is_expanded(), Some(true));
        assert_eq!(find(&tree, side_node(5)).is_expanded(), None);
        assert_eq!(find(&tree, side_node(5)).level(), Some(2));
        view.side.as_mut().unwrap().selected = Some(5);
        assert_eq!(build_tree(&view).focus, side_node(5));
        // the list is being read: the focus names the panel, not a lost row
        view.side.as_mut().unwrap().rows.clear();
        assert_eq!(build_tree(&view).focus, ID_SIDE);
    }

    #[test]
    fn the_focused_caret_bounds_reach_the_document_node_for_the_magnifier() {
        let mut view = one_pane("hello", (0, 2), None);
        // Without caret bounds the focused document stays unbounded.
        let tree = build_tree(&view);
        assert!(find(&tree, pane_node(0, 0)).bounds().is_none());
        // With caret bounds (logical window pixels) the focused document — the
        // tree's focus node — carries them so Windows Magnifier can track it.
        view.panes[0].caret_bounds = Some((10, 20, 8, 16));
        let tree = build_tree(&view);
        assert_eq!(tree.focus, pane_node(0, 0));
        let bounds = find(&tree, pane_node(0, 0)).bounds().expect("caret bounds");
        assert_eq!(bounds, Rect::new(10.0, 20.0, 18.0, 36.0));
    }

    #[test]
    fn soft_wraps_are_one_readable_paragraph_in_the_actual_accessibility_tree() {
        let corpus =
            include_str!("../tests/fixtures/mixed-arabic-english.txt").replace("\r\n", "\n");
        assert!(corpus.split_whitespace().count() > 100);
        for cols in [18, 70, 102] {
            let mut term = Term::new(
                Config::default(),
                &crate::term::TermSize { cols, rows: 160 },
                VoidListener,
            );
            let mut parser = Processor::<StdSyncHandler>::new();
            parser.advance(
                &mut term,
                corpus.trim_end().replace('\n', "\r\n").as_bytes(),
            );
            let mut view = one_pane("", (0, 0), None);
            view.panes[0].text = read_pane(&term, false);
            let tree = build_tree(&view);
            let document = find(&tree, pane_node(0, 0));
            let spoken: String = document
                .children()
                .iter()
                .map(|&id| find(&tree, id).value().unwrap_or(""))
                .collect();
            assert_eq!(
                spoken.trim_end(),
                corpus.trim_end(),
                "physical wraps leaked into UIA at {cols} columns"
            );
        }
    }

    #[test]
    fn long_paragraph_runs_do_not_alias_the_next_paragraph_node_ids() {
        let mut view = one_pane("", (0, 0), None);
        view.panes[0].text.lines = vec![
            line_of(&"عربية English 123 ".repeat(300)),
            line_of("next paragraph"),
        ];
        let tree = build_tree(&view);
        let ids: std::collections::HashSet<_> = tree.nodes.iter().map(|(id, _)| *id).collect();
        assert_eq!(
            ids.len(),
            tree.nodes.len(),
            "long wrapped paragraphs must not alias another text node"
        );
    }

    #[test]
    fn copy_pane_of_an_uncaptured_frame_is_empty_not_a_panic() {
        // InitialTreeRequested can arrive before the first redraw captures
        // the grid; the reader must see an empty pane, not kill the window.
        let raw = copy_pane(&crate::pane_frame::PaneFrame::new());
        assert!(raw.rows.is_empty());
        assert!(raw.wrapped.is_empty());
        assert_eq!(raw.columns, 0);
        assert_eq!(raw.cursor, None);
        assert_eq!(raw.selection, None);
        assert!(pane_text(raw, false).lines.is_empty());
    }

    #[test]
    fn wrapped_caret_and_inclusive_selection_keep_native_cell_ownership() {
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 10, rows: 6 },
            VoidListener,
        );
        let mut parser = Processor::<StdSyncHandler>::new();
        parser.advance(&mut term, "مَرحبا abcdefghijklmnop عربي".as_bytes());
        parser.advance(&mut term, b"\x1b[2;3H");
        let mut view = one_pane("", (0, 0), None);
        let mut frame = crate::pane_frame::PaneFrame::new();
        frame.capture_grid(&term);
        let mut raw = copy_pane(&frame);
        raw.selection = Some(((0, 2), (1, 5)));
        let caret = pane_text(raw.clone(), false).cursor.unwrap();
        assert_eq!(caret, (0, 12));
        view.panes[0].text = pane_text(raw, false);
        let tree = build_tree(&view);
        let selection = find(&tree, pane_node(0, 0)).text_selection().unwrap();
        let children = find(&tree, pane_node(0, 0)).children();
        let first = children
            .iter()
            .position(|id| *id == selection.anchor.node)
            .unwrap();
        let last = children
            .iter()
            .position(|id| *id == selection.focus.node)
            .unwrap();
        let chosen: String = children[first..=last]
            .iter()
            .flat_map(|&id| {
                let value: Vec<_> = find(&tree, id).value().unwrap().chars().collect();
                let start = if id == selection.anchor.node {
                    selection.anchor.character_index
                } else {
                    0
                };
                let end = if id == selection.focus.node {
                    selection.focus.character_index
                } else {
                    value.len()
                };
                value[start..end].to_vec()
            })
            .collect();
        assert_eq!(chosen, "حبا abcdefghij");
        view.panes[0].text.selection = None;
        let tree = build_tree(&view);
        let caret = find(&tree, pane_node(0, 0)).text_selection().unwrap().focus;
        assert_eq!(
            find(&tree, caret.node)
                .value()
                .unwrap()
                .chars()
                .nth(caret.character_index),
            Some('g')
        );
    }

    #[test]
    fn wrap_spaces_wide_characters_and_explicit_newlines_remain_distinct() {
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 10, rows: 8 },
            VoidListener,
        );
        let mut parser = Processor::<StdSyncHandler>::new();
        parser.advance(
            &mut term,
            "123456789 text عربي 😀\r\nسطر آخر\r\nEnglish".as_bytes(),
        );
        let pane = read_pane(&term, false);
        assert_eq!(pane.lines[0].text, "123456789 text عربي 😀");
        assert_eq!(pane.lines[1].text, "سطر آخر");
        assert_eq!(pane.lines[2].text, "English");
        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 10, rows: 3 },
            VoidListener,
        );
        let mut parser = Processor::<StdSyncHandler>::new();
        parser.advance(&mut term, "123456789😀x".as_bytes());
        assert_eq!(
            read_pane(&term, false).lines[0].text,
            "123456789😀x",
            "wide-character wrap padding is not text"
        );
    }

    #[test]
    fn completed_growing_paragraph_is_announced_but_typing_is_not() {
        let before = vec!["ready".into(), "نقارن زمن".into()];
        let typing = vec!["ready".into(), "نقارن زمن الاستجابة".into()];
        assert!(appended_lines(&before, &typing).is_empty());
        let completed = vec!["ready".into(), "نقارن زمن الاستجابة".into(), String::new()];
        assert_eq!(appended_lines(&before, &completed), completed[1..]);
    }

    #[test]
    fn long_logical_paragraph_live_tail_is_bounded_at_whole_words() {
        let text = "English مراجعة 123 ".repeat(500);
        let tail = coalesce_tail(&[text], 0);
        assert!(
            tail.chars().count() <= TAIL_CHARS + 2,
            "unbounded live announcement"
        );
        assert!(tail.starts_with("… "));
        assert!(tail.ends_with("123 "));
        assert!(tail
            .trim_start_matches("… ")
            .split_whitespace()
            .all(|word| ["English", "مراجعة", "123"].contains(&word)));
        let unbroken = coalesce_tail(&["x".repeat(1000)], 0);
        assert!(unbroken.chars().count() < TAIL_CHARS);
        assert!(
            !unbroken.contains("xxx"),
            "an overlong token is omitted, not pronounced as a fragment"
        );
    }

    #[test]
    fn mixed_arabic_latin_line_stays_in_logical_order() {
        // Storage order is what the program wrote. Visual BiDi would put
        // the Arabic on the right and a column walk of the shaped line
        // would not equal this string.
        let ltr = logical_line(&cells_of("hello مرحبا"), false);
        assert_eq!(ltr.text, "hello مرحبا");
        assert!(ltr.text.find('م') < ltr.text.find('ا'));
        let rtl = logical_line(&cells_of("مرحبا hello"), false);
        assert_eq!(rtl.text, "مرحبا hello");
        assert!(rtl.text.starts_with('م'));
        assert!(rtl.text.ends_with("hello"));

        let mut term = Term::new(
            Config::default(),
            &crate::term::TermSize { cols: 40, rows: 4 },
            VoidListener,
        );
        let mut parser = Processor::<StdSyncHandler>::new();
        parser.advance(&mut term, "hello مرحبا".as_bytes());
        let pane = read_pane(&term, false);
        assert_eq!(pane.lines[0].text, "hello مرحبا");
    }

    #[test]
    fn mixed_text_marks_each_script_for_native_voice_switching() {
        let view = one_pane("بيان server-02 مُرَاجَعَةٌ CPU 12.5ms", (0, 0), None);
        let tree = build_tree(&view);
        let doc = find(&tree, pane_node(0, 0));
        let runs: Vec<_> = doc.children().iter().map(|&id| find(&tree, id)).collect();
        assert!(runs
            .iter()
            .any(|r| r.language() == Some("en-US") && r.value().unwrap().contains("server-02")));
        assert!(runs
            .iter()
            .any(|r| r.language() == Some("ar-SA") && r.value().unwrap().contains("مُرَاجَعَةٌ")));
        let text: String = runs.iter().map(|r| r.value().unwrap()).collect();
        assert_eq!(text, "بيان server-02 مُرَاجَعَةٌ CPU 12.5ms\n");
    }

    #[test]
    fn voice_run_boundaries_preserve_every_caret_and_combining_mark() {
        let text = "مُرَاجَعَةٌ English 12.5ms ".repeat(20);
        let line = line_of(&text);
        let runs = split_runs(0, 0, 0, &line);
        let expected: Vec<_> = line.text.chars().collect();
        for (col, &ch) in expected.iter().enumerate() {
            let pos = position_at(0, 0, 0, &line, col, false);
            let run = runs.iter().find(|run| run.id == pos.node).unwrap();
            assert_eq!(
                run.value.chars().nth(pos.character_index),
                Some(ch),
                "column {col}"
            );
        }
        assert!(runs
            .iter()
            .all(|run| run.value.chars().count() <= RUN_CHARS + 1));
        let text: String = runs.iter().map(|run| run.value.as_str()).collect();
        assert_eq!(text, format!("{}\n", line.text));
        let other = build_tree(&one_pane("Привет 中文", (0, 0), None));
        for &id in find(&other, pane_node(0, 0)).children() {
            assert_eq!(
                find(&other, id).language(),
                None,
                "other scripts are not guessed as Arabic or English"
            );
        }
        let hebrew = build_tree(&one_pane("עברית", (0, 0), None));
        let run = find(&hebrew, pane_node(0, 0)).children()[0];
        assert_eq!(find(&hebrew, run).language(), Some("he-IL"));
    }

    #[test]
    fn caret_is_the_character_under_the_cursor_column() {
        let _lang = with_lang(Lang::Ar);
        let view = one_pane("hello مرحبا", (0, 6), None);
        let tree = build_tree(&view);
        let doc = find(&tree, pane_node(0, 0));
        let sel = doc.text_selection().expect("caret");
        assert_eq!(sel.anchor, sel.focus, "a caret is a degenerate selection");
        assert_eq!(sel.focus.character_index, 0);
        let run = find(&tree, sel.focus.node);
        assert_eq!(run.role(), Role::TextRun);
        let ch = run
            .value()
            .unwrap()
            .chars()
            .nth(sel.focus.character_index)
            .unwrap();
        assert_eq!(ch, 'م');

        // A wide glyph covers two columns. The caret on the spacer column
        // is still that one character, not the next.
        let wide = LogicalLine {
            text: "a😀b".into(),
            cols: vec![0, 1, 3],
            widths: vec![1, 2, 1],
        };
        assert_eq!(char_index_at(&wide, 1), 1);
        assert_eq!(char_index_at(&wide, 2), 1);
        assert_eq!(char_index_at(&wide, 3), 2);
        let view = View {
            panes: vec![PaneItem {
                index: 0,
                name: pane_name(0, 1),
                text: PaneText {
                    lines: vec![wide],
                    cursor: Some((0, 2)),
                    selection: None,
                },
                caret_bounds: None,
            }],
            ..one_pane("x", (0, 0), None)
        };
        let tree = build_tree(&view);
        let sel = find(&tree, pane_node(0, 0)).text_selection().unwrap();
        assert_eq!(sel.focus.character_index, 1);
        assert_eq!(
            find(&tree, sel.focus.node).value().unwrap().chars().nth(1),
            Some('😀')
        );
    }

    #[test]
    fn selection_range_covers_the_chosen_cells() {
        let _lang = with_lang(Lang::Ar);
        let view = one_pane("hello مرحبا", (0, 10), Some(((0, 6), (0, 10))));
        let tree = build_tree(&view);
        let sel = find(&tree, pane_node(0, 0)).text_selection().unwrap();
        assert_eq!(sel.anchor.character_index, 0);
        assert_eq!(
            sel.focus.character_index, 5,
            "UIA range ends after the last selected cell"
        );
        assert_eq!(sel.anchor.node, sel.focus.node);
        let value = find(&tree, sel.anchor.node).value().unwrap();
        let chosen: String = value
            .chars()
            .skip(sel.anchor.character_index)
            .take(sel.focus.character_index - sel.anchor.character_index)
            .collect();
        assert_eq!(chosen, "مرحبا");
    }

    #[test]
    fn output_announcements_coalesce_a_flood_into_one_tail() {
        let _lang = with_lang(Lang::Ar);
        let mut gate = OutputGate::default();
        let seed = gate.push(&["ready".into()], 0);
        assert!(seed.live.is_none());
        assert!(seed.refresh_document);

        for i in 0..100 {
            let mut lines = vec!["ready".into()];
            for j in 0..=i {
                lines.push(format!("compiling item {j}"));
            }
            let held = gate.push(&lines, 0);
            assert!(held.live.is_none(), "line {i} must not announce alone");
            assert!(
                !held.refresh_document,
                "the document stays put during the burst"
            );
        }
        assert_eq!(gate.flush_at_ms(), Some(GAP_MS));

        let mut lines = vec!["ready".into()];
        for j in 0..100 {
            lines.push(format!("compiling item {j}"));
        }
        let flushed = gate.push(&lines, GAP_MS);
        let live = flushed.live.expect("one announcement for the flood");
        assert!(flushed.refresh_document);
        assert!(live.contains("compiling item 99"), "{live}");
        assert!(!live.contains("compiling item 0"), "{live}");
        assert!(live.contains("92"), "{live}");
        let again = gate.push(&lines, GAP_MS);
        assert!(again.live.is_none(), "the same tail is not spoken twice");
    }

    #[test]
    fn command_finish_announces_the_exit_code_once() {
        let _lang = with_lang(Lang::Ar);
        let mut gate = OutputGate::default();
        gate.push(&["ready".into()], 0);
        for i in 0..40 {
            let mut lines = vec!["ready".into()];
            for j in 0..=i {
                lines.push(format!("line {j}"));
            }
            gate.push(&lines, 10);
        }
        gate.command_finished(Some(0), "cargo build", 20);
        let mut lines = vec!["ready".into(), "done".into()];
        lines.extend((0..40).map(|j| format!("line {j}")));
        let update = gate.push(&lines, 20);
        let live = update.live.expect("finish is one announcement");
        assert!(live.contains("اكتمل الأمر"), "{live}");
        assert!(live.contains("cargo build"), "{live}");
        assert!(live.contains("رمز الخروج 0"), "{live}");
        assert!(!live.contains("line 0"), "{live}");
        let again = gate.push(&lines, 20);
        assert!(again.live.is_none());

        gate.command_finished(Some(2), "cargo test", 30);
        let failed = gate.push(&lines, 30).live.unwrap();
        assert!(failed.contains("فشل الأمر"), "{failed}");
        assert!(failed.contains("رمز الخروج 2"), "{failed}");
    }

    /// Two commands that finish the same way produce the same sentence. The
    /// second must still change the live region's name, or UIA stays silent.
    #[test]
    fn a_repeated_finish_sentence_changes_the_live_label() {
        let _lang = with_lang(Lang::Ar);
        let mut gate = OutputGate::default();
        let lines = vec!["ready".to_string()];
        gate.push(&lines, 0);
        let mut on_screen = live_name().to_string();
        let mut labels = Vec::new();
        for t in [10, 20, 30] {
            gate.command_finished(Some(0), "cargo build", t);
            let live = gate.push(&lines, t).live.expect("each finish announces");
            on_screen = live_label(&on_screen, live);
            labels.push(on_screen.clone());
        }
        assert_ne!(labels[0], labels[1], "the repeat must re-fire");
        assert_ne!(labels[1], labels[2], "and so must the one after it");
        assert_eq!(labels[0].trim_end(), labels[1].trim_end());
        assert!(labels.iter().all(|l| !l.contains('\u{200b}')));
        // A different sentence goes through untouched.
        assert_eq!(live_label(&on_screen, "other".into()), "other");
    }

    #[test]
    fn tabs_and_panes_have_arabic_names_and_roles() {
        let _lang = with_lang(Lang::Ar);
        let view = View {
            tabs: vec![
                TabItem {
                    index: 0,
                    name: "المستندات".into(),
                    selected: true,
                },
                TabItem {
                    index: 1,
                    name: "src".into(),
                    selected: false,
                },
            ],
            active_tab: 0,
            panes: vec![
                PaneItem {
                    index: 0,
                    name: pane_name(0, 2),
                    text: PaneText {
                        lines: vec![line_of("one")],
                        cursor: Some((0, 0)),
                        selection: None,
                    },
                    caret_bounds: None,
                },
                PaneItem {
                    index: 1,
                    name: pane_name(1, 2),
                    text: PaneText {
                        lines: vec![line_of("two")],
                        cursor: Some((0, 0)),
                        selection: None,
                    },
                    caret_bounds: None,
                },
            ],
            focused_pane: 1,
            live: live_name().into(),
            side: None,
            palette: None,
            dialog: None,
        };
        let tree = build_tree(&view);
        let tabs = find(&tree, ID_TABS);
        assert_eq!(tabs.role(), Role::TabList);
        assert_eq!(tabs.label(), Some("التبويبات"));
        let first = find(&tree, tab_node(0));
        let second = find(&tree, tab_node(1));
        assert_eq!(first.role(), Role::Tab);
        assert_eq!(first.label(), Some("المستندات"));
        assert_eq!(first.is_selected(), Some(true));
        assert_eq!(second.label(), Some("src"));
        assert_eq!(second.is_selected(), None);
        let pane = find(&tree, pane_node(0, 1));
        assert_eq!(pane.role(), Role::Document);
        assert_eq!(pane.label(), Some("اللوحة 2"));
        assert!(
            !pane.supports_action(accesskit::Action::SetTextSelection),
            "ActionRequested does not handle it, so it is not advertised"
        );
        assert_eq!(find(&tree, pane_node(0, 0)).label(), Some("اللوحة 1"));
        let live = find(&tree, ID_LIVE);
        assert_eq!(live.role(), Role::Log);
        assert_eq!(live.live(), Some(Live::Polite));
        assert_eq!(live.label(), Some("المخرجات الجديدة"));

        drop(_lang);
        let _en = with_lang(Lang::En);
        let mut english = view;
        english.panes[0].name = pane_name(0, 2);
        english.panes[1].name = pane_name(1, 2);
        english.live = live_name().into();
        let tree = build_tree(&english);
        assert_eq!(find(&tree, ID_TABS).label(), Some("Tabs"));
        assert_eq!(find(&tree, pane_node(0, 0)).label(), Some("Pane 1"));
        assert_eq!(find(&tree, pane_node(0, 1)).label(), Some("Pane 2"));
    }

    #[test]
    fn focus_follows_the_active_pane() {
        let _lang = with_lang(Lang::Ar);
        let mut view = View {
            tabs: vec![
                TabItem {
                    index: 0,
                    name: "أ".into(),
                    selected: false,
                },
                TabItem {
                    index: 3,
                    name: "ب".into(),
                    selected: true,
                },
            ],
            active_tab: 3,
            panes: vec![
                PaneItem {
                    index: 0,
                    name: pane_name(0, 2),
                    text: PaneText {
                        lines: vec![line_of("left")],
                        cursor: Some((0, 0)),
                        selection: None,
                    },
                    caret_bounds: None,
                },
                PaneItem {
                    index: 1,
                    name: pane_name(1, 2),
                    text: PaneText {
                        lines: vec![line_of("right")],
                        cursor: Some((0, 1)),
                        selection: None,
                    },
                    caret_bounds: None,
                },
            ],
            focused_pane: 1,
            live: live_name().into(),
            side: None,
            palette: None,
            dialog: None,
        };
        let tree = build_tree(&view);
        assert_eq!(tree.focus, pane_node(3, 1));
        view.focused_pane = 0;
        let tree = build_tree(&view);
        assert_eq!(tree.focus, pane_node(3, 0));
        view.tabs[0].selected = true;
        view.tabs[1].selected = false;
        view.active_tab = 0;
        let tree = build_tree(&view);
        assert_eq!(tree.focus, pane_node(0, 0));
        assert_ne!(tree.focus, pane_node(3, 0));
    }

    #[test]
    fn palette_and_confirm_card_have_names_and_roles() {
        let _lang = with_lang(Lang::Ar);
        let mut view = one_pane("ready", (0, 0), None);
        view.palette = Some(PaletteItem {
            name: palette_name().into(),
            query: "تبويب".into(),
            rows: vec!["تبويب جديد".into(), "نسخ".into()],
            selected: 1,
            menu: false,
        });
        let tree = build_tree(&view);
        let palette = find(&tree, ID_PALETTE);
        assert_eq!(palette.role(), Role::Dialog);
        assert_eq!(palette.label(), Some("لوحة الأوامر"));
        assert_eq!(find(&tree, ID_PALETTE_QUERY).role(), Role::SearchInput);
        assert_eq!(find(&tree, ID_PALETTE_QUERY).label(), Some("بحث"));
        assert_eq!(find(&tree, ID_PALETTE_QUERY).value(), Some("تبويب"));
        let row = find(&tree, option_node(1));
        assert_eq!(row.role(), Role::ListBoxOption);
        assert_eq!(row.label(), Some("نسخ"));
        assert_eq!(row.is_selected(), Some(true));
        assert_eq!(tree.focus, option_node(1));

        view.palette.as_mut().unwrap().menu = true;
        view.palette.as_mut().unwrap().name = menu_name().into();
        let tree = build_tree(&view);
        assert_eq!(find(&tree, ID_PALETTE).role(), Role::Menu);
        assert_eq!(find(&tree, ID_PALETTE).label(), Some("القائمة"));
        assert_eq!(find(&tree, option_node(0)).role(), Role::MenuItem);

        view.dialog = Some(DialogItem {
            name: paste_dialog_name().into(),
            body: "ليس عند المحث".into(),
        });
        let tree = build_tree(&view);
        let dialog = find(&tree, ID_DIALOG);
        assert_eq!(dialog.role(), Role::Dialog);
        assert_eq!(dialog.label(), Some("تأكيد اللصق"));
        assert_eq!(find(&tree, ID_DIALOG_BODY).label(), Some("ليس عند المحث"));
        assert_eq!(tree.focus, ID_DIALOG);

        let close = close_pane_message("cargo build");
        assert!(close.contains("إغلاق اللوحة"), "{close}");
        assert!(close.contains("cargo build"), "{close}");
        view.dialog = Some(DialogItem {
            name: close.clone(),
            body: close.clone(),
        });
        let tree = build_tree(&view);
        assert_eq!(find(&tree, ID_DIALOG).role(), Role::Dialog);
        assert_eq!(find(&tree, ID_DIALOG).label(), Some(close.as_str()));
    }

    #[test]
    fn an_unchanged_stamp_does_not_rebuild() {
        let mut pace = TreePace::default();
        assert!(pace.consider(7, 0).publish, "the first stamp is a tree");
        for t in [1, 16, 50, 99, 500, 10_000] {
            let d = pace.consider(7, t);
            assert!(!d.publish, "t={t} changed nothing");
            assert!(d.wake_ms.is_none(), "t={t} must not schedule a rebuild");
        }
    }

    #[test]
    fn a_burst_stays_near_ten_hertz_and_publishes_the_last_state() {
        let mut pace = TreePace::default();
        let frames = 60u64;
        let mut publishes = Vec::new();
        let mut wake = None;
        for i in 0..frames {
            let now = i * 16;
            let d = pace.consider(i + 1, now);
            if d.publish {
                publishes.push((now, i + 1));
            }
            wake = d.wake_ms;
        }
        let elapsed = (frames - 1) * 16;
        let limit = 1 + elapsed / TREE_MIN_MS;
        assert!(
            publishes.len() as u64 <= limit,
            "{:?} is more than {limit} builds in {elapsed}ms",
            publishes
        );
        for pair in publishes.windows(2) {
            assert!(
                pair[1].0 - pair[0].0 >= TREE_MIN_MS,
                "builds at {} and {} are closer than {TREE_MIN_MS}ms",
                pair[0].0,
                pair[1].0
            );
        }
        let last_fp = frames;
        if publishes.last().map(|(_, fp)| *fp) != Some(last_fp) {
            let now = wake.expect("the last frame is held for a trailing build");
            assert!(now >= elapsed);
            let d = pace.consider(last_fp, now);
            assert!(d.publish, "the trailing slot must publish the last stamp");
            let prev = publishes.last().unwrap().0;
            assert!(now - prev >= TREE_MIN_MS);
            publishes.push((now, last_fp));
        }
        assert_eq!(publishes.last().map(|(_, fp)| *fp), Some(last_fp));
    }
}
