//! BDSM and SCP, from ECMA-48 and Egmont Koblinger's "BiDi in Terminal
//! Emulators" (terminal-wg).
//!
//! `alacritty_terminal` 0.26 (vte 0.15) does not act on either sequence:
//! mode 8 is an unknown SM/RM parameter, and `CSI Ps SP k` is not in its
//! CSI dispatch. A small filter pulls them out of the PTY byte stream
//! before `Processor::advance`, including when a sequence is split across
//! reads, and the parser never sees them.
//!
//! Defaults follow the recommendation, not a cold reading of ECMA-48's
//! reset-initial table: BDSM starts SET (implicit — Bayan applies UAX#9),
//! because a shell that has never heard of BDSM still needs Arabic. SCP
//! starts at default (auto paragraph direction). RIS and an alternate-screen
//! switch both return to that initial state; the recommendation's "generic
//! reset sets BDSM" is why RIS does not leave the pane in explicit mode.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::Term;

/// How far Bayan reorders a pane, mintty's `Bidi=0/1/2`.
///
/// The config key is `bidi.mode`. A pane may override it at runtime; `None`
/// on the pane means "use the config". `Full` is the default and is what
/// Bayan did before the setting existed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BidiReorder {
    /// `0` / `"off"`. Cells are drawn in storage order. An agent that
    /// already ordered Arabic is not reversed a second time. Shaping of
    /// each glyph still follows the font; only UAX#9 reordering is skipped.
    Off,
    /// `1` / `"alt_off"`. The primary screen reorders. The alternate screen
    /// does not. `?1049` is alacritty's own alt-screen bit. `?47` and
    /// `?1047` are tracked beside it, for this decision only, and the
    /// bytes the parser sees are not rewritten.
    AltOff,
    /// `2` / `"full"`. Reorder on both screens, still gated by BDSM when
    /// `honor_bdsm` is set. The default.
    #[default]
    Full,
}

impl BidiReorder {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::AltOff => "alt_off",
            Self::Full => "full",
        }
    }

    /// `"off"` / `"alt_off"` / `"full"`, or the mintty digits `"0"` / `"1"`
    /// / `"2"`. Anything else is not a mode.
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "off" | "0" => Some(Self::Off),
            "alt_off" | "1" => Some(Self::AltOff),
            "full" | "2" => Some(Self::Full),
            _ => None,
        }
    }

    /// `full → alt_off → off → full`. One press from the default reaches
    /// the mode full-screen programs that order their own text want.
    pub fn cycle(self) -> Self {
        match self {
            Self::Full => Self::AltOff,
            Self::AltOff => Self::Off,
            Self::Off => Self::Full,
        }
    }

    /// Alt-screen bit this mode should consult.
    ///
    /// `full` and `off` use only alacritty's `TermMode::ALT_SCREEN` (`?1049`).
    /// `alt_off` also honors the side tracker for `?47` and `?1047`, which
    /// do not change the parser's screen.
    pub fn effective_alt(self, term_alt: bool, tracked_alt: bool) -> bool {
        match self {
            Self::AltOff => term_alt || tracked_alt,
            Self::Off | Self::Full => term_alt,
        }
    }

    /// Whether this setting itself reorders. BDSM is applied separately,
    /// so explicit mode can still turn reordering off on top.
    pub fn reorders_on(self, alt_screen: bool) -> bool {
        match self {
            Self::Off => false,
            Self::AltOff => !alt_screen,
            Self::Full => true,
        }
    }

    /// User mode AND BDSM. `bdsm_reorders` is the flag `for_display` already
    /// computed (including the idle-prompt rule). `off` never reorders.
    /// `alt_off` never reorders while `alt_screen` is set. Otherwise BDSM
    /// wins, which is how `CSI 8 h/l` stays in force when `honor_bdsm` is on.
    pub fn allows(self, alt_screen: bool, bdsm_reorders: bool) -> bool {
        self.reorders_on(alt_screen) && bdsm_reorders
    }

    /// Corner chip. `Full` draws nothing, so a default pane looks as before.
    pub fn badge(self) -> Option<&'static str> {
        match self {
            Self::Full => None,
            Self::AltOff => Some("BiDi 1"),
            Self::Off => Some("BiDi 0"),
        }
    }

    /// Palette row, naming the mode the focused pane is in now.
    pub fn palette_label(self) -> String {
        let which = match self {
            Self::Off => crate::lang::tr("إيقاف", "off"),
            Self::AltOff => crate::lang::tr("الشاشة البديلة", "alt screen"),
            Self::Full => crate::lang::tr("كامل", "full"),
        };
        crate::lang::trf(
            "اتجاه النص: {which}",
            "BiDi mode: {which}",
            &[("which", which)],
        )
    }

    pub fn is_full(self) -> bool {
        self == Self::Full
    }
}

/// `CSI 8 h` — the terminal applies the BiDi algorithm.
/// `CSI 8 l` — the application already ordered the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BidiMode {
    /// Terminal reorders (BDSM set). The initial state.
    #[default]
    Implicit,
    /// Application reordered (BDSM reset). Bayan must not reorder this pane.
    Explicit,
}

/// SCP first parameter: the paragraph's base direction.
///
/// `CSI 1 SP k` LTR, `CSI 2 SP k` RTL, `CSI 0 SP k` / `CSI SP k` default.
/// The value sticks to the current line when the cursor is in column 0, and
/// to subsequent lines either way — SCP's scope in the recommendation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ParagraphDir {
    /// First strong character decides (SCP 0, the initial state).
    #[default]
    Default,
    /// Strong LTR base (SCP 1).
    Ltr,
    /// Strong RTL base (SCP 2).
    Rtl,
}

/// Per-pane BiDi mode. SCP additionally stamps a direction on lines.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct BidiState {
    pub mode: BidiMode,
    /// Direction that applies to lines written from now on.
    pub direction: ParagraphDir,
    /// `(absolute line, direction)` in ascending line order. A line uses
    /// the latest stamp at or before it; lines before the first stamp stay
    /// at the default.
    stamps: Vec<(u64, ParagraphDir)>,
}

const MAX_STAMPS: usize = 2048;

impl BidiState {
    /// Whether this pane's rows should be reordered.
    ///
    /// Explicit BDSM means the application already did the ordering, so
    /// Bayan must not run UAX#9 and must not apply Claude-mode restoration.
    /// `honor_bdsm` (config, default true) is the gate on that override.
    /// Set it false and Bayan's own detection keeps reordering anyway.
    pub fn reorders(&self, honor_bdsm: bool) -> bool {
        !(honor_bdsm && self.mode == BidiMode::Explicit)
    }

    pub fn direction_at(&self, abs_line: u64) -> ParagraphDir {
        // Stamps are in ascending line order. The last one at or before
        // this line wins; lines before the first stamp stay at the default.
        let i = self.stamps.partition_point(|&(line, _)| line <= abs_line);
        if i == 0 {
            ParagraphDir::Default
        } else {
            self.stamps[i - 1].1
        }
    }

