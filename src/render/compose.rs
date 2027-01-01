//! The compose box: its text shaped line by line, and the card around it.

use super::*;
use crate::compose::{self, Compose, Geo, Glyph, Hit, Line};

/// The lines of the box as they were last shaped. A key changes one of them,
/// and the others are taken from here.
#[derive(Default)]
pub(super) struct Shaped {
    /// The width, the size of the letters and their colour.
    key: (u32, u32, (u8, u8, u8)),
    lines: Vec<(String, Buffer, usize)>,
    pub(super) rows: Vec<Line>,
}

impl Renderer {
    fn shape_compose(&mut self, text: &str, width: f32) {
        let size = self.metrics.font_size.to_bits();
        let key = (width.to_bits(), size, self.fg);
        let mut old = std::mem::take(&mut self.compose_text);
        if old.key != key {
            old.lines.clear();
        }
        let mut lines = Vec::new();
        // the same lines stand at the start and at the end of the old ones
        let mut rest: std::collections::VecDeque<_> = old.lines.into();
        let wanted: Vec<&str> = text.split('\n').collect();
        let mut tail = Vec::new();
        let head = (rest.iter().zip(&wanted)).take_while(|(l, t)| l.0 == **t);
        let head = head.count();
        lines.extend(rest.drain(..head));
        while tail.len() < wanted.len() - head {
            let next = wanted[wanted.len() - 1 - tail.len()];
            match rest.pop_back() {
                Some(line) if line.0 == next => tail.push(line),
                _ => break,
            }
        }
        for text in &wanted[head..wanted.len() - tail.len()] {
            let seg = [Seg::plain(*text, self.fg)];
            let (buffer, _) = self.shape(&seg, false, false, Some(width));
            let count = buffer.layout_runs().count().max(1);
            lines.push((text.to_string(), buffer, count));
        }
        lines.extend(tail.into_iter().rev());
        let mut rows = Vec::new();
        for (line, (text, buffer, _)) in lines.iter().enumerate() {
            let rtl = compose::starts_rtl(text);
            let before = rows.len();
            for run in buffer.layout_runs() {
                let glyph = |g: &cosmic_text::LayoutGlyph| Glyph {
                    from: g.start,
                    to: g.end,
                    x: g.x,
                    w: g.w,
                    rtl: g.level.is_rtl(),
                };
                rows.push(Line {
                    line,
                    rtl,
                    glyphs: run.glyphs.iter().map(glyph).collect(),
                });
            }
            if rows.len() == before {
                let glyphs = Vec::new();
                rows.push(Line { line, rtl, glyphs });
            }
        }
        self.compose_text = Shaped { key, lines, rows };
    }

    pub fn compose_rows(&self) -> &[Line] {
        &self.compose_text.rows
    }

    /// Shape the text and place the box in a window `fw` by `fh`.
    pub fn lay_compose(&mut self, fw: usize, fh: usize, box_: &mut Compose) {
        let panes = box_.panes;
        let (fw, fh) = (fw as i32, fh as i32);
        let chrome = self.ui_text;
        let bar = self.tab_bar_h() as i32;
        let line = self.ui_cell_h().ceil() as i32;
        let margin = self.px(16.0);
        let pad = self.px(14.0).min(fw / 20);
        let w = self.em(820.0).min(fw - margin * 2).max(1);
        let x = (fw - w) / 2;
        let inner = self.px(10.0);
        let field_w = w - pad * 2;
        // the thumb of a long text has the margin to itself
        let text_w = (field_w - inner * 2).max(1);
        self.use_ui_metrics(false);
        let row = self.cell_h.ceil() as i32;
        let (shown, _) = self.composed(box_);
        self.shape_compose(&shown, text_w as f32);
        self.use_ui_metrics(chrome);
        let count = self.compose_text.rows.len();

        let head_h = line + self.px(22.0);
        let button_h = line + self.px(12.0);
        let foot_h = button_h + self.px(20.0);
        let room = fh - bar - margin * 2 - head_h - foot_h - inner * 2;
        let most = (room * 3 / 5 / row.max(1)).clamp(1, 12);
        let rows = (count as i32).clamp(4.min(most), most);
        let field_h = rows * row + inner * 2;
        let h = head_h + field_h + foot_h;
        let y = (fh - margin - h).max(bar);

        let side = self.px(28.0);
        let inset = (head_h - side) / 2;
        let close = (
            crate::lang::trail_x(x, w, inset, side),
            y + inset,
            side,
            side,
        );
        let mut to = [(0, 0, 0, 0); 2];
        if panes > 1 {
            let labels = compose_targets(panes);
            let part = self.segment_width(&[&labels[0], &labels[1]]) + self.px(8.0);
            let part = part.min((w - side - inset * 3) / 2).max(1);
            let end = inset * 2 + side;
            for (i, rect) in to.iter_mut().enumerate() {
                // the first choice where reading starts
                let from_end = end + (1 - i as i32) * part;
                let at = crate::lang::trail_x(x, w, from_end, part);
                *rect = (at, y + inset, part, side);
            }
        }
        let field = (x + pad, y + head_h, field_w, field_h);
        let send = Seg {
            text: compose_send().into(),
            fg: self.fg,
            style: ST_BOLD,
        };
        let send_w = self.ui_width(&[send]) + self.px(36.0);
        let send_w = send_w.min(field_w / 2).max(1);
        let foot = (x + pad, field.1 + field_h, field_w, foot_h);
        box_.geo = Geo {
            card: (x, y, w, h),
            head: (x, y, w, head_h),
            close,
            to,
            field,
            text: (field.0 + inner, field.1 + inner, text_w, rows * row),
            row,
            send: (
                crate::lang::trail_x(foot.0, foot.2, 0, send_w),
                foot.1 + (foot_h - button_h) / 2,
                send_w,
                button_h,
            ),
            foot,
        };
        let (at, _) = self.compose_caret(box_);
        box_.settle(count, at);
    }

