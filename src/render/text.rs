//! Shaping, the cache of shaped runs, and drawing one row of the grid.

use super::*;

impl Renderer {
    /// The primary family actually in use (post-fallback) — what the
    /// settings panel displays.
    pub fn family(&self) -> &str {
        &self.family
    }

    /// Installed candidates for the settings panel's font cycler. Always
    /// contains the current family so the cycle has a starting point.
    pub fn font_choices(&self) -> Vec<String> {
        monospace_choices(self.font_system.db(), &self.family)
    }

    /// Installed families that draw Arabic, for the Arabic-font cycler.
    pub fn arabic_font_choices(&self) -> Vec<String> {
        arabic_families(self.font_system.db())
    }

    /// The Arabic font in use, or `None` for Auto.
    pub fn arabic_family(&self) -> Option<&str> {
        self.arabic_family.as_deref()
    }

    pub(super) fn turn_cache_over(&mut self) {
        self.cache_cold = std::mem::take(&mut self.cache_hot);
        self.hot_chars = 0;
    }

    /// Get-or-shape a run. Hits are the common case: a terminal repaints
    /// the same content nearly every frame, and shaping is the expensive
    /// part of the CPU renderer (the honest 80% of what wgpu would buy).
    pub(super) fn ensure_shaped(&mut self, segs: &[Seg], align_left: bool) -> RunKey {
        self.ensure_shaped_dir(segs, align_left, false)
    }

    /// `force_ltr` passes [`Direction::LeftToRight`] into cosmic-text, so
    /// `BidiInfo` gets paragraph level 0 instead of detecting it from the
    /// first strong character. Terminal rows stay on auto.
    pub(super) fn ensure_shaped_dir(
        &mut self,
        segs: &[Seg],
        align_left: bool,
        force_ltr: bool,
    ) -> RunKey {
        let key: RunKey = (
            segs.to_vec(),
            align_left,
            force_ltr,
            self.metrics.font_size.to_bits(),
            self.ui_text,
        );
        if self.cache_hot.contains_key(&key) {
            return key;
        }
        if let Some(run) = self.cache_cold.remove(&key) {
            self.hot_chars += run_chars(&key);
            self.cache_hot.insert(key.clone(), run);
            return key;
        }
        let (buffer, natw) = self.shape(segs, align_left, force_ltr, None);
        if self.cache_hot.len() >= CACHE_CAP {
            self.turn_cache_over();
        }
        self.hot_chars += run_chars(&key);
        self.cache_hot.insert(
            key.clone(),
            ShapedRun {
                buffer,
                natw,
                ink: std::collections::HashMap::new(),
            },
        );
        key
    }

    /// Shape a run and measure it. With a width in `wrap`, a run with no room
    /// for it goes on in more rows.
    pub(super) fn shape(
        &mut self,
        segs: &[Seg],
        align_left: bool,
        force_ltr: bool,
        wrap: Option<f32>,
    ) -> (Buffer, f32) {
        let ui_text = self.ui_text;
        let mono = Attrs::new().family(Family::Name(self.family.as_str()));
        let base = if ui_text {
            Attrs::new().family(Family::Name(UI_FAMILY))
        } else {
            mono.clone()
        };
        // terminal rows: Arabic runs in the chosen Arabic font, if any
        let term_arabic = self
            .arabic_family
            .as_deref()
            .or(self.auto_arabic)
            .filter(|_| !ui_text);
        let arabic_upright = self.arabic_upright && !ui_text;
        let bold_w = |family: &str| {
            if ui_text && family == UI_FAMILY {
                return UI_BOLD;
            }
            let mut known = self.bold_weights.borrow_mut();
            if let Some(&w) = known.get(family) {
                return w;
            }
            let w = drawable_weight(self.font_system.db(), family, self.bold_weight);
            known.insert(family.to_string(), w);
            w
        };
        let (db, primary) = (self.font_system.db(), self.family.as_str());
        let rich: Vec<(&str, Attrs)> = segs
            .iter()
            .flat_map(|s| {
                // 0.19 Attrs is no longer Copy — clone the base per span
                fn style<'a>(b: &Attrs<'a>, s: &Seg, bold: &dyn Fn() -> u16) -> Attrs<'a> {
                    let mut a = b.clone().color(Color::rgb(s.fg.0, s.fg.1, s.fg.2));
                    if s.style & ST_BOLD != 0 {
                        a = a.weight(Weight(bold()));
                    }
                    if s.style & ST_ITALIC != 0 {
                        a = a.style(Style::Italic);
                    }
                    a
                }
                // Window chrome: Arabic runs in the proportional UI font.
                // The terminal font's Arabic (Cascadia Code) is monospaced,
                // so every letter is stretched to a full cell — fine on the
                // grid, ugly in a menu. Other scripts get their Windows UI
                // font the same way. Terminal rows never take this path.
                let runs = if s.text.is_ascii() {
                    vec![(0..s.text.len(), None)]
                } else {
                    font_runs(&s.text, |c| match symbol_family(c) {
                        Some(f) => (!family_has(db, primary, c)).then_some(f),
                        None if s.style & ST_MONO != 0 => None,
                        None if ui_text => ui_family(c),
                        None => term_arabic
                            .or((arabic_upright && s.style & ST_ITALIC != 0).then_some(primary))
                            .filter(|_| is_arabic(c)),
                    })
                };
                runs.into_iter()
                    .map(|(r, family)| {
                        let a = match family {
                            Some(f) => {
                                let a =
                                    style(&Attrs::new().family(Family::Name(f)), s, &|| bold_w(f));
                                if arabic_upright && s.text[r.clone()].contains(is_arabic) {
                                    a.style(Style::Normal)
                                } else {
                                    a
                                }
                            }
                            None if s.style & ST_MONO != 0 => style(&mono, s, &|| bold_w(primary)),
                            None if ui_text => style(&base, s, &|| UI_BOLD),
                            None => style(&base, s, &|| bold_w(primary)),
                        };
                        (&s.text[r], a)
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let mut buffer = Buffer::new(&mut self.font_system, self.metrics);
        match wrap {
            Some(width) => {
                buffer.set_wrap(Wrap::WordOrGlyph);
                buffer.set_size(Some(width), None);
            }
            None => {
                buffer.set_wrap(Wrap::None);
                buffer.set_size(Some(1_000_000.0), Some(self.cell_h));
            }
        }
        if force_ltr {
            buffer.set_direction(Direction::LeftToRight);
        }
        let align = if align_left { Some(Align::Left) } else { None };
        buffer.set_rich_text(rich, &base, Shaping::Advanced, align);
        buffer.shape_until_scroll(&mut self.font_system, false);
        let natw = buffer
            .layout_runs()
            .map(|r| r.line_w)
            .fold(0.0_f32, f32::max);
        (buffer, natw)
    }

    /// Get-or-shape a run of the grid. See [`GridRun`].
    pub(super) fn grid_run(&mut self, segs: &[Seg], align_left: bool) -> GridKey {
        let mut key = GridKey {
            text: String::new(),
            styles: Vec::new(),
            align_left,
            size: self.metrics.font_size.to_bits(),
            ui_text: self.ui_text,
        };
        for seg in segs {
            key.text.push_str(&seg.text);
            let end = key.text.len() as u32;
            // underlines are drawn beside the text, not shaped into it
            let style = seg.style & (ST_BOLD | ST_ITALIC | ST_MONO);
            match key.styles.last_mut() {
                Some(last) if last.1 == style => last.0 = end,
                _ => key.styles.push((end, style)),
            }
        }
        if self.grid_runs.hot.contains_key(&key) {
            return key;
        }
        if let Some(run) = self.grid_runs.cold.remove(&key) {
            self.grid_runs.put(key.clone(), run);
            return key;
        }
        let mut from = 0;
        let plain: Vec<Seg> = key
            .styles
            .iter()
            .map(|&(end, style)| Seg {
                text: key.text[std::mem::replace(&mut from, end as usize)..end as usize].into(),
                fg: (0, 0, 0),
                style,
            })
            .collect();
        let (buffer, natw) = self.shape(&plain, align_left, false, None);
        let glyphs = buffer
            .layout_runs()
            .flat_map(|line| {
                line.glyphs.iter().map(move |g| {
                    let at = g.physical((0.0, 0.0), 1.0);
                    GridGlyph {
                        key: at.cache_key,
                        x: at.x,
                        y: line.line_y + at.y as f32,
                        start: g.start as u32,
                    }
                })
            })
            .collect();
        self.grid_runs.put(key.clone(), GridRun { natw, glyphs });
        key
    }

    /// [`Self::draw_run`] for a run of the grid: `fit` gives the scale for its
    /// natural width.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_grid_run(
        &mut self,
        segs: &[Seg],
        align_left: bool,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x: f32,
        y: i32,
        fit: impl Fn(f32) -> f32,
    ) {
        let key = self.grid_run(segs, align_left);
        let run = &self.grid_runs.hot[&key];
        let scale = fit(run.natw);
        let mut end = 0;
        let colours: Vec<(usize, [f32; 4])> = segs
            .iter()
            .map(|s| {
                end += s.text.len();
                (end, c4(s.fg, 255))
            })
            .collect();
        for g in &run.glyphs {
            let (fs, cache) = (&mut self.font_system, &mut self.cache);
            let Some(e) = self.atlas.entry(fs, cache, g.key) else {
                continue;
            };
            let seg = colours.partition_point(|c| c.0 <= g.start as usize);
            let color = if e.is_color {
                [1.0; 4]
            } else {
                colours[seg.min(colours.len() - 1)].1
            };
            push_quad(
                out,
                clip,
                x + (g.x as f32 + e.left as f32) * scale,
                y as f32 + g.y - e.top as f32,
                e.w as f32 * scale,
                e.h as f32,
                e.layer,
                e.u0,
                e.v0,
                e.u1,
                e.v1,
                color,
            );
        }
    }

    /// Draw what the first frame will hold into nothing: the bar and the plain
    /// letters. The first use of a font reads and shapes it, which costs more
    /// than the rest of that frame, and the thread that builds the renderer has
    /// the time while the shell starts.
    pub fn warm(&mut self, width: usize) {
        let tabs = ["admin", "bayan"].map(|title| TabInfo {
            icon: crate::icons::TERMINAL,
            title: title.into(),
            color: None,
            busy: false,
            attention: false,
            active: title == "admin",
            progress: None,
        });
        let out = &mut Vec::new();
        self.use_ui_metrics(true);
        self.draw_chrome(out, width, 1, &tabs, None, None);
        self.use_ui_metrics(false);
        let seg = [Seg::plain("PS C:\\Users\\admin> ", self.fg)];
        self.draw_run(&seg, true, out, (0, 0, i32::MAX, i32::MAX), 0.0, 0, 1.0);
    }

    /// Width of the widest of `labels`, bold as an active segment draws, plus
    /// room so the text never touches the 1px border — which High Contrast
    /// paints pure black, where a muted label would drop under 4.5:1.
    pub(super) fn segment_width(&mut self, labels: &[&str]) -> i32 {
        let mut widest = 0;
        for t in labels {
            let seg = [Seg {
                text: (*t).into(),
                fg: (0, 0, 0),
                style: ST_BOLD,
            }];
            widest = widest.max(self.ui_width(&seg));
        }
        widest + 16
    }

    /// Width of a run in the chrome's own font and size. A click asks for a
    /// panel's layout while the terminal metrics are in force, and must get
    /// the rects the panel was drawn with.
    pub(super) fn ui_width(&mut self, segs: &[Seg]) -> i32 {
        let drawing_chrome = self.ui_text;
        if !drawing_chrome {
            self.use_ui_metrics(true);
        }
        let w = self.measure(segs, true).ceil() as i32;
        if !drawing_chrome {
            self.use_ui_metrics(false);
        }
        w
    }

    /// The horizontal scale that fits a one-line sentence into `room` pixels.
    pub(super) fn squeeze(&mut self, segs: &[Seg], room: i32) -> f32 {
        let w = self.measure(segs, true);
        (room.max(1) as f32 / w.max(1.0)).min(1.0)
    }

    /// Natural width of a run (shaping it into the cache if new).
    pub(super) fn measure(&mut self, segs: &[Seg], align_left: bool) -> f32 {
        let key = self.ensure_shaped(segs, align_left);
        self.cache_hot[&key].natw
    }

    /// Shape (cached) and emit a run's glyph quads at (x, y), optionally
    /// compressed horizontally, clipped to `clip`. Returns the natural width.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_run(
        &mut self,
        segs: &[Seg],
        align_left: bool,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x: f32,
        y: i32,
        scale: f32,
    ) -> f32 {
        let key = self.ensure_shaped(segs, align_left);
        self.draw_key(key, out, clip, x, y, scale)
    }