    /// Explicit mode and SCP stamps affect the screen only while a command
    /// is running or the pane is on the alternate screen. Output from `cat`
    /// must not leave the prompt in explicit RTL.
    pub fn for_display(
        &self,
        honor_bdsm: bool,
        command_running: bool,
        alt_screen: bool,
    ) -> (bool, bool) {
        if command_running || alt_screen {
            (self.reorders(honor_bdsm), true)
        } else {
            (true, false)
        }
    }

    /// The reorder flag a frame should use.
    ///
    /// `mode` is the pane's effective setting (its override, or the config).
    /// `alt_screen` must be `TermMode::ALT_SCREEN` on that pane's term: the
    /// three ways in (`?1049`, `?1047`, `?47`) all set the same bit, and a
    /// program that gets there any other way is the same case. The second
    /// flag is SCP stamps, and only while this frame actually reorders.
    pub fn presentation(
        &self,
        mode: BidiReorder,
        honor_bdsm: bool,
        command_running: bool,
        alt_screen: bool,
    ) -> (bool, bool) {
        let (bdsm, stamps) = self.for_display(honor_bdsm, command_running, alt_screen);
        let reorder = mode.allows(alt_screen, bdsm);
        (reorder, stamps && reorder)
    }

    /// Record an SCP. Column 0 updates the line the cursor is on; anywhere
    /// else, the new direction starts on the next line.
    pub fn note_scp(&mut self, dir: ParagraphDir, abs_line: u64, column: usize) {
        self.direction = dir;
        let at = if column == 0 {
            abs_line
        } else {
            abs_line.saturating_add(1)
        };
        if let Some(i) = self.stamps.iter().position(|&(line, _)| line >= at) {
            self.stamps.truncate(i);
        }
        self.stamps.push((at, dir));
        if self.stamps.len() > MAX_STAMPS {
            let drop_n = self.stamps.len() - MAX_STAMPS / 2;
            self.stamps.drain(..drop_n);
        }
    }

    /// Back to the initial state: implicit mode, default direction, no stamps.
    /// The byte-stream filter is separate and is not cleared — a reset is a
    /// finished sequence, not a reason to drop a half-read CSI.
    pub fn reset(&mut self) {
        *self = BidiState::default();
    }

    /// Drop SCP stamps. A resize reflows rows, so an absolute line no longer
    /// names the text it was stamped on. The mode stays: a full-screen
    /// program does not resend BDSM just because the window changed size.
    /// `Session::resize` is the caller.
    pub fn on_resize(&mut self) {
        self.stamps.clear();
        self.direction = ParagraphDir::Default;
    }
}

/// Absolute line of the cursor, in the same units as OSC 133 command marks:
/// evicted lines + history + the cursor's screen row.
pub fn cursor_line_abs(evicted: u64, history: u64, cursor_line: i32) -> u64 {
    evicted + history + cursor_line.max(0) as u64
}

/// Absolute line of a viewport row. `display_offset` is how far the view
/// has scrolled into history; row 0 is the top of the screen.
pub fn viewport_line_abs(evicted: u64, history: u64, display_offset: u64, vrow: u64) -> u64 {
    evicted
        .saturating_add(history)
        .saturating_add(vrow)
        .saturating_sub(display_offset)
}

/// Side state for mintty `Bidi=1` (`alt_off`).
///
/// vte 0.15 only enters the alternate screen for `?1049`. `?47` and `?1047`
/// are the other two ways a full-screen program gets there. This tracker
/// records set/reset of all three so `alt_off` can stop reordering, and it
/// does not change the bytes the parser receives. A sequence split across
/// PTY reads stays open until its final byte.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct AltScreenTrack {
    on: bool,
    phase: AltPhase,
    /// CSI body after `ESC [`, before the final byte.
    body: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum AltPhase {
    #[default]
    Ground,
    Esc,
    Csi,
}

impl AltScreenTrack {
    pub fn on(&self) -> bool {
        self.on
    }

    /// No sequence is open, so a read with nothing live in it changes nothing.
    pub(crate) fn at_ground(&self) -> bool {
        self.phase == AltPhase::Ground
    }

    /// Watch one PTY read. The slice is not modified.
    pub fn observe(&mut self, bytes: &[u8]) {
        let mut i = 0;
        while i < bytes.len() {
            // Ground leaves only at an ESC, and an inert CSI returns to it.
            if self.phase == AltPhase::Ground {
                i = crate::esc::next_live(bytes, i);
                if i == bytes.len() {
                    break;
                }
            }
            self.byte(bytes[i]);
            i += 1;
        }
    }

    /// Every byte through `byte`: the reference `observe` is tested against.
    #[cfg(test)]
    fn observe_bytewise(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.byte(b);
        }
    }

    fn byte(&mut self, b: u8) {
        match self.phase {
            AltPhase::Ground => {
                if b == 0x1b {
                    self.phase = AltPhase::Esc;
                }
            }
            AltPhase::Esc => match b {
                0x1b => {}
                b'[' => {
                    self.body.clear();
                    self.phase = AltPhase::Csi;
                }
                b'c' => {
                    self.on = false;
                    self.phase = AltPhase::Ground;
                }
                0x00..=0x17 | 0x19 | 0x1c..=0x1f | 0x7f..=0xff => {}
                0x18 | 0x1a => self.phase = AltPhase::Ground,
                _ => self.phase = AltPhase::Ground,
            },
            AltPhase::Csi => {
                if b == 0x18 || b == 0x1a {
                    self.body.clear();
                    self.phase = AltPhase::Ground;
                } else if b == 0x1b {
                    self.body.clear();
                    self.phase = AltPhase::Esc;
                } else if b < 0x20 || b == 0x7f || b > 0x7e {
                    // C0 is executed, DEL and high bytes are ignored, and
                    // the CSI stays open. Same rule as the BDSM filter.
                } else if (0x40..=0x7e).contains(&b) {
                    self.finish(b);
                } else if self.body.len() < 64 {
                    self.body.push(b);
                } else {
                    self.body.clear();
                    self.phase = AltPhase::Ground;
                }
            }
        }
    }

    fn finish(&mut self, final_byte: u8) {
        let body = std::mem::take(&mut self.body);
        self.phase = AltPhase::Ground;
        if final_byte != b'h' && final_byte != b'l' {
            return;
        }
        let Some(params) = body.strip_prefix(b"?") else {
            return;
        };
        let enter = final_byte == b'h';
        for param in params.split(|b| *b == b';') {
            let head = param.split(|b| *b == b':').next().unwrap_or(param);
            if matches!(head, b"47" | b"1047" | b"1049") {
                self.on = enter;
            }
        }
    }
}

/// Absolute line of the history row drawn above viewport row 0.
pub fn peek_line_abs(evicted: u64, history: u64, display_offset: u64) -> u64 {
    viewport_line_abs(evicted, history, display_offset, 0).saturating_sub(1)
}