    /// The text with what the input method is composing in its place, and
    /// where the caret is in it.
    fn composed(&self, box_: &Compose) -> (String, usize) {
        let mut text = box_.draft.text().to_string();
        let mut caret = box_.draft.caret();
        if let Some(part) = self.preedit.as_deref() {
            let part: String = part.chars().filter(|c| !c.is_control()).collect();
            text.insert_str(caret, &part);
            caret += part.len();
        }
        (text, caret)
    }

    /// The row of the caret and its place on that row.
    pub fn compose_caret(&self, box_: &Compose) -> (usize, f32) {
        let (text, caret) = self.composed(box_);
        let before = &text[..caret];
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        let line = before.matches('\n').count();
        let rows = &self.compose_text.rows;
        compose::caret_at(rows, line, caret - start, box_.geo.text.2 as f32)
    }

    pub fn draw_compose(&mut self, out: &mut Vec<Vertex>, fw: usize, fh: usize, box_: &Compose) {
        let whole: Rect = (0, 0, fw as i32, fh as i32);
        let (geo, skin) = (box_.geo, self.skin);
        self.card(out, whole, geo.card, c4(skin.card, 255));
        let (x, y, w, h) = geo.head;
        let pad = geo.field.0 - geo.card.0;
        let icon = self.em(18.0);
        let at = crate::lang::lead_x(x, w, pad, icon);
        let mark = crate::icons::RENAME;
        self.draw_icon(out, whole, (at, y, icon, h), mark, 18.0, skin.accent);
        let ends = if geo.to[1].2 > 0 {
            geo.to[0]
        } else {
            geo.close
        };
        let inset = pad + icon + self.px(10.0);
        let room = if crate::lang::rtl() {
            x + w - inset - (ends.0 + ends.2)
        } else {
            ends.0 - (x + inset)
        };
        let title = crate::keybinds::Action::Compose.label();
        let title = self.fit_title(title, skin.text, (room - self.px(10.0)).max(0) as f32);
        self.draw_label(out, whole, geo.head, inset, &title, skin.text, ST_BOLD);
        self.compose_choice(out, whole, box_);
        let r = self.px(pt::SMALL_R);
        let over = box_.hover == Some(Hit::Close);
        if over {
            self.rounded(out, whole, geo.close, r, true, c4(skin.sel, 255));
        }
        let ink = if over { skin.sel_text } else { skin.dim };
        self.draw_icon(out, whole, geo.close, crate::icons::CLOSE, pt::ICON, ink);

        let (fx, fy, fw, fh) = geo.field;
        // the keys are in this box: its edge says so
        let edge = (fx - 1, fy - 1, fw + 2, fh + 2);
        self.rounded(out, whole, edge, r + 1, true, c4(skin.accent, 255));
        self.rounded(out, whole, geo.field, r, true, c4(skin.sheet, 255));
        self.compose_field(out, box_);

        let (bx, by, bw, bh) = geo.foot;
        let keys = crate::tr(
            "Ctrl+Enter إرسال · Enter سطر جديد · Esc إخفاء",
            "Ctrl+Enter send · Enter new line · Esc hide",
        );
        let gap = self.px(14.0);
        let room = (bw - geo.send.2 - gap).max(1);
        let hx = crate::lang::lead_x(bx, bw, 0, room);
        let ty = by + (bh - self.cell_h.ceil() as i32) / 2;
        let keys = crate::lang::keys_line(keys);
        self.card_line(out, whole, (hx, ty, room), &keys, skin.dim);
        let lit = box_.hover == Some(Hit::Send);
        self.draw_button(out, whole, geo.send, compose_send(), Role::Main, lit);
    }