    /// Draw an already shaped run; returns its natural width.
    pub(super) fn draw_key(
        &mut self,
        key: RunKey,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x: f32,
        y: i32,
        scale: f32,
    ) -> f32 {
        let Renderer {
            cache_hot,
            font_system,
            cache,
            atlas,
            fg,
            ..
        } = self;
        let run = &cache_hot[&key];
        push_shaped(
            out,
            font_system,
            cache,
            atlas,
            &run.buffer,
            clip,
            x,
            y,
            scale,
            *fg,
        );
        run.natw
    }

    /// Foreground, background, style bits for one cell. Shared with the
    /// mouse hit-test: both have to shape the identical run or a click
    /// resolves against a different layout than the one on screen.
    pub(super) fn cell_paint(
        &self,
        fg: AnsiColor,
        bg: AnsiColor,
        flags: Flags,
    ) -> ((u8, u8, u8), (u8, u8, u8), u8) {
        // Bold-as-bright lifts the eight normal colours (named or indexed
        // 0..=7) to their bright equivalents; true colour is left alone.
        let fg = if self.bold_as_bright && flags.intersects(Flags::BOLD) {
            brightened(fg)
        } else {
            fg
        };
        let mut fg = self.ansi_rgb(fg);
        let mut bg = self.ansi_rgb(bg);
        if flags.contains(Flags::INVERSE) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let mut style = 0u8;
        if flags.intersects(Flags::BOLD) {
            style |= ST_BOLD;
        }
        if flags.intersects(Flags::ITALIC) {
            style |= ST_ITALIC;
        }
        if flags.intersects(Flags::ALL_UNDERLINES) {
            style |= ST_UNDERLINE;
            let kind = if flags.contains(Flags::DOUBLE_UNDERLINE) {
                UL_DOUBLE
            } else if flags.contains(Flags::UNDERCURL) {
                UL_CURLY
            } else if flags.contains(Flags::DOTTED_UNDERLINE) {
                UL_DOTTED
            } else if flags.contains(Flags::DASHED_UNDERLINE) {
                UL_DASHED
            } else {
                0
            };
            style |= kind << UL_SHIFT;
        }
        if flags.intersects(Flags::STRIKEOUT) {
            style |= ST_STRIKE;
        }
        if flags.intersects(Flags::DIM) {
            fg = dim(fg);
        }
        (fg, bg, style)
    }

    /// Ink box of one cell. A cache hit does not rasterize. A miss rasterizes
    /// only the glyphs that belong to this cell (both halves of «لا»), and
    /// counts the cell in `ink_cells`.
    pub(super) fn ink_box(&mut self, key: &RunKey, b0: usize, b1: usize) -> Option<(f32, f32)> {
        if let Some(hit) = self
            .cache_hot
            .get(key)
            .and_then(|run| run.ink.get(&(b0, b1)))
        {
            return *hit;
        }
        self.ink_cells += 1;
        let cover = self.measure_cell_ink(key, b0, b1);
        if let Some(run) = self.cache_hot.get_mut(key) {
            run.ink.insert((b0, b1), cover);
        }
        cover
    }