/// UAX#9 base-direction mark. cosmic-text chooses the paragraph level from
/// the first strong character and has no knob for it; LRM/RLM are that
/// character and occupy no columns. `None` leaves auto-detection alone,
/// which is what an unstamped line must keep doing — prepending a mark on
/// every Arabic row would change the shaped-run cache key for no reason.
pub fn base_direction_mark(dir: ParagraphDir) -> Option<char> {
    match dir {
        ParagraphDir::Ltr => Some('\u{200E}'),
        ParagraphDir::Rtl => Some('\u{200F}'),
        ParagraphDir::Default => None,
    }
}

/// What the filter found, in stream order. `Bytes` is what the VT parser
/// should see; the other variants were stripped.
#[derive(Debug, PartialEq, Eq)]
pub enum StreamItem {
    Bytes(Vec<u8>),
    Bdsm(BidiMode),
    Scp(ParagraphDir),
    /// `ESC c`. The bytes themselves are also emitted, so alacritty performs
    /// its own RIS; the caller resets BiDi state after feeding them.
    Ris,
    /// XTVERSION: a program asks which terminal this is. Not a BiDi control,
    /// but the VT parser has no name for it, and this filter already holds a
    /// CSI that two reads cut in half.
    Version,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum Phase {
    #[default]
    Ground,
    Esc,
    Csi,
    /// OSC payload, passed through. An ESC ends the OSC in vte. If that ESC
    /// is then stripped (BDSM/SCP), the bytes after it stay inside the OSC
    /// and the carry swallows them.
    Osc,
    /// ESC seen inside an OSC. `\` completes ST. Any other byte starts the
    /// sequence that ended the OSC.
    OscEsc,
}

/// Holds back a CSI (or a bare ESC) that might still turn into BDSM, SCP,
/// or RIS. OSC payload is passed through, and an ESC that ends an OSC is
/// not removed unless ST is emitted in its place. OSC 133 / OSC 7 keep the
/// carry behaviour they already have.
#[derive(Default)]
pub struct StreamFilter {
    phase: Phase,
    /// The sequence under inspection, starting at its ESC.
    held: Vec<u8>,
    /// `held` starts with an ESC that ended an OSC and has not been emitted.
    /// Dropping that ESC must emit ST first.
    osc_open: bool,
}

/// Longer than any real BDSM/SCP. Past this the bytes cannot be one of ours.
const CSI_CAP: usize = 64;

impl StreamFilter {
    /// Nothing is held, so a read with nothing live in it comes out as is.
    pub(crate) fn at_ground(&self) -> bool {
        self.phase == Phase::Ground
    }

    pub fn pull(&mut self, input: &[u8]) -> Vec<StreamItem> {
        // Most PTY reads are text and colours. Skip the state machine when we
        // are not holding a sequence and nothing here can be one of ours.
        if self.phase == Phase::Ground && crate::esc::next_live(input, 0) == input.len() {
            if input.is_empty() {
                return Vec::new();
            }
            return vec![StreamItem::Bytes(input.to_vec())];
        }
        let mut items = Vec::new();
        let mut out = Vec::with_capacity(input.len());
        let mut i = 0;
        while i < input.len() {
            if self.phase == Phase::Ground {
                // In Ground only ESC changes state, and an inert CSI comes
                // out as it went in; `step` would push those bytes to `out`
                // one at a time.
                let stop = crate::esc::next_live(input, i);
                out.extend_from_slice(&input[i..stop]);
                i = stop;
                if i == input.len() {
                    break;
                }
            }
            self.step(input[i], &mut items, &mut out);
            i += 1;
        }
        if !out.is_empty() {
            items.push(StreamItem::Bytes(out));
        }
        items
    }

    /// The loop `pull` had before the Ground fast path: every byte through
    /// `step`. Kept as the reference the fast path is tested against.
    #[cfg(test)]
    fn pull_bytewise(&mut self, input: &[u8]) -> Vec<StreamItem> {
        let mut items = Vec::new();
        let mut out = Vec::new();
        for &b in input {
            self.step(b, &mut items, &mut out);
        }
        if !out.is_empty() {
            items.push(StreamItem::Bytes(out));
        }
        items
    }

    /// Emit `held`. An ESC at the front is the one that ended an OSC, so the
    /// parser leaves the OSC on its own and no extra ST is needed.
    fn flush_held(&mut self, out: &mut Vec<u8>) {
        if self.held.first() == Some(&0x1b) {
            self.osc_open = false;
        }
        out.append(&mut self.held);
    }

    /// The ESC that ended an OSC was dropped. ST closes the parser's OSC
    /// without ringing the bell (`ESC \` is a no-op once the string ends).
    fn seal_osc(&mut self, out: &mut Vec<u8>) {
        if self.osc_open {
            out.extend_from_slice(b"\x1b\\");
            self.osc_open = false;
        }
    }

    fn emit_raw(&mut self, raw: &[u8], out: &mut Vec<u8>) {
        if raw.first() == Some(&0x1b) {
            self.osc_open = false;
        }
        out.extend_from_slice(raw);
    }