    /// Two buttons in one frame: this pane, or every pane.
    fn compose_choice(&mut self, out: &mut Vec<Vertex>, whole: Rect, box_: &Compose) {
        let [this, all] = box_.geo.to;
        if all.2 == 0 {
            return;
        }
        let skin = self.skin;
        let (x, w) = (this.0.min(all.0), this.2 + all.2);
        let r = self.px(pt::SMALL_R);
        let frame = (x, this.1, w, this.3);
        self.rounded(out, whole, frame, r, true, c4(skin.raise, 255));
        let labels = compose_targets(box_.panes);
        for (i, rect) in [this, all].into_iter().enumerate() {
            let on = box_.all == (i == 1);
            let over = box_.hover == Some(Hit::All(i == 1));
            let (fill, ink) = match (on, over) {
                (true, _) => (Some(skin.accent), skin.on_accent),
                (_, true) => (Some(skin.sel), skin.sel_text),
                _ => (None, skin.dim),
            };
            if let Some(fill) = fill {
                self.rounded(out, whole, rect, r, true, c4(fill, 255));
            }
            let seg = [Seg {
                text: labels[i].clone(),
                fg: ink,
                style: if on { ST_BOLD } else { 0 },
            }];
            let fit = self.squeeze(&seg, rect.2 - self.px(10.0));
            let tw = self.measure(&seg, true) * fit;
            let tx = rect.0 as f32 + (rect.2 as f32 - tw) / 2.0;
            let ty = rect.1 + (rect.3 - self.cell_h.ceil() as i32) / 2;
            self.draw_run(&seg, true, out, rect, tx, ty, fit);
        }
    }

    fn compose_field(&mut self, out: &mut Vec<Vertex>, box_: &Compose) {
        let geo = box_.geo;
        let (x, y, w, h) = geo.text;
        let skin = self.skin;
        if box_.draft.text().is_empty() && self.preedit.is_none() {
            let hint = crate::tr(
                "اكتب أمرًا أو رسالة طويلة…",
                "Write a long command or message…",
            );
            self.card_line(out, geo.field, (x, y, w), hint, skin.dim);
        }
        let (row_at, caret_x) = self.compose_caret(box_);
        let marked = box_.draft.selection().filter(|_| self.preedit.is_none());
        let fill = c4(crate::skin::mix(skin.sheet, skin.accent, 35), 255);
        let Renderer {
            compose_text,
            font_system,
            cache,
            atlas,
            fg,
            ..
        } = self;
        let top_of = |row: usize| y + (row as i32 - box_.top as i32) * geo.row;
        let in_view = |row: usize| (box_.top..box_.top + geo.fits()).contains(&row);
        if let Some((from, to)) = marked {
            let mut starts = vec![0];
            starts.extend(compose_text.lines.iter().scan(0, |at, line| {
                *at += line.0.len() + 1;
                Some(*at)
            }));
            let rows = compose_text.rows.iter().enumerate();
            for (i, row) in rows.filter(|(i, _)| in_view(*i)) {
                let start = starts[row.line];
                for g in &row.glyphs {
                    if start + g.from < to && start + g.to > from {
                        let (a, b) = (g.x.floor() as i32, (g.x + g.w).ceil() as i32);
                        push_rect(out, geo.field, x + a, top_of(i), b - a, geo.row, fill);
                    }
                }
            }
        }
        let clip = (geo.field.0, y, geo.field.2, h);
        let mut row = 0;
        for (_, buffer, count) in &compose_text.lines {
            let top = top_of(row);
            if top < y + h && top + *count as i32 * geo.row > y {
                push_shaped(
                    out,
                    font_system,
                    cache,
                    atlas,
                    buffer,
                    clip,
                    x as f32,
                    top,
                    1.0,
                    *fg,
                );
            }
            row += count;
        }
        if in_view(row_at) {
            let thick = self.px(2.0).max(1);
            let cx = x + (caret_x.round() as i32).clamp(0, w) - thick / 2;
            let caret = (cx, top_of(row_at), thick, geo.row);
            push_rect(
                out,
                geo.field,
                caret.0,
                caret.1,
                caret.2,
                caret.3,
                c4(skin.accent, 255),
            );
            self.ime_spot = Some(caret);
        }
        let hidden = self.compose_text.rows.len().saturating_sub(geo.fits());
        let at = box_.top as i32 * geo.row;
        self.page_thumb(out, geo.field, at, hidden as i32 * geo.row);
    }
}

fn compose_send() -> &'static str {
    crate::tr("إرسال", "Send")
}

fn compose_targets(panes: usize) -> [String; 2] {
    let all = crate::lang::trf(
        "كل اللوحات ({n})",
        "All panes ({n})",
        &[("n", &panes.to_string())],
    );
    [crate::tr("هذه اللوحة", "This pane").to_string(), all]
}