    pub(super) fn measure_cell_ink(
        &mut self,
        key: &RunKey,
        b0: usize,
        b1: usize,
    ) -> Option<(f32, f32)> {
        let extracted: Vec<(String, Vec<cosmic_text::LayoutGlyph>)> = {
            let buffer = &self.cache_hot.get(key)?.buffer;
            buffer
                .layout_runs()
                .map(|run| (run.text.to_string(), run.glyphs.to_vec()))
                .collect()
        };
        let mut cover: Option<(f32, f32)> = None;
        for (text, glyphs) in &extracted {
            let raw: Vec<_> = glyphs
                .iter()
                .map(|glyph| crate::mouse::GlyphSpan {
                    x: glyph.x,
                    w: glyph.w,
                    start: glyph.start,
                    end: glyph.end,
                    rtl: glyph.level.is_rtl(),
                })
                .collect();
            let spans = merge_lam_alef(crate::mouse::fold_empty_letters(raw, text), text);
            let relevant: Vec<_> = spans
                .iter()
                .filter(|g| g.start < b1 && b0 < g.end)
                .copied()
                .collect();
            if relevant.is_empty() {
                continue;
            }
            let mut inks = Vec::new();
            for glyph in glyphs {
                let overlaps = relevant
                    .iter()
                    .any(|g| glyph.start < g.end && g.start < glyph.end);
                if !overlaps {
                    continue;
                }
                if let Some((x, w)) = glyph_ink(
                    &mut self.atlas,
                    &mut self.font_system,
                    &mut self.cache,
                    glyph,
                ) {
                    inks.push((glyph.start, glyph.end, x, w));
                }
            }
            let Some((x, w)) = ink_cover(&spans, &inks, text, b0, b1) else {
                continue;
            };
            cover = Some(match cover {
                Some((left, width)) => {
                    let right = (left + width).max(x + w);
                    let left = left.min(x);
                    (left, right - left)
                }
                None => (x, w),
            });
        }
        cover
    }

    /// Round both edges the way the cell quads do. Rounding the width alone
    /// leaves the block a pixel narrower than the cell. A ligature half is
    /// already ink-only, so this must not grow it back to the advance.
    pub(super) fn snap_ink_box(&self, text_x0: i32, scale: f32, x: f32, w: f32) -> (i32, i32) {
        let left = text_x0 + (x * scale).round() as i32;
        let right = text_x0 + ((x + w) * scale).round() as i32;
        (left, (right - left).max(2))
    }

    /// Measure ink for every cell of a row the last frame shaped, and store
    /// the boxes where clicks read them. Selection never sees this map.
    /// Cached per shaped line: a second click does not rasterize again.
    pub fn warm_row_ink(&mut self, pane: Rect, row: usize) {
        let pending = self.row_shape.get(&(pane, row)).is_some_and(|shape| {
            shape
                .cells
                .iter()
                .any(|(col, _, _)| !self.click_boxes.contains_key(&(pane, row, *col)))
        });
        if !pending {
            return;
        }
        let shape = self.row_shape[&(pane, row)].clone();
        for (col, b0, b1) in shape.cells {
            let Some((x, w)) = self.ink_box(&shape.key, b0, b1) else {
                continue;
            };
            let (left, iw) = self.snap_ink_box(shape.text_x0, shape.scale, x, w);
            let rtl = self
                .cell_geometry
                .get(&(pane, row, col))
                .and_then(|spans| spans.first())
                .map(|span| span.2)
                .unwrap_or(false);
            self.click_boxes.insert((pane, row, col), (left, iw, rtl));
        }
    }