    fn step(&mut self, b: u8, items: &mut Vec<StreamItem>, out: &mut Vec<u8>) {
        let mut again = None;
        match self.phase {
            Phase::Ground => {
                if b == 0x1b {
                    self.phase = Phase::Esc;
                    self.held.clear();
                    self.held.push(b);
                } else {
                    out.push(b);
                }
            }
            Phase::Esc => {
                // vte 0.15 `advance_esc`: a second ESC is ignored and the
                // state stays Escape, so `ESC ESC c` is RIS. C0 other than
                // CAN/SUB is executed and does not leave Escape, so
                // `ESC <C0> c` is RIS too. CAN (0x18) and SUB (0x1A) cancel.
                // Bytes >= 0x80 are ignored and stay in Escape, so
                // `ESC <0x80> c` is RIS as well. DEL is ignored.
                match b {
                    0x1b => {
                        self.held.clear();
                        self.held.push(b);
                    }
                    0x00..=0x17 | 0x19 | 0x1c..=0x1f => {
                        self.seal_osc(out);
                        out.push(b);
                    }
                    0x18 | 0x1a => {
                        self.held.clear();
                        // CAN/SUB ends an OSC on its own. Dropping the ESC
                        // that moved us here still leaves the parser in
                        // Ground after this byte.
                        self.osc_open = false;
                        out.push(b);
                        self.phase = Phase::Ground;
                    }
                    0x7f..=0xff => {}
                    b'[' => {
                        self.held.push(b);
                        self.phase = Phase::Csi;
                    }
                    b']' => {
                        self.held.push(b);
                        self.flush_held(out);
                        self.phase = Phase::Osc;
                    }
                    b'c' => {
                        self.held.push(b);
                        self.flush_held(out);
                        self.phase = Phase::Ground;
                        if !out.is_empty() {
                            items.push(StreamItem::Bytes(std::mem::take(out)));
                        }
                        items.push(StreamItem::Ris);
                    }
                    _ => {
                        // ESC D, charset designation, … not ours.
                        self.held.push(b);
                        self.flush_held(out);
                        self.phase = Phase::Ground;
                    }
                }
            }
            Phase::Osc => match b {
                0x07 => {
                    out.push(b);
                    self.phase = Phase::Ground;
                }
                0x18 | 0x1a => {
                    out.push(b);
                    self.phase = Phase::Ground;
                }
                // vte ignores these inside an OSC string.
                0x00..=0x06 | 0x08..=0x17 | 0x19 | 0x1c..=0x1f => {}
                0x1b => self.phase = Phase::OscEsc,
                _ => out.push(b),
            },
            Phase::OscEsc => {
                if b == b'\\' {
                    out.push(0x1b);
                    out.push(b'\\');
                    self.phase = Phase::Ground;
                } else {
                    self.osc_open = true;
                    self.held.clear();
                    self.held.push(0x1b);
                    self.phase = Phase::Esc;
                    again = Some(b);
                }
            }
            Phase::Csi => {
                // CAN/SUB cancel the sequence. A fresh ESC aborts it and
                // starts a new one. Either way the parser, not us, decides
                // what the aborted bytes mean.
                if b == 0x18 || b == 0x1a {
                    self.held.push(b);
                    self.flush_held(out);
                    self.phase = Phase::Ground;
                } else if b == 0x1b {
                    self.flush_held(out);
                    self.held.push(b);
                    self.phase = Phase::Esc;
                } else if b < 0x20 {
                    // vte executes other C0 and stays in CSI. DEL and bytes
                    // above 0x7E are ignored and do not leave the sequence, so
                    // `CSI ?1049 <C0> h` is still an alt-screen toggle. The C0
                    // is emitted before the CSI bytes; vte runs it, then the CSI.
                    // If the CSI's ESC ended an OSC, close that OSC first so
                    // the C0 is not ignored as OSC payload.
                    self.seal_osc(out);
                    out.push(b);
                } else if b == 0x7f || b > 0x7e {
                    // ignored
                } else {
                    self.held.push(b);
                    if self.held.len() > CSI_CAP {
                        self.flush_held(out);
                        self.phase = Phase::Ground;
                    } else if (0x40..=0x7e).contains(&b) {
                        self.finish_csi(b, items, out);
                    }
                }
            }
        }
        if let Some(b) = again {
            self.step(b, items, out);
        }
    }

    fn finish_csi(&mut self, final_byte: u8, items: &mut Vec<StreamItem>, out: &mut Vec<u8>) {
        let raw = std::mem::take(&mut self.held);
        self.phase = Phase::Ground;
        self.dispatch_csi(&raw, final_byte, items, out);
        // The buffer goes back: one allocation for the filter's life rather
        // than one per CSI, which SGR-heavy output pays dozens of times a line.
        self.held = raw;
        self.held.clear();
    }

    fn dispatch_csi(
        &mut self,
        raw: &[u8],
        final_byte: u8,
        items: &mut Vec<StreamItem>,
        out: &mut Vec<u8>,
    ) {
        // raw = ESC [ body final
        let body = &raw[2..raw.len() - 1];
        let inter_at = body
            .iter()
            .position(|b| (0x20..=0x2f).contains(b))
            .unwrap_or(body.len());
        let params = &body[..inter_at];
        let inter = &body[inter_at..];

        if (final_byte == b'h' || final_byte == b'l') && inter.is_empty() {
            if let Some(rest) = strip_mode_8(params) {
                // The ESC is not forwarded. If it had ended an OSC, ST has
                // to, or the rewritten CSI and the text after it stay inside
                // the string.
                self.seal_osc(out);
                if !rest.is_empty() {
                    out.push(0x1b);
                    out.push(b'[');
                    out.extend_from_slice(rest.as_bytes());
                    out.push(final_byte);
                }
                if !out.is_empty() {
                    items.push(StreamItem::Bytes(std::mem::take(out)));
                }
                let mode = if final_byte == b'h' {
                    BidiMode::Implicit
                } else {
                    BidiMode::Explicit
                };
                items.push(StreamItem::Bdsm(mode));
                return;
            }
        }

        if final_byte == b'q' && inter.is_empty() && matches!(params, b">" | b">0") {
            self.seal_osc(out);
            if !out.is_empty() {
                items.push(StreamItem::Bytes(std::mem::take(out)));
            }
            items.push(StreamItem::Version);
            return;
        }

        if final_byte == b'k' && inter == *b" " {
            match parse_scp(params) {
                Some(dir) => {
                    self.seal_osc(out);
                    if !out.is_empty() {
                        items.push(StreamItem::Bytes(std::mem::take(out)));
                    }
                    items.push(StreamItem::Scp(dir));
                }
                // A numeric parameter we don't know: still SCP-shaped, so it
                // must not fall through into the grid as text. Direction stays.
                None if scp_params_are_numeric(params) => self.seal_osc(out),
                None => self.emit_raw(raw, out),
            }
            return;
        }

        self.emit_raw(raw, out);
    }
}

/// `Some(remaining)` when parameter 8 is present. The remaining string is
/// the other modes, still in order, ready to be wrapped as `CSI <rest> h`.
/// An empty string means 8 was the only parameter — emit no CSI at all.
/// `None` means this is not a BDSM sequence (no mode 8, or not plain digits).
fn strip_mode_8(params: &[u8]) -> Option<String> {
    if params.iter().any(|b| !matches!(b, b'0'..=b'9' | b';')) {
        return None;
    }
    let s = std::str::from_utf8(params).ok()?;
    let mut found = false;
    let mut kept: Vec<&str> = Vec::new();
    for p in s.split(';') {
        let n = if p.is_empty() {
            0
        } else {
            p.parse::<u32>().ok()?
        };
        if n == 8 {
            found = true;
        } else {
            kept.push(if p.is_empty() { "0" } else { p });
        }
    }
    found.then(|| kept.join(";"))
}

fn scp_params_are_numeric(params: &[u8]) -> bool {
    params.iter().all(|b| matches!(b, b'0'..=b'9' | b';'))
}

/// First SCP parameter. `None` for a non-numeric body or a value other than
/// 0, 1, 2. Empty parameters are 0, per ECMA-48's default.
fn parse_scp(params: &[u8]) -> Option<ParagraphDir> {
    if !scp_params_are_numeric(params) {
        return None;
    }
    let s = std::str::from_utf8(params).ok()?;
    let first = s.split(';').next().unwrap_or("");
    let n = if first.is_empty() {
        0
    } else {
        first.parse::<u32>().ok()?
    };
    match n {
        0 => Some(ParagraphDir::Default),
        1 => Some(ParagraphDir::Ltr),
        2 => Some(ParagraphDir::Rtl),
        _ => None,
    }
}

/// Cursor coordinates the SCP stamp needs. Shared so the feed loop and the
/// tests use one definition.
pub fn cursor_abs<T: alacritty_terminal::event::EventListener>(
    term: &Term<T>,
    evicted: u64,
) -> (u64, usize) {
    let cur = term.grid().cursor.point;
    let abs = cursor_line_abs(evicted, term.grid().history_size() as u64, cur.line.0);
    (abs, cur.column.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Column;
    use alacritty_terminal::term::{Config, Term, TermMode};
    use alacritty_terminal::vte::ansi::Processor;

    use crate::term::{process_chunk, SessionMeta, TermSize};

    fn fresh() -> (Term<VoidListener>, Processor, SessionMeta, Vec<u8>) {
        let size = TermSize { cols: 40, rows: 8 };
        (
            Term::new(Config::default(), &size, VoidListener),
            Processor::new(),
            SessionMeta::default(),
            Vec::new(),
        )
    }

    #[test]
    fn the_peek_line_is_the_one_above_the_viewport() {
        let top = viewport_line_abs(4, 10, 2, 0);
        assert_eq!(peek_line_abs(4, 10, 2), top - 1);
        let mut state = BidiState {
            mode: BidiMode::Implicit,
            direction: ParagraphDir::Default,
            stamps: Vec::new(),
        };
        state.note_scp(ParagraphDir::Rtl, peek_line_abs(4, 10, 2), 0);
        state.note_scp(ParagraphDir::Ltr, top, 0);
        assert_eq!(
            state.direction_at(peek_line_abs(4, 10, 2)),
            ParagraphDir::Rtl
        );
        assert_eq!(state.direction_at(top), ParagraphDir::Ltr);
    }

    fn feed(
        t: &mut Term<VoidListener>,
        p: &mut Processor,
        meta: &mut SessionMeta,
        carry: &mut Vec<u8>,
        data: &[u8],
    ) {
        process_chunk(p, t, meta, carry, data);
    }

    fn cell(t: &Term<VoidListener>, col: usize) -> char {
        let line = t.grid().cursor.point.line;
        t.grid()[line][Column(col)].c
    }

    /// BDSM and SCP are recorded only while a command is running, or on the
    /// alt screen. Tests that check the sequence itself set this first.
    fn running(meta: &mut SessionMeta) {
        meta.running_cmd = "cat".into();
    }

    #[test]
    fn bdsm_scp_split_across_reads_and_mixed_with_other_csi() {
        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);

        // Split BDSM: the 'l' arrives in the next read. The letter on each
        // side is still a cell — the sequence was stripped, not printed.
        feed(&mut t, &mut p, &mut meta, &mut carry, b"A\x1b[8");
        assert_eq!(
            meta.bidi.mode,
            BidiMode::Implicit,
            "half a CSI is not a mode yet"
        );
        assert_eq!(cell(&t, 0), 'A');
        feed(&mut t, &mut p, &mut meta, &mut carry, b"lB");
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);
        assert_eq!(cell(&t, 0), 'A');
        assert_eq!(cell(&t, 1), 'B');

        // A private mode 8 is not BDSM, and a CSI with no space is not SCP.
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[?8h\x1b[1k");
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);

        // Mode 4 (insert) shares the CSI with mode 8 and must still reach
        // the parser. `CSI 4;8 h` sets insert and returns to implicit.
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[4;8h");
        assert!(t.mode().contains(TermMode::INSERT));
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        // The reverse mix clears insert and selects explicit.
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8;4l");
        assert!(!t.mode().contains(TermMode::INSERT));
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);

        // CHA (cursor to column 5) beside a split SCP. Column is 0-based.
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[5G\x1b[2 ");
        assert_eq!(t.grid().cursor.point.column.0, 4);
        assert_eq!(
            meta.bidi.direction,
            ParagraphDir::Default,
            "SCP missing its final"
        );
        feed(&mut t, &mut p, &mut meta, &mut carry, b"k");
        assert_eq!(meta.bidi.direction, ParagraphDir::Rtl);
        // An unknown SCP parameter is consumed and does not move the direction.
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[9 k");
        assert_eq!(meta.bidi.direction, ParagraphDir::Rtl);
    }

    #[test]
    fn explicit_mode_disables_reordering_for_that_pane() {
        let (_t, _p, meta, _carry) = fresh();
        assert!(meta.bidi.reorders(true), "implicit is the initial state");
        assert_eq!(base_direction_mark(ParagraphDir::Default), None);

        let mut meta = meta;
        meta.bidi_mut().mode = BidiMode::Explicit;
        assert!(
            !meta.bidi.reorders(true),
            "explicit BDSM overrides auto-detection when the flag is on"
        );
        assert!(
            meta.bidi.reorders(false),
            "bidi.honor_bdsm = false keeps Bayan's own reordering"
        );
        // A leaked explicit mode does not restyle the prompt. Stamps are
        // ignored too. While the command is still running, both apply.
        assert_eq!(meta.bidi.for_display(true, false, false), (true, false));
        assert_eq!(meta.bidi.for_display(true, true, false), (false, true));
        assert_eq!(meta.bidi.for_display(true, false, true), (false, true));

        // The same answer after a real sequence, not a hand-poked field.
        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8l");
        assert!(!meta.bidi.reorders(true));
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8h");
        assert!(meta.bidi.reorders(true));
    }

    #[test]
    fn scp_rtl_ltr_and_default() {
        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        // line 0 is written before any SCP, so it stays at the default.
        feed(
            &mut t,
            &mut p,
            &mut meta,
            &mut carry,
            b"aaa\r\n\x1b[2 kbbb\r\n\x1b[1 kccc\r\n\x1b[ kddd",
        );
        assert_eq!(meta.bidi.direction_at(0), ParagraphDir::Default);
        assert_eq!(meta.bidi.direction_at(1), ParagraphDir::Rtl);
        assert_eq!(meta.bidi.direction_at(2), ParagraphDir::Ltr);
        assert_eq!(meta.bidi.direction_at(3), ParagraphDir::Default);
        // `CSI 0 SP k` is the same default as a bare `CSI SP k`.
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\r\n\x1b[0 keee");
        assert_eq!(meta.bidi.direction_at(4), ParagraphDir::Default);
        // A later line with no new SCP inherits the stamp above it.
        assert_eq!(meta.bidi.direction_at(2), ParagraphDir::Ltr);
        assert_eq!(base_direction_mark(ParagraphDir::Rtl), Some('\u{200F}'));
        assert_eq!(base_direction_mark(ParagraphDir::Ltr), Some('\u{200E}'));

        // Mid-line SCP does not restamp the line already in progress.
        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        feed(&mut t, &mut p, &mut meta, &mut carry, b"ab\x1b[2 k");
        assert_eq!(t.grid().cursor.point.column.0, 2);
        assert_eq!(meta.bidi.direction_at(0), ParagraphDir::Default);
        assert_eq!(meta.bidi.direction_at(1), ParagraphDir::Rtl);
    }

    #[test]
    fn ris_resets_bidi_state() {
        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8l\x1b[2 kZ");
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Rtl);
        assert_eq!(cell(&t, 0), 'Z');
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1bc");
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);
        assert_eq!(meta.bidi.direction_at(0), ParagraphDir::Default);
        assert!(meta.bidi.reorders(true));
        // ESC c was passed through: the screen actually reset.
        assert_eq!(t.grid().cursor.point.line.0, 0);
        assert_eq!(t.grid().cursor.point.column.0, 0);
        assert_eq!(cell(&t, 0), ' ');
    }

    #[test]
    fn alt_screen_switch_resets_bidi_state() {
        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        // Entering the alternate screen clears a mode set on the primary.
        feed(
            &mut t,
            &mut p,
            &mut meta,
            &mut carry,
            b"\x1b[8l\x1b[2 k\x1b[?1049h",
        );
        assert!(t.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);
        assert_eq!(meta.bidi.direction_at(1), ParagraphDir::Default);
        // The command name is gone. Alt screen alone still honors BDSM,
        // until the switch back.
        meta.running_cmd.clear();
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8l\x1b[1 k");
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Ltr);
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[?1049l");
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);
    }

    /// `cat` of a file that contains `CSI 8 l` / `CSI 2 SP k` must not leave
    /// the prompt in explicit RTL. OSC 133 D and A both clear the state, and
    /// a sequence that arrives with no command running is ignored.
    #[test]
    fn osc133_a_and_d_reset_bidi_and_idle_ignores_it() {
        let (mut t, mut p, mut meta, mut carry) = fresh();
        meta.prompt_nonce = "n0nce".into();
        running(&mut meta);
        feed(
            &mut t,
            &mut p,
            &mut meta,
            &mut carry,
            b"\x1b[8l\x1b[2 k\x1b]133;D;0;n0nce\x07",
        );
        assert!(meta.running_cmd.is_empty());
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);
        assert_eq!(meta.bidi.direction_at(1), ParagraphDir::Default);
        assert_eq!(meta.bidi.for_display(true, false, false), (true, false));

        running(&mut meta);
        feed(
            &mut t,
            &mut p,
            &mut meta,
            &mut carry,
            b"\x1b[8l\x1b[2 k\x1b]133;A;n0nce\x07",
        );
        assert!(meta.running_cmd.is_empty());
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction_at(0), ParagraphDir::Default);

        // The same bytes at the prompt do nothing.
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8l\x1b[2 k");
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);
        assert!(meta.bidi.reorders(true));
    }

    /// vte stays in Escape across a second ESC and across C0 other than
    /// CAN/SUB, so both of these are RIS. CAN (0x18) cancels, and the `c`
    /// is then an ordinary character.
    #[test]
    fn esc_esc_c_and_esc_c0_c_are_ris() {
        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8l\x1b[2 k");
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b\x1bc");
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);
        assert!(meta.saw_ris);

        running(&mut meta);
        meta.saw_ris = false;
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8l\x1b[1 k");
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b\x00c");
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);
        assert!(meta.saw_ris);

        running(&mut meta);
        meta.saw_ris = false;
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8l");
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b\x18c");
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);
        assert!(!meta.saw_ris);
        assert_eq!(cell(&t, 0), 'c');
    }

    /// vte ignores bytes >= 0x80 in Escape and stays there, so `ESC 0x80 c`
    /// is RIS. The filter used to emit the high byte and return to ground,
    /// which made the `c` a printable character.
    #[test]
    fn esc_high_byte_then_c_is_ris() {
        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8l\x1b[2 k");
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b\x80c");
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);
        assert!(meta.saw_ris);
        assert_ne!(cell(&t, 0), 'c', "the c is the RIS final, not a cell");

        running(&mut meta);
        meta.saw_ris = false;
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8l");
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b\xffc");
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert!(meta.saw_ris);
    }

    /// Stripping `CSI 8 l` removes the ESC that vte uses to end an open OSC.
    /// The text after that ESC must still reach the grid, including when the
    /// ESC arrives in the next read. A BEL-terminated OSC does not print its
    /// payload either.
    #[test]
    fn bdsm_that_ends_an_osc_does_not_swallow_text() {
        let row = |t: &Term<VoidListener>| -> String {
            let line = t.grid().cursor.point.line;
            let mut s = String::new();
            for col in 0..12 {
                let ch = t.grid()[line][Column(col)].c;
                if ch == ' ' && s.is_empty() {
                    continue;
                }
                s.push(ch);
            }
            s.trim_end().to_string()
        };

        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        feed(
            &mut t,
            &mut p,
            &mut meta,
            &mut carry,
            b"\x1b]2;prefix\x1b[8lVISIBLE",
        );
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);
        assert_eq!(row(&t), "VISIBLE");

        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b]2;prefix");
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[8lVISIBLE");
        assert_eq!(meta.bidi.mode, BidiMode::Explicit);
        assert_eq!(row(&t), "VISIBLE");

        // SCP is stripped the same way.
        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        feed(
            &mut t,
            &mut p,
            &mut meta,
            &mut carry,
            b"\x1b]2;prefix\x1b[2 kVISIBLE",
        );
        assert_eq!(meta.bidi.direction, ParagraphDir::Rtl);
        assert_eq!(row(&t), "VISIBLE");

        let (mut t, mut p, mut meta, mut carry) = fresh();
        feed(
            &mut t,
            &mut p,
            &mut meta,
            &mut carry,
            b"\x1b]0;hello\x07AFTER",
        );
        assert_eq!(row(&t), "AFTER");
    }