    /// A row containing Arabic: shape the WHOLE line so cosmic-text applies
    /// UAX#9 BiDi (mixed directions, LTR islands). Compressed to the pane
    /// when overflowing; the cursor resolves THROUGH the shaped layout.
    ///
    /// `align_edge`: an RTL paragraph (SCP, or the first strong character)
    /// is drawn flush with the right edge of `pane_w`. TUI fields and the
    /// alternate screen pass false and keep the left origin.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_line_bidi(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x0: i32,
        y: i32,
        pane_w: i32,
        cells: &[CellInfo],
        claude: bool,
        cursor_col: Option<usize>,
        dir: ParagraphDir,
        hover: Option<(usize, usize)>,
        align_edge: bool,
    ) -> Option<(i32, i32)> {
        let shown: Vec<CellInfo>;
        let cells = if shapes_digits(self.digit_shaping, cells) {
            shown = cells.iter().map(CellInfo::with_arabic_digit).collect();
            &shown[..]
        } else {
            cells
        };
        let mut end = cells.len();
        // Spaces consumed by a soft wrap are part of the paragraph. Give
        // them painted spans so a drag crossing the break can select them.
        let keep_wrap_spaces = self
            .mapping_context
            .and_then(|key| self.whole_bidi_rows.get(&key))
            == Some(&true);
        if !keep_wrap_spaces {
            while end > 0 && cells[end - 1].c == ' ' {
                end -= 1;
            }
        }
        // While someone types right to left at the end of a left-to-right row,
        // the next letter comes left of the last one. The cursor's cell goes
        // there, among the letters, instead of over one or past the line.
        let caret = !claude && dir != ParagraphDir::Rtl && !keep_wrap_spaces && {
            let at = cells.iter().position(|c| Some(c.col) == cursor_col);
            let grows = at.is_some_and(|at| {
                let text = cells[..end].iter().rev();
                let last = text.clone().map(|c| c.c).find(|c| c.is_alphanumeric());
                let open = || direction::ends_rtl(cells[..end].iter().map(|c| c.c));
                (at == end && last.is_some_and(crate::bidi::is_rtl_script))
                    || (at == end + 1 && (last.is_some_and(crate::bidi::is_rtl_script) || open()))
            });
            if grows {
                end = at.map_or(end, |at| at + 1);
            }
            grows
        };
        let mut segs: Vec<Seg> = Vec::new();
        let mut cur_bytes: Option<(usize, usize)> = None;
        let mut cell_bytes = Vec::with_capacity(end);
        let mut nbytes = 0usize;
        // underline/strikethrough spans as BYTE ranges of the shaped text:
        // on a BiDi row the pixels come from the layout, never from columns
        let mut decos: Vec<Deco> = Vec::new();
        for ci in &cells[..end] {
            if cursor_col == Some(ci.col) {
                cur_bytes = Some((nbytes, nbytes + ci.c.len_utf8()));
            }
            let b0 = nbytes;
            nbytes += ci.text_len();
            cell_bytes.push((ci.col, b0, nbytes));
            if ci.style & (ST_UNDERLINE | ST_STRIKE) != 0 {
                match decos.last_mut() {
                    Some((_, e, st, fg, ul))
                        if *e == b0 && *st == ci.style && *fg == ci.fg && *ul == ci.ul =>
                    {
                        *e = nbytes;
                    }
                    _ => decos.push((b0, nbytes, ci.style, ci.fg, ci.ul)),
                }
            }
            match segs.last_mut() {
                Some(s) if s.fg == ci.fg && s.style == ci.style => ci.push_text(&mut s.text),
                _ => {
                    let mut s = String::new();
                    ci.push_text(&mut s);
                    segs.push(Seg {
                        text: s,
                        fg: ci.fg,
                        style: ci.style,
                    });
                }
            }
        }
        if segs.is_empty() {
            return None;
        }
        // Claude mode: the cells hold Claude's pre-reversed VISUAL order.
        // Restore logical so cosmic-text's BiDi shows it right. Per-cell
        // colors can't survive the reordering (EasyTer draws these lines in
        // the default FG too), and the cursor byte-mapping no longer holds.
        let mut dir = dir;
        if claude {
            let full: String = segs.iter().map(|s| s.text.as_str()).collect();
            let content = full.trim_end_matches(' ');
            if let Some((mut fixed, mut order)) =
                crate::bidi::restore_field_map(content, cells[0].col)
            {
                dir = restored_dir(content, &fixed);
                // Soft-wrap blanks belong after the restored words and
                // must not influence the inference of the row direction.
                let trailing = &full[content.len()..];
                fixed.push_str(trailing);
                order.extend(order.len()..order.len() + trailing.len());
                let owners: Vec<_> = cells[..end]
                    .iter()
                    .flat_map(|ci| std::iter::repeat_n(ci, 1 + ci.zw.as_ref().map_or(0, Vec::len)))
                    .collect();
                if let Some((pane, row)) = self.mapping_context {
                    let field_start = cells[0].col;
                    for (rank, &index) in order.iter().enumerate() {
                        self.restored_columns
                            .entry((pane, row, owners[index].col))
                            .or_insert((field_start, rank));
                    }
                }
                segs.clear();
                cell_bytes.clear();
                decos.clear();
                nbytes = 0;
                for (c, i) in fixed.chars().zip(order) {
                    let ci = owners[i];
                    let b0 = nbytes;
                    nbytes += c.len_utf8();
                    cell_bytes.push((ci.col, b0, nbytes));
                    if ci.style & (ST_UNDERLINE | ST_STRIKE) != 0 {
                        decos.push((b0, nbytes, ci.style, ci.fg, ci.ul));
                    }
                    match segs.last_mut() {
                        Some(s) if s.fg == ci.fg && s.style == ci.style => s.text.push(c),
                        _ => segs.push(Seg {
                            text: c.to_string(),
                            fg: ci.fg,
                            style: ci.style,
                        }),
                    }
                }
                cur_bytes = None;
            }
        }
        // same rule as bidi_plan: isolation keeps a Default paragraph's direction
        let (order, marked) = settled_dir(&segs, claude, dir);
        dir = marked;
        if let Some(map) = technical::isolate(&mut segs, (!claude).then_some(order), caret) {
            dir = order;
            for (_, start, finish) in &mut cell_bytes {
                map.range(start, finish);
            }
            for (start, finish, _, _, _) in &mut decos {
                map.range(start, finish);
            }
            if let Some((start, finish)) = &mut cur_bytes {
                map.range(start, finish);
            }
            nbytes = segs.iter().map(|seg| seg.text.len()).sum();
        }
        if let Some(mark) = base_direction_mark(dir) {
            let n = mark.len_utf8();
            segs[0].text.insert(0, mark);
            nbytes += n;
            for (_, start, finish) in &mut cell_bytes {
                *start += n;
                *finish += n;
            }
            for (start, finish, _, _, _) in &mut decos {
                *start += n;
                *finish += n;
            }
            if let Some((start, finish)) = cur_bytes.as_mut() {
                *start += n;
                *finish += n;
            }
        }
        // A base and its tashkeel occupy one terminal cell. Coalesce them
        // before highlighting, so overlays never darken the same cell twice.
        cell_bytes.sort_unstable();
        let mut merged: Vec<(usize, usize, usize)> = Vec::new();
        for (col, start, finish) in cell_bytes {
            if let Some(last) = merged.last_mut().filter(|last| last.0 == col) {
                last.1 = last.1.min(start);
                last.2 = last.2.max(finish);
            } else {
                merged.push((col, start, finish));
            }
        }
        let cell_bytes = merged;
        let background_by_col: std::collections::HashMap<_, _> = cells[..end]
            .iter()
            .filter(|c| c.bg != self.bg)
            .map(|c| (c.col, c.bg))
            .collect();
        // shape unconstrained (cached), then compress to the pane on overflow.
        // Align-left keeps glyph x near 0. An RTL paragraph is then shifted
        // so its rightmost glyph lands on the pane's right edge; the shaped
        // run itself does not change, so lam-alef and tashkeel stay put
        // relative to each other.
        let natw = self.measure(&segs, true);
        let mut scale = if natw > pane_w as f32 {
            pane_w as f32 / natw
        } else {
            1.0
        };
        let key = self.ensure_shaped(&segs, true);
        let mut mapped_cursor = None;
        let (paragraph_rtl, content_left, content_right) = {
            let buffer = &self.cache_hot[&key].buffer;
            let paragraph_rtl = buffer.layout_runs().next().is_some_and(|run| run.rtl);
            let content_right = buffer
                .layout_runs()
                .flat_map(|run| run.glyphs.iter().map(|g| g.x + g.w))
                .fold(0.0_f32, f32::max);
            (paragraph_rtl, content_left(buffer), content_right)
        };
        // Keep Claude's inverse trailing blank inside the shaped field.
        // A right-aligned paragraph already has that room on its left.
        let claude_reserve = if !align_edge
            && claude
            && paragraph_rtl
            && cells[end..].iter().any(|c| c.bg != self.bg)
        {
            self.cell_w.round() as i32
        } else {
            0
        };
        // Where the cells after the text (the cursor waiting at a prompt,
        // inverse blanks) attach: the edge of the LOGICALLY last cell, on
        // the side its direction grows toward. cosmic's past-the-end
        // `cursor_position` reads the VISUALLY last glyph instead, so on
        // `... - total` in an RTL paragraph, or `... مع العربية` in an LTR
        // one, the end cursor landed on top of a letter. Claude rows keep
        // the old anchor: their cell order is restored, not logical.
        let last_col = cells[end - 1].col;
        let run_glyphs: Vec<_> = self.cache_hot[&key]
            .buffer
            .layout_runs()
            .map(|run| run_spans(&run))
            .collect();
        let end_geom: Option<(f32, bool)> = if claude {
            self.cache_hot[&key]
                .buffer
                .layout_runs()
                .filter_map(|run| {
                    run.cursor_position(&cosmic_text::Cursor::new(0, nbytes))
                        .map(|x| (x, run.rtl))
                })
                .last()
        } else {
            cell_bytes
                .iter()
                .find(|cb| cb.0 == last_col)
                .and_then(|&(_, b0, b1)| {
                    let runs = self.cache_hot[&key].buffer.layout_runs();
                    runs.zip(&run_glyphs).find_map(|(run, glyphs)| {
                        let of_cell: Vec<_> = glyphs
                            .iter()
                            .filter(|g| g.start < b1 && b0 < g.end)
                            .copied()
                            .collect();
                        let spans = highlight_spans(&of_cell, run.text, b0, b1);
                        let lo = spans.iter().map(|s| s.0).reduce(f32::min)?;
                        let hi = spans.iter().map(|s| s.0 + s.1).reduce(f32::max)?;
                        let rtl = run
                            .glyphs
                            .iter()
                            .find(|g| g.start <= b0 && b0 < g.end)
                            .is_some_and(|g| g.level.is_rtl());
                        Some((if rtl { lo } else { hi }, rtl))
                    })
                })
        };
        // Blanks after the text are trailing neutrals: UAX#9 gives them the
        // paragraph's direction, not the last letter's, so they start from
        // the line's visual end. `C:\>مرحبا` followed by spaces grows right
        // of the whole line, not left from the Arabic's logical end into
        // the prompt. Only the cell right after the text keeps `end_geom`:
        // with no blank before it, it is the next letter's slot.
        let para_end: Option<(f32, bool)> = if claude {
            end_geom
        } else {
            let run = self.cache_hot[&key].buffer.layout_runs().next();
            run.and_then(|run| {
                let edges = run.glyphs.iter();
                if paragraph_rtl {
                    edges.map(|g| g.x).reduce(f32::min)
                } else {
                    edges.map(|g| g.x + g.w).reduce(f32::max)
                }
            })
            .map(|x| (x, paragraph_rtl))
        };
        let end_for = |trailing: bool| if trailing { para_end } else { end_geom };
        // An RTL end grows LEFT. Typing Arabic at a shell prompt
        // (`$ الامر`) leaves the cursor there, and when the row starts at
        // the pane edge it mapped outside the clip and vanished. Shift the
        // text right just enough to show it. Rows with room on the left
        // (TUI fields, Claude's `> `) keep their place: the shift is only
        // what the clip would hide.
        let text_end_col = last_col + cells[end - 1].w;
        let cursor_end = cursor_col.and_then(|col| end_for(col > text_end_col));
        // How far the end cursor hangs past the anchor, and how far left of
        // the clip that puts it when the line is drawn at `x0 + edge`.
        let deficit = |scale: f32, edge: i32| -> i32 {
            match (cursor_col, cursor_end) {
                (Some(col), Some((end_x, true))) if col >= text_end_col => {
                    let need = ((col - text_end_col + 1) as f32 * self.cell_w).round() as i32;
                    (clip.0 - (x0 + edge + (end_x * scale).round() as i32 - need)).max(0)
                }
                _ => 0,
            }
        };
        let mut edge = rtl_edge(
            align_edge,
            paragraph_rtl,
            pane_w,
            (content_left, content_right),
            scale,
        );
        let mut cursor_reserve = deficit(scale, edge);
        // The cursor grew off the left of the clip. Shrink until the flush
        // line and that cursor both fit, then measure the deficit again:
        // a shorter line sits further right, so the cursor usually comes
        // back inside without a second shove.
        if cursor_reserve > 0 {
            let reserve = claude_reserve.max(cursor_reserve);
            let drawn = edge + reserve + (content_right * scale).round() as i32;
            if drawn > pane_w {
                scale = ((pane_w - reserve).max(1) as f32 / natw).min(scale);
                edge = rtl_edge(
                    align_edge,
                    paragraph_rtl,
                    pane_w,
                    (content_left, content_right),
                    scale,
                );
                cursor_reserve = deficit(scale, edge);
            }
        }
        let reserve = claude_reserve.max(cursor_reserve);
        let text_x0 = x0 + edge + reserve;
        let mut backgrounds = Vec::new();
        // drawn letter boxes, so a cursor past the text can avoid them
        let blank_cols: Vec<usize> = cells[..end]
            .iter()
            .filter(|c| c.c == ' ')
            .map(|c| c.col)
            .collect();
        let mut letters: Vec<(i32, i32)> = Vec::new();
        let runs = self.cache_hot[&key].buffer.layout_runs();
        for (run, glyphs) in runs.zip(&run_glyphs) {
            let spans = SpanIndex::new(glyphs, run.text);
            let rtl_at = rtl_bytes(&run);
            for &(col, b0, b1) in &cell_bytes {
                let rtl = !claude && rtl_at.get(b0) == Some(&true);
                for (hx, hw) in spans.highlight(b0, b1) {
                    let left = text_x0 + (hx * scale).round() as i32;
                    let right = text_x0 + ((hx + hw) * scale).round() as i32;
                    let bounds = (left, (right - left).max(1), rtl);
                    if blank_cols.binary_search(&col).is_err() {
                        letters.push((left, right));
                    }
                    if let Some(&bg) = background_by_col.get(&col) {
                        backgrounds.push((bounds.0, bounds.1, bg));
                    }
                    if hover.is_some_and(|(start, finish)| col >= start && col < finish) {
                        let th = (self.cell_h / 14.0).max(1.0) as i32;
                        push_rect(
                            out,
                            clip,
                            left,
                            y + self.cell_h.round() as i32 - th,
                            bounds.1,
                            th,
                            c4(link_underline(self.bg), 255),
                        );
                    }
                    if let Some((pane, row)) = self.mapping_context {
                        self.cell_geometry
                            .entry((pane, row, col))
                            .or_default()
                            .push(bounds);
                    }
                    if cursor_col == Some(col) {
                        mapped_cursor = Some((bounds.0, bounds.1));
                    }
                }
            }
        }
        let x_at = |col: usize, trailing: bool| {
            end_for(trailing).map(|(x, rtl)| {
                let anchor = text_x0 + (x * scale).round() as i32;
                let (x, width) = cell_past_text(anchor, col - text_end_col, self.cell_w, rtl);
                (x, width, rtl)
            })
        };
        for ci in cells[end..].iter().filter(|ci| ci.bg != self.bg) {
            if let Some((x, width, rtl)) = x_at(ci.col, true) {
                backgrounds.push((x, width, ci.bg));
                if let Some((pane, row)) = self.mapping_context {
                    self.cell_geometry
                        .entry((pane, row, ci.col))
                        .or_default()
                        .push((x, width, rtl));
                }
            }
        }
        if let Some(col) = cursor_col.filter(|col| *col >= text_end_col) {
            if let Some((x, width, rtl)) = x_at(col, col > text_end_col) {
                mapped_cursor = Some(fit_past_end_cursor(x, width, rtl, &letters));
            }
        }
        // A single letter's block is the union of its cell and its ink, so
        // reh and seen stick out and a thin `l` or alef does not shrink into
        // a bar. Lam-alef stays an ink split. The cell past the text is
        // unchanged: on 22bc5d66 that cursor already sits at the logical end.
        //
        // Only the cursor cell is measured while painting. The other cells
        // wait for a click (`warm_row_ink`), and the box goes to `click_boxes`,
        // never to `cell_geometry`. Selection and search draw one rect per
        // span of `cell_geometry`; a second box there darkens the cell twice.
        if !claude {
            if let Some(col) = cursor_col.filter(|col| *col < text_end_col) {
                if let Some(&(_, b0, b1)) = cell_bytes.iter().find(|cell| cell.0 == col) {
                    if let Some((x, w)) = self.ink_box(&key, b0, b1) {
                        let (left, iw) = self.snap_ink_box(text_x0, scale, x, w);
                        mapped_cursor = Some((left, iw));
                        if let Some((pane, row)) = self.mapping_context {
                            let rtl = self
                                .cell_geometry
                                .get(&(pane, row, col))
                                .and_then(|spans| spans.first())
                                .map(|span| span.2)
                                .unwrap_or(false);
                            self.click_boxes.insert((pane, row, col), (left, iw, rtl));
                        }
                    }
                }
            }
            // moved, not cloned: this runs for every bidi row every frame
            if let Some((pane, row)) = self.mapping_context {
                self.row_shape.insert(
                    (pane, row),
                    RowShape {
                        key,
                        cells: cell_bytes,
                        text_x0,
                        scale,
                    },
                );
            }
        }
        // A field's letters are seldom exactly as wide as its cells, and in a
        // coloured row the pane would show through where two fields meet.
        if let (false, [first, .., last]) = (align_edge, cells) {
            let edge_of = |col: usize| (col as f32 * self.cell_w).round() as i32;
            let filled = edge_of(last.col + last.w) - edge_of(first.col) == pane_w;
            if filled && first.bg != self.bg && cells.iter().all(|c| c.bg == first.bg) {
                backgrounds = vec![(x0, pane_w, first.bg)];
            }
        }
        backgrounds.sort_unstable();
        backgrounds.dedup();
        for (left, width, bg) in backgrounds {
            push_rect(
                out,
                clip,
                left,
                y,
                width,
                self.cell_h.ceil() as i32,
                self.content_bg(bg),
            );
        }
        self.draw_run(&segs, true, out, clip, text_x0 as f32, y, scale);
        // decorations through the shaped layout: each byte span becomes the
        // (possibly several, possibly reordered) glyph rects it occupies
        if !decos.is_empty() {
            let key = self.ensure_shaped(&segs, true);
            let mut rects: Vec<PxDeco> = Vec::new();
            for run in self.cache_hot[&key].buffer.layout_runs() {
                let glyphs = run_spans(&run);
                let spans = SpanIndex::new(&glyphs, run.text);
                for &(b0, b1, style, fg, ul) in &decos {
                    for (hx, hw) in spans.highlight(b0, b1) {
                        let dx0 = text_x0 + (hx * scale).round() as i32;
                        let dx1 = text_x0 + ((hx + hw) * scale).round() as i32;
                        rects.push((dx0, dx1, style, fg, ul));
                    }
                }
            }
            for (dx0, dx1, style, fg, ul) in rects {
                let (cw, ch) = (self.cell_w, self.cell_h);
                push_deco(out, clip, dx0, dx1, y, cw, ch, (style, fg, ul));
            }
        }
        if mapped_cursor.is_some() {
            return mapped_cursor;
        }
        if let Some((b0, b1)) = cur_bytes {
            let key = self.ensure_shaped(&segs, true);
            for run in self.cache_hot[&key].buffer.layout_runs() {
                // 0.19: highlight yields per-segment rects — merge to one
                let merged = highlight_spans(&run_spans(&run), run.text, b0, b1)
                    .into_iter()
                    .fold(None, |acc, (x, w)| {
                        Some(match acc {
                            None => (x, x + w),
                            Some((lo, hi)) => (x.min(lo), (x + w).max(hi)),
                        })
                    });
                if let Some((lo, hi)) = merged {
                    return Some((
                        text_x0 + (lo * scale).round() as i32,
                        (((hi - lo) * scale).ceil() as i32).max(2),
                    ));
                }
            }
        }
        None
    }

    /// Logical grid column under a pane-local pixel, for a row that takes
    /// the bidi path: the caller asks `viewport_row_layout` for that and for
    /// `dir`. A grid row's `x / cell_w` column is already the stored cell.
    ///
    /// The shaped run is the one `draw_line_bidi` just cached, so the glyph
    /// under the pointer and the glyph on screen are the same box. Claude
    /// rows go through `restore_bidi_map` first: the display is restored
    /// logical order, the column we report is still Claude's grid column.
    #[allow(clippy::too_many_arguments)]
    pub fn logical_column_for(
        &mut self,
        cells: &[SnapCell],
        x_in_pane: f32,
        pane_w: i32,
        claude: bool,
        dir: ParagraphDir,
        grid_cols: usize,
        align_edge: bool,
    ) -> Option<usize> {
        let infos: Vec<CellInfo> = cells
            .iter()
            .map(|c| {
                let (fg, bg, style) = self.cell_paint(c.fg, c.bg, c.flags);
                CellInfo {
                    col: c.col,
                    w: c.w,
                    c: c.c,
                    zw: if c.zw.is_empty() {
                        None
                    } else {
                        Some(c.zw.clone())
                    },
                    fg,
                    bg,
                    style,
                    ul: fg,
                }
            })
            .collect();
        let plan = bidi_plan(&infos, claude, self.fg, None, dir, self.digit_shaping)?;
        let natw = self.measure(&plan.segs, true);
        let scale = if natw > pane_w as f32 {
            pane_w as f32 / natw
        } else {
            1.0
        };
        let key = self.ensure_shaped(&plan.segs, true);
        let (paragraph_rtl, content, glyphs) = {
            let buffer = &self.cache_hot[&key].buffer;
            let paragraph_rtl = buffer.layout_runs().next().is_some_and(|run| run.rtl);
            let content_right = buffer
                .layout_runs()
                .flat_map(|run| run.glyphs.iter().map(|g| g.x + g.w))
                .fold(0.0_f32, f32::max);
            let mut glyphs = Vec::new();
            for run in buffer.layout_runs() {
                glyphs.extend(run_spans(&run));
            }
            (paragraph_rtl, (content_left(buffer), content_right), glyphs)
        };
        let origin = rtl_edge(align_edge, paragraph_rtl, pane_w, content, scale) as f32;
        let mut boxes = crate::mouse::boxes_for_glyphs(&glyphs, scale, |byte| {
            crate::mouse::col_for_byte(&plan.byte_cols, byte)
        });
        for b in &mut boxes {
            b.x0 += origin;
            b.x1 += origin;
        }
        let last = grid_cols.saturating_sub(1);
        let fallback = cells.first().map(|c| c.col).unwrap_or(0).min(last);
        Some(crate::mouse::column_for_click(
            x_in_pane,
            &boxes,
            self.cell_w,
            plan.first_blank,
            last,
            fallback,
        ))
    }

    /// A row without Arabic (prompts, code, TUIs): strict grid placement.
    /// ASCII batches into runs pinned at col*cell_w; every other glyph draws
    /// per cell, compressed into its box when wider.
    pub(super) fn draw_line_grid(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x0: i32,
        y: i32,
        cells: &[CellInfo],
        hover: Option<(usize, usize)>,
    ) {
        let shown: Vec<CellInfo>;
        let cells = if shapes_digits(self.digit_shaping, cells) {
            shown = cells.iter().map(CellInfo::with_arabic_digit).collect();
            &shown[..]
        } else {
            cells
        };
        for ci in cells.iter().filter(|c| c.bg != self.bg) {
            let left = x0 + (ci.col as f32 * self.cell_w).round() as i32;
            let right = x0 + ((ci.col + ci.w) as f32 * self.cell_w).round() as i32;
            push_rect(
                out,
                clip,
                left,
                y,
                right - left,
                self.cell_h.ceil() as i32,
                self.content_bg(ci.bg),
            );
        }
        let n = cells.len();
        let mut i = 0;
        // underline/strikethrough decorations: (col_start, col_end, style, fg)
        let mut decos: Vec<Deco> = Vec::new();
        let mut note_deco = |ci: &CellInfo| {
            if ci.style & (ST_UNDERLINE | ST_STRIKE) == 0 {
                return;
            }
            match decos.last_mut() {
                Some((_, end, st, fg, ul))
                    if *end == ci.col && *st == ci.style && *fg == ci.fg && *ul == ci.ul =>
                {
                    *end = ci.col + ci.w;
                }
                _ => decos.push((ci.col, ci.col + ci.w, ci.style, ci.fg, ci.ul)),
            }
        };
        while i < n {
            let ci = &cells[i];
            // batch a contiguous ASCII run as ONE shaped buffer so the shaper
            // forms programming ligatures (-> => != >= ...). Only when
            // ligatures are enabled; otherwise every cell shapes alone below.
            if self.ligatures && ci.c.is_ascii() {
                let col0 = ci.col;
                let mut segs: Vec<Seg> = Vec::new();
                let mut expect = ci.col;
                let mut j = i;
                while j < n {
                    let cj = &cells[j];
                    if !cj.c.is_ascii() || cj.col != expect {
                        break;
                    }
                    note_deco(cj);
                    match segs.last_mut() {
                        Some(s) if s.fg == cj.fg && s.style == cj.style => {
                            cj.push_grid_text(&mut s.text)
                        }
                        _ => {
                            let mut s = String::new();
                            cj.push_grid_text(&mut s);
                            segs.push(Seg {
                                text: s,
                                fg: cj.fg,
                                style: cj.style,
                            });
                        }
                    }
                    expect = cj.col + cj.w;
                    j += 1;
                }
                // trailing blanks paint nothing (bg rects are separate)
                while let Some(s) = segs.last_mut() {
                    while s.text.ends_with(' ') {
                        s.text.pop();
                    }
                    if s.text.is_empty() {
                        segs.pop();
                    } else {
                        break;
                    }
                }
                if !segs.is_empty() {
                    self.draw_grid_run(
                        &segs,
                        false,
                        out,
                        clip,
                        x0 as f32 + col0 as f32 * self.cell_w,
                        y,
                        |_| 1.0,
                    );
                }
                i = j;
            } else {
                // one cell, shaped alone: no adjacent context for the shaper
                // to ligate (ligatures off), and exotic glyphs (icons, box
                // drawing, CJK) get pinned to their box, compressed if wider
                note_deco(ci);
                // to the same pixels as the cell's background
                let left = x0 + (ci.col as f32 * self.cell_w).round() as i32;
                let right = x0 + ((ci.col + ci.w) as f32 * self.cell_w).round() as i32;
                let (w, h) = ((right - left).max(0) as u32, self.row_px);
                let thin = crate::boxdraw::light(self.cell_w);
                let drawn = (crate::boxdraw::covers(ci.c) && ci.zw.is_none())
                    .then(|| self.atlas.drawn(ci.c, w, h, thin))
                    .flatten();
                // a cell too large for a drawn shape takes the font's
                if let Some(e) = drawn {
                    push_quad(
                        out,
                        clip,
                        left as f32,
                        y as f32,
                        w as f32,
                        h as f32,
                        e.layer,
                        e.u0,
                        e.v0,
                        e.u1,
                        e.v1,
                        c4(ci.fg, 255),
                    );
                } else if ci.c != ' ' {
                    let mut s = String::new();
                    ci.push_grid_text(&mut s);
                    // A lone Arabic letter is an RTL paragraph. Shaped with
                    // no alignment it sits at the far end of the 1_000_000 px
                    // buffer and the clip throws it away, so `bidi.mode = off`
                    // (and explicit BDSM, which also takes this path) drew
                    // nothing. Pin it to the cell: storage order, left to
                    // right, no reordering across cells. LTR glyphs already
                    // start at 0 either way and keep the old alignment.
                    let align_left = s.chars().any(is_rtl);
                    let seg = [Seg {
                        text: s,
                        fg: ci.fg,
                        style: ci.style,
                    }];
                    // An icon is as wide as it is high. Prompts leave a space
                    // after one, so it may use that instead of being squeezed.
                    // Past the last column there is none: the pane ends.
                    let end = x0 as f32 + (ci.col + ci.w + 1) as f32 * self.cell_w;
                    let roomy = symbol_family(ci.c) == Some(SYMBOLS_FAMILY)
                        && end <= (clip.0 + clip.2) as f32 + 0.5
                        && cells
                            .get(i + 1)
                            .is_none_or(|next| next.c == ' ' || next.col > ci.col + ci.w);
                    let boxw = (ci.w + usize::from(roomy)) as f32 * self.cell_w;
                    self.draw_grid_run(
                        &seg,
                        align_left,
                        out,
                        clip,
                        x0 as f32 + ci.col as f32 * self.cell_w,
                        y,
                        |natw| if natw > boxw + 0.5 { boxw / natw } else { 1.0 },
                    );
                }
                i += 1;
            }
        }
        // decoration lines over the text (underline hugs the cell bottom)
        for (c0, c1, style, fg, ul) in decos {
            let dx0 = x0 + (c0 as f32 * self.cell_w).round() as i32;
            let dx1 = x0 + (c1 as f32 * self.cell_w).round() as i32;
            let (cw, ch) = (self.cell_w, self.cell_h);
            push_deco(out, clip, dx0, dx1, y, cw, ch, (style, fg, ul));
        }
        // Grid rows are column-exact, so the hover underline is too. These
        // cells can be one piece of a row, and the link stand in another.
        let ends = cells.first().zip(cells.last());
        if let Some(((h0, h1), (first, last))) = hover.zip(ends) {
            let (h0, h1) = (h0.max(first.col), h1.min(last.col + last.w));
            if h1 > h0 {
                let dx0 = x0 + (h0 as f32 * self.cell_w).round() as i32;
                let dx1 = x0 + (h1 as f32 * self.cell_w).round() as i32;
                let th = (self.cell_h / 14.0).max(1.0) as i32;
                let uy = y + self.cell_h.round() as i32 - th - 1;
                push_rect(
                    out,
                    clip,
                    dx0,
                    uy,
                    (dx1 - dx0).max(1),
                    th,
                    c4(link_underline(self.bg), 255),
                );
            }
        }
    }

    /// TUIs position separate labels and borders by terminal columns. Keep
    /// those anchors while shaping each text field (including Arabic) together.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_line_tui(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x0: i32,
        y: i32,
        cells: &[CellInfo],
        claude: bool,
        boxed: bool,
        cursor_col: Option<usize>,
        dir: ParagraphDir,
        hover: Option<(usize, usize)>,
    ) -> Option<(i32, i32)> {
        let own_bg = self.bg;
        let at = |i: usize| crate::claude_rows::FieldCell {
            col: cells[i].col,
            w: cells[i].w,
            c: cells[i].c,
            // Claude's rows are cut as `claude_rows::settle` cuts them. In any
            // other row a gap is a gap in every colour, as `in_columns` has it.
            plain: !claude || cells[i].bg == own_bg,
        };
        let split = crate::claude_rows::TuiSplit::new(cells.len(), at, claude, boxed);
        // The caret stands at its place in the text, not over the letter there.
        let logical_caret = split.logical_prompt || boxed;
        let mut i = 0;
        let mut cursor = None;
        let gutter = if claude { None } else { gutter(cells) };
        while i < cells.len() {
            let start = i;
            let (end, text) = match gutter {
                Some(end) if i < end => (end, false),
                _ => split.piece(i, cells.len(), at),
            };
            i = end;
            if !text {
                self.draw_line_grid(out, clip, x0, y, &cells[start..end], hover);
                self.note_grid_geometry(x0, &cells[start..end]);
                continue;
            }
            let field = &cells[start..i];
            if field.iter().any(|c| is_rtl(c.c)) {
                let left = (field[0].col as f32 * self.cell_w).round() as i32;
                let last = &field[field.len() - 1];
                let right = ((last.col + last.w) as f32 * self.cell_w).round() as i32;
                let field_left = (x0 + left).max(clip.0);
                let field_right = (x0 + right).min(clip.0 + clip.2);
                // Keep vertical headroom for tashkeel; only the field's
                // horizontal boundary is tighter than the enclosing pane.
                let field_clip = (
                    field_left,
                    clip.1,
                    (field_right - field_left).max(0),
                    clip.3,
                );
                let field_cursor =
                    cursor_col.filter(|col| *col >= field[0].col && *col <= last.col + last.w);
                let source_cursor = if logical_caret {
                    field_cursor
                        .and_then(|col| claude_logical_cursor_cell(field, col - field[0].col))
                        .or(field_cursor)
                } else {
                    field_cursor
                };
                let mapped = self.draw_line_bidi(
                    out,
                    field_clip,
                    x0 + left,
                    y,
                    right - left,
                    field,
                    claude,
                    source_cursor,
                    dir,
                    hover,
                    false,
                );
                cursor = mapped.or(cursor);
            } else {
                self.draw_line_grid(out, clip, x0, y, field, hover);
                self.note_grid_geometry(x0, field);
            }
        }
        cursor
    }

    /// A table row Claude laid out as one line, drawn as the row it stood
    /// for: `table` lists the cells in logical order. The drawing has columns
    /// of its own, so what a click, the selection and copy look up is filed
    /// under the grid column each cell came from.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_claude_table(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        x0: i32,
        y: i32,
        cells: &[CellInfo],
        table: &[usize],
        cursor_col: Option<usize>,
        hover: Option<(usize, usize)>,
    ) -> Option<(i32, i32)> {
        let mut col = cells[0].col;
        let mut moved = Vec::with_capacity(cells.len());
        // (drawn column, grid column)
        let mut from = Vec::with_capacity(cells.len());
        for &i in table {
            from.push((col, cells[i].col));
            moved.push(cells[i].at_col(col));
            col += cells[i].w;
        }
        let drawn = |grid: usize| from.iter().find(|m| m.1 == grid).map_or(grid, |m| m.0);
        let hover = hover.and_then(|(a, b)| {
            let cols = from.iter().filter(|m| (a..b).contains(&m.1)).map(|m| m.0);
            Some((cols.clone().min()?, cols.max()? + 1))
        });
        let cursor = self.draw_line_tui(
            out,
            clip,
            x0,
            y,
            &moved,
            false,
            false,
            cursor_col.map(drawn),
            ParagraphDir::Default,
            hover,
        );
        if let Some((pane, row)) = self.mapping_context {
            // measured in drawn columns, and per row: only letters' exact ink
            self.row_shape.remove(&(pane, row));
            let boxes: Vec<_> = from
                .iter()
                .filter_map(|m| Some((m.1, self.cell_geometry.remove(&(pane, row, m.0))?)))
                .collect();
            let clicks: Vec<_> = from
                .iter()
                .filter_map(|m| Some((m.1, self.click_boxes.remove(&(pane, row, m.0))?)))
                .collect();
            for (col, spans) in boxes {
                self.cell_geometry.insert((pane, row, col), spans);
            }
            for (col, span) in clicks {
                self.click_boxes.insert((pane, row, col), span);
            }
            let start = cells[0].col;
            for (rank, m) in from.iter().enumerate() {
                self.restored_columns
                    .entry((pane, row, m.1))
                    .or_insert((start, rank));
            }
        }
        cursor
    }

    /// Cells a field row draws on the grid record their column boxes, the
    /// way shaped fields do, so `hit_cell` answers a click on a border or a
    /// Latin field instead of leaving it to whole-line shaping.
    pub(super) fn note_grid_geometry(&mut self, x0: i32, cells: &[CellInfo]) {
        let Some((pane, row)) = self.mapping_context else {
            return;
        };
        for ci in cells {
            let left = x0 + (ci.col as f32 * self.cell_w).round() as i32;
            let right = x0 + ((ci.col + ci.w) as f32 * self.cell_w).round() as i32;
            self.cell_geometry
                .entry((pane, row, ci.col))
                .or_default()
                .push((left, right - left, false));
        }
    }

    /// One grid line, in the same cell order `display_iter` feeds a row.
    /// Test helper: production draws from the frame photograph.
    #[cfg(test)]
    pub(super) fn cells_of_line<T: alacritty_terminal::event::EventListener>(
        &self,
        term: &Term<T>,
        line: alacritty_terminal::index::Line,
    ) -> Vec<CellInfo> {
        use alacritty_terminal::index::Column;
        let row = &term.grid()[line];
        let mut cells = Vec::new();
        for col in 0..term.columns() {
            let cell = &row[Column(col)];
            if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
                continue;
            }
            let w = if cell.flags.contains(Flags::WIDE_CHAR) {
                2
            } else {
                1
            };
            let (fg, bg, style) = self.cell_paint(cell.fg, cell.bg, cell.flags);
            let ch = if cell.flags.intersects(Flags::HIDDEN) {
                ' '
            } else {
                cell.c
            };
            cells.push(CellInfo {
                col,
                w,
                c: ch,
                zw: cell.zerowidth().map(|z| z.to_vec()),
                fg,
                bg,
                style,
                ul: cell.underline_color().map_or(fg, |c| self.ansi_rgb(c)),
            });
        }
        cells
    }

    /// The frame photograph's raw cells through the same theme mapping
    /// `cells_of_line` applies: the peek row draws identically whether its
    /// cells came from a live grid or the frame.
    pub(super) fn cells_of_frame(&self, raw: &[crate::pane_frame::FrameCell]) -> Vec<CellInfo> {
        let mut cells = Vec::new();
        for fc in raw {
            let (fg, bg, style) = self.cell_paint(fc.fg, fc.bg, fc.flags);
            let ch = if fc.flags.intersects(Flags::HIDDEN) {
                ' '
            } else {
                fc.c
            };
            cells.push(CellInfo {
                col: fc.col,
                w: fc.w(),
                c: ch,
                zw: if fc.zw.is_empty() {
                    None
                } else {
                    Some(fc.zw.clone())
                },
                fg,
                bg,
                style,
                ul: fc.ul.map_or(fg, |c| self.ansi_rgb(c)),
            });
        }
        cells
    }

    /// Claude paints its editor continuations on separate terminal rows.
    /// Its prompt uses a nonbreaking separator, continuation rows have a
    /// two-cell margin, and a full-width rule closes the editor.
    pub(super) fn record_claude_draft(
        &mut self,
        pane: Rect,
        lines: &[Vec<CellInfo>],
        width: usize,
    ) {
        let Some(start) = lines.iter().rposition(|cells| {
            matches!(cells.first(), Some(c) if c.col == 0 && c.c == '❯')
                && matches!(cells.get(1), Some(c) if c.col == 1 && c.c == '\u{a0}')
        }) else {
            return;
        };
        let mut rows = lines[start..].iter();
        let prompt = rows.next().unwrap();
        let mut draft = vec![prompt];
        for row in rows {
            if row.first().is_some_and(|cell| cell.c == '─')
                && row.iter().filter(|cell| cell.c == '─').count() >= width.saturating_sub(4)
            {
                break;
            }
            if !row
                .get(..2)
                .is_some_and(|margin| margin.iter().all(|cell| cell.c == ' '))
            {
                return;
            }
            draft.push(row);
        }
        if start + draft.len() == lines.len() {
            return;
        }

        for (offset, row) in draft.iter().enumerate() {
            let content_end = row
                .iter()
                .rfind(|cell| !cell.c.is_whitespace())
                .map_or(2, |cell| cell.col + cell.w);
            let wraps_word = draft.get(offset + 1).is_some_and(|next| {
                let word: usize = next
                    .iter()
                    .filter(|cell| cell.col >= 2)
                    .take_while(|cell| !cell.c.is_whitespace())
                    .map(|cell| cell.w)
                    .sum();
                // If the next word could fit, the visual break provides no
                // evidence of wrapping. Keep that newline as written.
                content_end > 2 && content_end < width && word > 0 && content_end + 1 + word > width
            });
            self.claude_draft_rows.insert(
                (pane, start + offset),
                ClaudeDraftRow {
                    content: 2..content_end,
                    wraps_word,
                },
            );
        }
    }

    /// Paint one viewport row. `vis` is the row's place in the pane (`-1`
    /// is the history line above it); the geometry key is that row, or
    /// [`crate::scroll::PEEK_ROW`] for the line above. Shaping is the same
    /// path a fully visible row takes.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_row(
        &mut self,
        out: &mut Vec<Vertex>,
        clip: Rect,
        px: i32,
        pw: i32,
        y: i32,
        vis: i32,
        cells: &[CellInfo],
        view: &PaneView,
        alt: bool,
        cursor_vrow: i32,
        ccol: usize,
        dir: ParagraphDir,
        follow_rtl: bool,
        wraps: bool,
        rule: &[usize],
    ) -> Option<(i32, i32)> {
        if cells.is_empty() {
            return None;
        }
        let key = if vis < 0 {
            crate::scroll::PEEK_ROW
        } else {
            vis as usize
        };
        // Rows are not all the same height when the line height is a fraction.
        // What is drawn to the cell has to reach the next one exactly.
        let edge = |row: i32| (row as f32 * self.cell_h).round() as i32;
        self.row_px = (edge(vis + 1) - edge(vis)).max(1) as u32;
        self.mapping_context = Some((view.rect, key));
        let hover_key = if vis < 0 {
            crate::scroll::PEEK_ROW
        } else {
            vis as usize
        };
        let hover = if let Some(&cols) = self.flow_rows.get(&(view.rect, key)) {
            view.link_hover.and_then(|(row, a, b)| {
                let mut matching = cells
                    .iter()
                    .filter(|c| c.col / cols == row && a <= c.col % cols && c.col % cols < b)
                    .map(|c| c.col);
                let first = matching.next()?;
                Some((first, matching.next_back().unwrap_or(first) + 1))
            })
        } else {
            view.link_hover
                .and_then(|(row, a, b)| (row == hover_key).then_some((a, b)))
        };
        // Explicit BDSM: the application sent visual order (and, per the
        // recommendation, presentation forms). The grid path does not
        // run UAX#9 and does not reshape. Implicit mode keeps the
        // whole-line shaper, with SCP's base direction if one was set.
        let arabic = cells.iter().any(|ci| is_rtl(ci.c));
        let row_claude = view.claude && view.claude_from.is_none_or(|start| vis as i64 >= start);
        // A wrapped tail of an RTL paragraph (`follow_rtl`) stays on the
        // bidi path even when this row itself has no Arabic letter.
        if (arabic || follow_rtl || self.flow_rows.contains_key(&(view.rect, key))) && view.reorder
        {
            let on_row = cursor_vrow == vis;
            let col = if on_row { Some(ccol) } else { None };
            let boxed = row_claude && self.claude_draft_rows.contains_key(&(view.rect, key));
            let prose = on_row || follow_rtl || wraps;
            // Alternate-screen rows stay in their grid columns: a TUI
            // positioned the cells. The primary screen's prose aligns
            // an RTL paragraph to the pane's right edge, but an inline
            // TUI that draws boxes there takes the same field path.
            if let Some(table) = row_claude.then(|| claude_table(cells, rule)).flatten() {
                self.draw_claude_table(out, clip, px, y, cells, &table, col, hover)
            } else if boxed
                || gutter(cells).is_some() && !row_claude
                || tui_path(row_claude, alt, prose, cells)
            {
                // A cell of a box is a paragraph of its own. The direction
                // of the row is that of its first cell; only one the
                // program asked for holds for them all.
                let dir = if row_claude {
                    dir
                } else if vis < 0 {
                    view.peek_dir
                } else {
                    view.line_dir.get(vis as usize).copied().unwrap_or_default()
                };
                self.draw_line_tui(out, clip, px, y, cells, row_claude, boxed, col, dir, hover)
            } else {
                self.whole_bidi_rows.insert((view.rect, key), wraps);
                self.draw_line_bidi(
                    out, clip, px, y, pw, cells, row_claude, col, dir, hover, !alt,
                )
            }
        } else {
            self.draw_line_grid(out, clip, px, y, cells, hover);
            None
        }
    }
}