    /// Two alt-screen sequences in one read can leave the mode bit where it
    /// started. Bidi still resets, because each CSI is seen, not the net.
    #[test]
    fn double_alt_screen_toggle_in_one_chunk_resets() {
        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        feed(
            &mut t,
            &mut p,
            &mut meta,
            &mut carry,
            b"\x1b[8l\x1b[2 k\x1b[?1049h\x1b[?1049l",
        );
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);
        assert_eq!(meta.bidi.direction_at(1), ParagraphDir::Default);

        // 47 and 1047 are the other alt sequences. alacritty ignores them
        // as unknown private modes; we still reset on the CSI itself.
        running(&mut meta);
        feed(
            &mut t,
            &mut p,
            &mut meta,
            &mut carry,
            b"\x1b[8l\x1b[2 k\x1b[?47h\x1b[?47l\x1b[?1047h\x1b[?1047l",
        );
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);
    }

    /// A colon introduces a subparameter. `?1049:0` is still mode 1049, so a
    /// start/end pair in one read resets bidi even though the mode bit ends
    /// where it started.
    #[test]
    fn colon_subparam_on_alt_screen_resets_bidi() {
        let (mut t, mut p, mut meta, mut carry) = fresh();
        running(&mut meta);
        feed(
            &mut t,
            &mut p,
            &mut meta,
            &mut carry,
            b"\x1b[8l\x1b[2 k\x1b[?1049:0h\x1b[?1049:0l",
        );
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        assert_eq!(meta.bidi.mode, BidiMode::Implicit);
        assert_eq!(meta.bidi.direction, ParagraphDir::Default);
        assert_eq!(meta.bidi.direction_at(1), ParagraphDir::Default);
    }

    /// A resize reflows rows. Stamps are dropped; the mode stays, because a
    /// full-screen program does not resend BDSM just because the window
    /// changed size. `Session::resize` is the caller.
    #[test]
    fn resize_clears_scp_stamps_and_keeps_mode() {
        let mut state = BidiState {
            mode: BidiMode::Explicit,
            direction: ParagraphDir::Default,
            stamps: Vec::new(),
        };
        state.note_scp(ParagraphDir::Rtl, 3, 0);
        state.note_scp(ParagraphDir::Ltr, 8, 0);
        assert_eq!(state.direction_at(3), ParagraphDir::Rtl);
        assert_eq!(state.direction_at(9), ParagraphDir::Ltr);
        state.on_resize();
        assert_eq!(state.mode, BidiMode::Explicit);
        assert_eq!(state.direction, ParagraphDir::Default);
        assert_eq!(state.direction_at(3), ParagraphDir::Default);
        assert_eq!(state.direction_at(9), ParagraphDir::Default);
    }

    /// Random chunks: the filter's RIS count, and the alt-screen CSIs it
    /// passes through, match a vte parser on the same bytes. BDSM and SCP
    /// are stripped; they are not RIS and not an alt-screen mode.
    #[test]
    fn filter_matches_vte_on_random_streams() {
        use alacritty_terminal::vte::{Params, Parser, Perform};

        struct Watch {
            ris: usize,
            alt: usize,
        }
        impl Perform for Watch {
            fn esc_dispatch(&mut self, intermediates: &[u8], ignore: bool, byte: u8) {
                if !ignore && intermediates.is_empty() && byte == b'c' {
                    self.ris += 1;
                }
            }
            fn csi_dispatch(
                &mut self,
                params: &Params,
                intermediates: &[u8],
                ignore: bool,
                action: char,
            ) {
                if ignore || intermediates != b"?" || !matches!(action, 'h' | 'l') {
                    return;
                }
                let hit = params
                    .iter()
                    .any(|p| matches!(p.first().copied(), Some(1049 | 47 | 1047)));
                if hit {
                    self.alt += 1;
                }
            }
        }

        let mut rng = 0xC0FFEE_u64;
        let mut next = || {
            rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            (rng >> 33) as u8
        };
        // Chosen bytes, not an empty draw. A seed that never hits ESC makes
        // the assertions `0 == 0`.
        let seeds: &[&[u8]] = &[
            b"\x1b\x1bc",
            b"\x1b\x80c",
            b"\x1b[?1049h",
            b"\x1b[?1049:0h",
            b"\x1b[?47l",
            b"\x1b[?1047h\x1b[?1047l",
        ];

        let mut saw_ris = false;
        let mut saw_alt = false;
        for case in 0..32 {
            let mut filter = StreamFilter::default();
            let mut vte_raw = Parser::new();
            let mut raw_w = Watch { ris: 0, alt: 0 };
            let mut vte_filt = Parser::new();
            let mut filt_w = Watch { ris: 0, alt: 0 };
            let mut ris_items = 0usize;
            let nchunks = 2 + (next() as usize % 3);
            for chunk_i in 0..nchunks {
                let len = next() as usize % 40;
                let mut chunk: Vec<u8> = (0..len).map(|_| next()).collect();
                if chunk_i == 0 {
                    let seed = seeds[case % seeds.len()];
                    let at = if chunk.is_empty() {
                        0
                    } else {
                        (next() as usize) % (chunk.len() + 1)
                    };
                    chunk.splice(at..at, seed.iter().copied());
                }
                vte_raw.advance(&mut raw_w, &chunk);
                for item in filter.pull(&chunk) {
                    match item {
                        StreamItem::Ris => ris_items += 1,
                        StreamItem::Bytes(b) => vte_filt.advance(&mut filt_w, &b),
                        StreamItem::Bdsm(_) | StreamItem::Scp(_) | StreamItem::Version => {}
                    }
                }
            }
            assert_eq!(ris_items, raw_w.ris, "RIS items, case {case}");
            assert_eq!(
                filt_w.ris, raw_w.ris,
                "RIS bytes passed through, case {case}"
            );
            assert_eq!(filt_w.alt, raw_w.alt, "alt-screen CSI, case {case}");
            if raw_w.ris > 0 {
                saw_ris = true;
            }
            if raw_w.alt > 0 {
                saw_alt = true;
            }
        }
        assert!(saw_ris, "seeded streams contained no RIS");
        assert!(saw_alt, "seeded streams contained no alt-screen CSI");
    }

    fn alt_for(mode: BidiReorder, t: &Term<VoidListener>, meta: &SessionMeta) -> bool {
        mode.effective_alt(t.mode().contains(TermMode::ALT_SCREEN), meta.alt_track.on())
    }

    /// `?47` and `?1047` must reach the parser unchanged. Rewriting them to
    /// `?1049` would switch the screen buffer even in `full` mode. `alt_off`
    /// still sees them via the tracker. `?1049` is the one sequence that
    /// really sets `TermMode::ALT_SCREEN`.
    #[test]
    fn full_mode_leaves_47_and_1047_bytes_unchanged() {
        for seq in ["47", "1047"] {
            let (mut t, mut p, mut meta, mut carry) = fresh();
            feed(
                &mut t,
                &mut p,
                &mut meta,
                &mut carry,
                format!("AB\x1b[?{seq}hZ").as_bytes(),
            );
            assert!(
                !t.mode().contains(TermMode::ALT_SCREEN),
                "?{seq}h must not be rewritten into ?1049"
            );
            assert_eq!(cell(&t, 0), 'A', "?{seq}: the primary screen was swapped");
            assert_eq!(cell(&t, 1), 'B');
            assert_eq!(cell(&t, 2), 'Z');
            assert!(meta.alt_track.on(), "?{seq}h is tracked for alt_off");
            let term_alt = t.mode().contains(TermMode::ALT_SCREEN);
            assert!(
                meta.bidi
                    .presentation(BidiReorder::Full, true, false, term_alt)
                    .0,
                "full keeps reordering"
            );
            let alt = alt_for(BidiReorder::AltOff, &t, &meta);
            assert!(
                !meta
                    .bidi
                    .presentation(BidiReorder::AltOff, true, false, alt)
                    .0,
                "alt_off stops while ?{seq} is set"
            );
            feed(
                &mut t,
                &mut p,
                &mut meta,
                &mut carry,
                format!("\x1b[?{seq}l").as_bytes(),
            );
            assert!(!meta.alt_track.on());
            let alt = alt_for(BidiReorder::AltOff, &t, &meta);
            assert!(
                meta.bidi
                    .presentation(BidiReorder::AltOff, true, false, alt)
                    .0,
                "?{seq}l restores reordering"
            );
        }
        let (mut t, mut p, mut meta, mut carry) = fresh();
        feed(&mut t, &mut p, &mut meta, &mut carry, b"AB\x1b[?1049hZ");
        assert!(
            t.mode().contains(TermMode::ALT_SCREEN),
            "?1049 is the sequence that actually switches screens"
        );
        assert_ne!(
            cell(&t, 0),
            'A',
            "the primary screen's A is not what ?1049 shows"
        );
    }

    /// `?1047h` split across two reads still turns alt_off off, and the
    /// reset turns it back on. The term bit stays clear: the bytes were
    /// not promoted to `?1049`.
    #[test]
    fn alt_off_detects_1047_split_across_reads() {
        let (mut t, mut p, mut meta, mut carry) = fresh();
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[?104");
        assert!(!meta.alt_track.on(), "half a CSI is not alt screen yet");
        assert!(!t.mode().contains(TermMode::ALT_SCREEN));
        feed(&mut t, &mut p, &mut meta, &mut carry, b"7h");
        assert!(meta.alt_track.on(), "the final byte closes the split CSI");
        assert!(
            !t.mode().contains(TermMode::ALT_SCREEN),
            "the parser must still see ?1047, not ?1049"
        );
        let alt = alt_for(BidiReorder::AltOff, &t, &meta);
        assert!(
            !meta
                .bidi
                .presentation(BidiReorder::AltOff, true, false, alt)
                .0
        );
        assert!(
            meta.bidi
                .presentation(
                    BidiReorder::Full,
                    true,
                    false,
                    t.mode().contains(TermMode::ALT_SCREEN)
                )
                .0
        );
        feed(&mut t, &mut p, &mut meta, &mut carry, b"\x1b[?1047l");
        assert!(!meta.alt_track.on());
        let alt = alt_for(BidiReorder::AltOff, &t, &meta);
        assert!(
            meta.bidi
                .presentation(BidiReorder::AltOff, true, false, alt)
                .0,
            "reset restores bidi"
        );
    }

    /// BDSM still sits on top of a mode that would reorder. `off` does not
    /// come back on because the application sent `CSI 8 h`.
    #[test]
    fn bidi_mode_keeps_bdsm_and_does_not_reorder_when_off() {
        let state = BidiState::default();
        assert_eq!(
            state.presentation(BidiReorder::Full, true, false, false),
            (true, false),
            "idle full still reorders"
        );
        let mut explicit = state.clone();
        explicit.mode = BidiMode::Explicit;
        assert_eq!(
            explicit.presentation(BidiReorder::Full, true, true, false),
            (false, false),
            "explicit BDSM while a command runs still wins under full"
        );
        assert!(
            explicit
                .presentation(BidiReorder::Full, false, true, false)
                .0,
            "honor_bdsm = false keeps reordering"
        );
        assert!(
            !state.presentation(BidiReorder::Off, true, false, false).0,
            "off does not reorder at the prompt"
        );
        assert!(
            !state.presentation(BidiReorder::Off, true, true, true).0,
            "off does not reorder because BDSM is implicit"
        );
        assert_eq!(BidiReorder::Full.cycle(), BidiReorder::AltOff);
        assert_eq!(BidiReorder::AltOff.cycle(), BidiReorder::Off);
        assert_eq!(BidiReorder::Off.cycle(), BidiReorder::Full);
    }

    /// The toggle is stored on the pane, not in BDSM state, so resetting
    /// BiDi on an alt-screen switch does not forget it. A second pane is
    /// untouched.
    #[test]
    fn bidi_toggle_is_per_pane() {
        let cfg = BidiReorder::Full;
        let mut a = SessionMeta::default();
        let b = SessionMeta::default();
        assert_eq!(a.bidi_reorder.unwrap_or(cfg), BidiReorder::Full);
        a.bidi_reorder = Some(a.bidi_reorder.unwrap_or(cfg).cycle());
        assert_eq!(a.bidi_reorder, Some(BidiReorder::AltOff));
        assert_eq!(b.bidi_reorder.unwrap_or(cfg), BidiReorder::Full);
        a.bidi_mut().reset();
        assert_eq!(
            a.bidi_reorder,
            Some(BidiReorder::AltOff),
            "a BiDi reset must not clear the pane's mode"
        );
        a.bidi_reorder = Some(a.bidi_reorder.unwrap().cycle());
        assert_eq!(a.bidi_reorder, Some(BidiReorder::Off));
        assert!(a.bidi_reorder.unwrap().badge().is_some());
        assert!(BidiReorder::Full.badge().is_none());
    }

    /// The Ground fast path in `pull` emits exactly what the byte-at-a-time
    /// loop did, read by read, for streams dense in our sequences, OSC
    /// terminators, C0, a lone ESC and split reads.
    #[test]
    fn the_ground_fast_path_matches_the_bytewise_filter() {
        let pieces: &[&[u8]] = &[
            b"plain text ",
            "مرحبا ".as_bytes(),
            b"\x1b[8h",
            b"\x1b[8l",
            b"\x1b[2 k",
            b"\x1b[1 k",
            b"\x1b[ k",
            b"\x1bc",
            b"\x1b\x1bc",
            b"\x1b[31m",
            b"\x1b[?1049h",
            b"\x1b[?1049l",
            b"\x1b[?47",
            b"\x1b[38;5;196m",
            b"\x1b[10;20H",
            b"\x1b[2J",
            b"\x1b[K",
            b"\x1b[?u",
            b"h",
            b"1;2",
            b"\x1b]0;title\x07",
            b"\x1b]8;;https://a\x1b\\",
            b"\x1b]52;c;",
            b"\x1b",
            b"[",
            b"]",
            b"\x07",
            b"\\",
            b"\x18",
            b"\x00",
            b"\x9b",
            b" ",
        ];
        let mut rng = 0x5EED_u64;
        let mut next = move |n: usize| {
            rng = rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((rng >> 33) as usize) % n
        };
        let mut compared = 0;
        for case in 0..400 {
            let stream: Vec<u8> = (0..60)
                .flat_map(|_| pieces[next(pieces.len())].iter().copied())
                .collect();
            let (mut fast, mut slow) = (StreamFilter::default(), StreamFilter::default());
            let (mut alt, mut alt_slow) = (AltScreenTrack::default(), AltScreenTrack::default());
            let mut at = 0;
            while at < stream.len() {
                let end = (at + 1 + next(48)).min(stream.len());
                let read = &stream[at..end];
                assert_eq!(
                    fast.pull(read),
                    slow.pull_bytewise(read),
                    "case {case}, read {at}..{end} of {stream:?}"
                );
                assert_eq!(fast.phase, slow.phase, "case {case}: phase after {end}");
                assert_eq!(fast.osc_open, slow.osc_open, "case {case}: osc after {end}");
                alt.observe(read);
                alt_slow.observe_bytewise(read);
                assert_eq!(alt, alt_slow, "case {case}: alt screen after {end}");
                compared += 1;
                at = end;
            }
        }
        assert!(compared > 1000, "only {compared} reads compared");
    }
}
