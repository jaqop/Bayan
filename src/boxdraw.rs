//! Characters that are geometry, drawn to the cell instead of from a font.
//!
//! Box lines, blocks, shades, braille and the powerline shapes only work when
//! neighbouring cells meet exactly, and a font's glyph is made for that font's
//! own cell. Drawn from Cascadia Mono at 150% the joints bulged and full blocks
//! had hairlines between them, and a font without U+E0B0 fell back to whatever
//! other font claimed that private code. So these are computed for the cell's
//! exact pixels, whatever the font.
//!
//! [`mask`] is pure: a character and a cell size in, one coverage byte per
//! pixel out. The renderer keeps the result in the glyph atlas.

/// Is `c` drawn here?
pub fn covers(c: char) -> bool {
    matches!(c,
        '\u{2500}'..='\u{259f}'
        | '\u{2800}'..='\u{28ff}'
        | '\u{e0b0}'..='\u{e0bf}'
        | '\u{1fb00}'..='\u{1fb3b}')
}

/// The largest cell drawn here: a mask has to fit a page of the atlas.
const LARGEST: u32 = 1024;

/// How thick a light line is beside letters in cells `cell_w` wide. It comes
/// from the width the font asks for and not from one cell's pixels: at 19.2
/// some cells are 19 pixels and some 20, and a border drawn from each cell's
/// own was thicker at every fifth one.
pub fn light(cell_w: f32) -> u32 {
    (cell_w / 8.0).round().max(1.0) as u32
}

/// Coverage of `c` in a cell of `w` by `h` pixels, row by row, with light
/// lines `thin` pixels thick.
pub fn mask(c: char, w: u32, h: u32, thin: u32) -> Option<Vec<u8>> {
    if !covers(c) || w == 0 || h == 0 || w > LARGEST || h > LARGEST {
        return None;
    }
    let mut cell = Cell {
        w: w as i32,
        h: h as i32,
        thin: thin.max(1) as i32,
        px: vec![0; (w * h) as usize],
    };
    let code = c as u32;
    match code {
        0x2504..=0x250b | 0x254c..=0x254f => cell.dashes(code),
        0x256d..=0x2570 => cell.arc(code),
        0x2571..=0x2573 => cell.diagonals(code != 0x2572, code != 0x2571),
        0x2500..=0x257f => cell.lines(LINES[code as usize - 0x2500]),
        0x2580..=0x259f => cell.block(code),
        0x2800..=0x28ff => cell.braille(code - 0x2800),
        0xe0b0..=0xe0bf => cell.powerline(code - 0xe0b0),
        _ => cell.sextant(code - 0x1fb00),
    }
    Some(cell.px)
}

/// U+2500 to U+257F as the weight of the arm to the left, right, top and
/// bottom: `1` light, `2` heavy, `3` double. Blank where the character is not
/// made of arms.
const LINES: [&[u8; 4]; 128] = [
    b"1100", b"2200", b"0011", b"0022", b"    ", b"    ", b"    ", b"    ", // 2500
    b"    ", b"    ", b"    ", b"    ", b"0101", b"0201", b"0102", b"0202", // 2508
    b"1001", b"2001", b"1002", b"2002", b"0110", b"0210", b"0120", b"0220", // 2510
    b"1010", b"2010", b"1020", b"2020", b"0111", b"0211", b"0121", b"0112", // 2518
    b"0122", b"0221", b"0212", b"0222", b"1011", b"2011", b"1021", b"1012", // 2520
    b"1022", b"2021", b"2012", b"2022", b"1101", b"2101", b"1201", b"2201", // 2528
    b"1102", b"2102", b"1202", b"2202", b"1110", b"2110", b"1210", b"2210", // 2530
    b"1120", b"2120", b"1220", b"2220", b"1111", b"2111", b"1211", b"2211", // 2538
    b"1121", b"1112", b"1122", b"2121", b"1221", b"2112", b"1212", b"2221", // 2540
    b"2212", b"2122", b"1222", b"2222", b"    ", b"    ", b"    ", b"    ", // 2548
    b"3300", b"0033", b"0301", b"0103", b"0303", b"3001", b"1003", b"3003", // 2550
    b"0310", b"0130", b"0330", b"3010", b"1030", b"3030", b"0311", b"0133", // 2558
    b"0333", b"3011", b"1033", b"3033", b"3301", b"1103", b"3303", b"3310", // 2560
    b"1130", b"3330", b"3311", b"1133", b"3333", b"    ", b"    ", b"    ", // 2568
    b"    ", b"    ", b"    ", b"    ", b"1000", b"0010", b"0100", b"0001", // 2570
    b"2000", b"0020", b"0200", b"0002", b"1200", b"0012", b"2100", b"0021", // 2578
];

struct Cell {
    w: i32,
    h: i32,
    /// A light line's thickness. A heavy or double line is wider by an even
    /// number of pixels, so all of them share one centre.
    thin: i32,
    px: Vec<u8>,
}

impl Cell {
    fn heavy(&self) -> i32 {
        self.thin + 2 * ((self.thin + 1) / 2)
    }

    fn rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, value: u8) {
        let (x0, x1) = (x0.clamp(0, self.w), x1.clamp(0, self.w));
        for y in y0.clamp(0, self.h)..y1.clamp(0, self.h) {
            if x0 < x1 {
                let row = (y * self.w) as usize;
                self.px[row + x0 as usize..row + x1 as usize].fill(value);
            }
        }
    }

    /// Set every pixel to how much of it `inside` holds, sampled 4 by 4.
    /// Coordinates are pixels from the cell's corner.
    fn fill(&mut self, inside: impl Fn(f32, f32) -> bool) {
        for y in 0..self.h {
            for x in 0..self.w {
                let hits = (0..16)
                    .filter(|i| {
                        let (sx, sy) = ((i % 4) as f32, (i / 4) as f32);
                        inside(x as f32 + (sx + 0.5) / 4.0, y as f32 + (sy + 0.5) / 4.0)
                    })
                    .count();
                let at = (y * self.w + x) as usize;
                self.px[at] = self.px[at].max((hits * 255 / 16) as u8);
            }
        }
    }

    /// A line one light stroke wide along the points where `away` is zero.
    fn stroke(&mut self, away: impl Fn(f32, f32) -> f32) {
        let half = self.thin as f32 / 2.0;
        for y in 0..self.h {
            for x in 0..self.w {
                let d = away(x as f32 + 0.5, y as f32 + 0.5).abs();
                let on = (half + 0.5 - d).clamp(0.0, 1.0) * 255.0;
                let at = (y * self.w + x) as usize;
                self.px[at] = self.px[at].max(on.round() as u8);
            }
        }
    }

    fn lines(&mut self, arms: &[u8; 4]) {
        let arms = arms.map(|a| a.saturating_sub(b'0'));
        // Double arms first: a solid band, then the gap cut out of it, then
        // everything single over that.
        for (side, _) in (0..4).zip(arms).filter(|&(_, a)| a == 3) {
            self.arm(side, &arms, 3 * self.thin, 255);
        }
        for (side, _) in (0..4).zip(arms).filter(|&(_, a)| a == 3) {
            self.arm(side, &arms, self.thin, 0);
        }
        for (side, arm) in (0..4).zip(arms) {
            match arm {
                1 => self.arm(side, &arms, self.thin, 255),
                2 => self.arm(side, &arms, self.heavy(), 255),
                _ => {}
            }
        }
    }

    /// One arm, `thick` wide, from its edge of the cell to where it meets the
    /// others. `side`: left, right, top, bottom.
    fn arm(&mut self, side: usize, arms: &[u8; 4], thick: i32, value: u8) {
        let across = if side < 2 { 2 } else { 0 };
        let (p, q) = (arms[across], arms[across + 1]);
        let opposite = arms[side ^ 1];
        let wide = |a: u8| match a {
            0 => 0,
            2 => self.heavy(),
            3 => 3 * self.thin,
            _ => self.thin,
        };
        let joint = wide(p).max(wide(q));
        // how wide the crossing line is, and whether to reach its far side
        let (crossing, far) = match (arms[side], p == 3 || q == 3) {
            // a double arm's gap stops at the far side of another double's gap
            (3, true) if value == 0 => (self.thin, true),
            // a single line does not enter a double one it only touches
            (1 | 2, true) if p == q && opposite == 0 => (self.thin, false),
            _ => (joint, true),
        };
        // the middle band of the size along the arm
        let size = if side < 2 { self.w } else { self.h };
        let start = (size - self.thin) / 2 - (crossing - self.thin) / 2;
        let (near, end) = match (joint, side == 0 || side == 2) {
            (0, true) => (0, (size - self.thin) / 2 + self.thin / 2),
            (0, false) => ((size - self.thin) / 2 + self.thin / 2, size),
            (_, true) => (0, if far { start + crossing } else { start }),
            (_, false) => (if far { start } else { start + crossing }, size),
        };
        let breadth = if side < 2 { self.h } else { self.w };
        let top = (breadth - self.thin) / 2 - (thick - self.thin) / 2;
        if side < 2 {
            self.rect(near, top, end, top + thick, value);
        } else {
            self.rect(top, near, top + thick, end, value);
        }
    }

    fn dashes(&mut self, code: u32) {
        let (count, heavy, upright) = match code {
            0x2504..=0x250b => (3 + (code - 0x2504) / 4, code % 2 == 1, code / 2 % 2 == 1),
            _ => (2, code % 2 == 1, code >= 0x254e),
        };
        let thick = if heavy { self.heavy() } else { self.thin };
        let (along, breadth) = if upright {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        };
        let side = (breadth - self.thin) / 2 - (thick - self.thin) / 2;
        let count = count as i32;
        for i in 0..count {
            let (from, to) = (i * along / count, (i + 1) * along / count);
            let gap = ((to - from) / 3).max(1);
            let (from, to) = (from + gap / 2, to - (gap - gap / 2));
            if upright {
                self.rect(side, from, side + thick, to, 255);
            } else {
                self.rect(from, side, to, side + thick, 255);
            }
        }
    }

    fn arc(&mut self, code: u32) {
        // the centre of the light lines the arc joins
        let middle = |size: i32| ((size - self.thin) / 2) as f32 + self.thin as f32 / 2.0;
        let (cx, cy) = (middle(self.w), middle(self.h));
        // every corner is ╭ seen in a mirror
        let (left, up) = (matches!(code, 0x256e | 0x256f), code >= 0x256f);
        // straight for its last pixel, so it meets the next cell's line
        let r = (if left { cx } else { self.w as f32 - cx }).min(if up {
            cy
        } else {
            self.h as f32 - cy
        }) - 1.0;
        self.stroke(|x, y| {
            let (dx, dy) = (
                if left { cx - x } else { x - cx },
                if up { cy - y } else { y - cy },
            );
            match (dx >= r, dy >= r) {
                (false, false) => (r - dx).hypot(r - dy) - r,
                (true, false) => dy,
                (false, true) => dx,
                (true, true) => f32::MAX,
            }
        });
    }

    fn diagonals(&mut self, rising: bool, falling: bool) {
        let (w, h) = (self.w as f32, self.h as f32);
        let long = w.hypot(h);
        if rising {
            self.stroke(|x, y| (x * h + y * w - w * h) / long);
        }
        if falling {
            self.stroke(|x, y| (x * h - y * w) / long);
        }
    }

    fn block(&mut self, code: u32) {
        let (w, h) = (self.w, self.h);
        let part = |size: i32, eighths: u32| (size * eighths as i32 + 4) / 8;
        match code {
            0x2580 => self.rect(0, 0, w, h - part(h, 4), 255),
            0x2581..=0x2588 => self.rect(0, h - part(h, code - 0x2580), w, h, 255),
            0x2589..=0x258f => self.rect(0, 0, part(w, 0x2590 - code), h, 255),
            0x2590 => self.rect(part(w, 4), 0, w, h, 255),
            0x2591..=0x2593 => self.rect(0, 0, w, h, ((code - 0x2590) * 64 - 1) as u8),
            0x2594 => self.rect(0, 0, w, part(h, 1).max(1), 255),
            0x2595 => self.rect(w - part(w, 1).max(1), 0, w, h, 255),
            _ => {
                // upper left, upper right, lower left, lower right
                const QUARTERS: [u8; 10] = [
                    0b0010, 0b0001, 0b1000, 0b1011, 0b1001, 0b1110, 0b1101, 0b0100, 0b0110, 0b0111,
                ];
                let on = QUARTERS[code as usize - 0x2596];
                let (x, y) = (part(w, 4), h - part(h, 4));
                for (bit, (x0, y0, x1, y1)) in
                    [(0, 0, x, y), (x, 0, w, y), (0, y, x, h), (x, y, w, h)]
                        .into_iter()
                        .enumerate()
                {
                    if on & (8 >> bit) != 0 {
                        self.rect(x0, y0, x1, y1, 255);
                    }
                }
            }
        }
    }

    fn sextant(&mut self, index: u32) {
        // two patterns are missing from the run: the left and right halves,
        // which are block characters already
        let mut on = index + 1;
        on += u32::from(on >= 0b01_01_01);
        on += u32::from(on >= 0b10_10_10);
        let (w, h) = (self.w, self.h);
        for bit in (0..6).filter(|bit| on & (1 << bit) != 0) {
            let (col, row) = (bit % 2, bit / 2);
            let x = (w * 4 + 4) / 8;
            let (x0, x1) = if col == 0 { (0, x) } else { (x, w) };
            self.rect(x0, row * h / 3, x1, (row + 1) * h / 3, 255);
        }
    }

    fn braille(&mut self, on: u32) {
        let (w, h) = (self.w as f32, self.h as f32);
        let r = (w / 2.0).min(h / 4.0) * 0.36;
        self.fill(|x, y| {
            let (col, row) = ((x / w * 2.0) as u32, (y / h * 4.0) as u32);
            // dots 7 and 8, the lowest row, were added after the first six
            let bit = if row == 3 { 6 + col } else { col * 3 + row };
            let (cx, cy) = ((col as f32 + 0.5) * w / 2.0, (row as f32 + 0.5) * h / 4.0);
            on & (1 << bit) != 0 && (x - cx).hypot(y - cy) <= r
        });
    }

    fn powerline(&mut self, shape: u32) {
        let (w, h) = (self.w as f32, self.h as f32);
        // the left-pointing half of each pair is the other in a mirror
        let flip = matches!(shape, 2 | 3 | 6 | 7 | 10 | 11 | 14 | 15);
        let at = move |x: f32| if flip { w - x } else { x };
        // how far right the edge of a separator is, by height
        let point = move |y: f32| w * (1.0 - (2.0 * y / h - 1.0).abs());
        let round = move |y: f32| w * (1.0 - (2.0 * y / h - 1.0).powi(2)).max(0.0).sqrt();
        match shape {
            0 | 2 => self.fill(|x, y| at(x) <= point(y)),
            4 | 6 => self.fill(|x, y| at(x) <= round(y)),
            1 | 3 => {
                let long = w.hypot(h / 2.0);
                // half a line in, so the tip is not cut by the cell
                let half = self.thin as f32 / 2.0;
                self.stroke(|x, y| (at(x) + half - point(y)) * (h / 2.0) / long);
            }
            5 | 7 => {
                let (rx, ry) = (w - self.thin as f32 / 2.0, h / 2.0);
                self.stroke(|x, y| {
                    // distance to an ellipse, near enough for a thin line
                    let (nx, ny) = (at(x) / rx, (y - ry) / ry);
                    let k = nx.hypot(ny);
                    let slope = (nx / rx).hypot(ny / ry).max(f32::MIN_POSITIVE);
                    k * (k - 1.0) / slope
                });
            }
            8 | 10 => self.fill(|x, y| at(x) / w <= y / h),
            12 | 14 => self.fill(|x, y| at(x) / w + y / h <= 1.0),
            // the slanted edges of those four, as lines
            _ => self.diagonals(matches!(shape, 11 | 13), matches!(shape, 9 | 15)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZES: [(u32, u32); 5] = [(14, 29), (9, 19), (8, 16), (21, 43), (7, 15)];

    fn edge(c: char, w: u32, h: u32, side: usize) -> Vec<u8> {
        let m = mask(c, w, h, light(w as f32)).expect("drawn");
        let at = |x: u32, y: u32| m[(y * w + x) as usize];
        match side {
            0 => (0..h).map(|y| at(0, y)).collect(),
            1 => (0..h).map(|y| at(w - 1, y)).collect(),
            2 => (0..w).map(|x| at(x, 0)).collect(),
            _ => (0..w).map(|x| at(x, h - 1)).collect(),
        }
    }

    fn picture(c: char, w: u32, h: u32) -> Vec<String> {
        mask(c, w, h, light(w as f32))
            .expect("drawn")
            .chunks(w as usize)
            .map(|row| {
                row.iter()
                    .map(|&p| if p > 127 { '#' } else { '.' })
                    .collect()
            })
            .collect()
    }

    #[test]
    fn every_arm_meets_the_line_in_the_next_cell() {
        let whole = |weight: u8, side: usize| match (weight, side < 2) {
            (b'1', true) => '─',
            (b'2', true) => '━',
            (b'3', true) => '═',
            (b'1', false) => '│',
            (b'2', false) => '┃',
            _ => '║',
        };
        for (w, h) in SIZES {
            for (code, arms) in (0x2500u32..).zip(LINES) {
                let c = char::from_u32(code).expect("a character");
                for (side, &arm) in arms.iter().enumerate() {
                    match arm {
                        b' ' => {}
                        b'0' => assert!(edge(c, w, h, side).iter().all(|&p| p == 0), "{c}"),
                        _ => {
                            let line = edge(whole(arm, side), w, h, side);
                            assert_eq!(edge(c, w, h, side), line, "{c} side {side} {w}x{h}");
                        }
                    }
                }
            }
            for (c, sides) in [('╭', [1, 3]), ('╮', [0, 3]), ('╯', [0, 2]), ('╰', [1, 2])] {
                for side in sides {
                    let line = edge(whole(b'1', side), w, h, side);
                    assert_eq!(edge(c, w, h, side), line, "{c} side {side} {w}x{h}");
                }
            }
        }
    }

    /// A font 19.2 pixels wide gives cells of 19 and of 20. The line that
    /// crosses them is one line.
    #[test]
    fn a_border_is_as_thick_in_every_cell_of_a_row() {
        for cell_w in [9.6f32, 11.5, 14.4, 19.2, 27.9] {
            let thick = |w: f32| {
                let m = mask('─', w as u32, 45, light(cell_w)).unwrap();
                m.iter().filter(|&&a| a > 0).count() / w as usize
            };
            assert_eq!(thick(cell_w.floor()), thick(cell_w.ceil()), "{cell_w}");
        }
    }

    #[test]
    fn double_joints_keep_their_gap_open() {
        assert_eq!(
            picture('╔', 9, 9),
            [
                ".........",
                ".........",
                ".........",
                "...######",
                "...#.....",
                "...#.####",
                "...#.#...",
                "...#.#...",
                "...#.#...",
            ]
        );
        assert_eq!(
            picture('╬', 9, 9),
            [
                "...#.#...",
                "...#.#...",
                "...#.#...",
                "####.####",
                ".........",
                "####.####",
                "...#.#...",
                "...#.#...",
                "...#.#...",
            ]
        );
        assert_eq!(
            picture('╤', 9, 9),
            [
                ".........",
                ".........",
                ".........",
                "#########",
                ".........",
                "#########",
                "....#....",
                "....#....",
                "....#....",
            ]
        );
        assert_eq!(
            picture('╞', 9, 9),
            [
                "....#....",
                "....#....",
                "....#....",
                "....#####",
                "....#....",
                "....#####",
                "....#....",
                "....#....",
                "....#....",
            ]
        );
        assert_eq!(picture('╪', 9, 9)[4], "....#....");
        assert_eq!(
            picture('╓', 9, 9)[4..7],
            ["...######", "...#.#...", "...#.#..."]
        );
        assert_eq!(
            picture('╒', 9, 9)[3..7],
            ["....#####", "....#....", "....#####", "....#...."]
        );
    }

    #[test]
    fn blocks_tile_and_split_the_cell() {
        for (w, h) in SIZES {
            assert!(mask('█', w, h, light(w as f32))
                .unwrap()
                .iter()
                .all(|&p| p == 255));
            for (a, b) in [
                ('▀', '▄'),
                ('▌', '▐'),
                ('▚', '▞'),
                ('▛', '▗'),
                ('▜', '▖'),
                ('▙', '▝'),
                ('▟', '▘'),
            ] {
                let (a, b) = (
                    mask(a, w, h, light(w as f32)).unwrap(),
                    mask(b, w, h, light(w as f32)).unwrap(),
                );
                assert!(a.iter().zip(&b).all(|(a, b)| a ^ b == 255), "{w}x{h}");
            }
            let levels: Vec<usize> = ('▁'..='█')
                .map(|c| {
                    mask(c, w, h, light(w as f32))
                        .unwrap()
                        .iter()
                        .filter(|&&p| p > 0)
                        .count()
                })
                .collect();
            assert!(levels.windows(2).all(|l| l[0] < l[1]), "{levels:?}");
        }
        let shades = ['░', '▒', '▓'].map(|c| mask(c, 8, 16, light(8.0)).unwrap()[0]);
        assert_eq!(shades, [63, 127, 191]);
    }

    #[test]
    fn a_separator_fills_the_whole_side_it_starts_from() {
        for (w, h) in SIZES {
            for (c, side) in [('\u{e0b0}', 0), ('\u{e0b2}', 1)] {
                let start = edge(c, w, h, side);
                let solid = start.iter().filter(|&&p| p > 200).count();
                assert!(solid + 4 >= h as usize, "{start:?}");
            }
            let (right, left) = (
                mask('\u{e0b0}', w, h, light(w as f32)).unwrap(),
                mask('\u{e0b2}', w, h, light(w as f32)).unwrap(),
            );
            for (a, b) in right.chunks(w as usize).zip(left.chunks(w as usize)) {
                assert!(a.iter().eq(b.iter().rev()));
            }
        }
    }

    #[test]
    fn sextants_and_braille_light_the_cells_they_name() {
        assert_eq!(picture('\u{1fb00}', 2, 3), ["#.", "..", ".."]);
        assert_eq!(picture('\u{1fb13}', 2, 3), ["..", "#.", "#."]);
        assert_eq!(picture('\u{1fb14}', 2, 3), [".#", "#.", "#."]);
        assert_eq!(picture('\u{1fb3b}', 2, 3), [".#", "##", "##"]);
        assert!(mask('\u{2800}', 14, 29, light(14.0))
            .unwrap()
            .iter()
            .all(|&p| p == 0));
        let lit = |c| {
            mask(c, 14, 29, light(14.0))
                .unwrap()
                .iter()
                .map(|&p| u32::from(p))
                .sum::<u32>()
        };
        assert_eq!(lit('⣿'), 8 * lit('⠁'));
    }

    #[test]
    fn everything_it_claims_draws_something_at_any_size() {
        for code in (0..0x1fc00)
            .filter_map(char::from_u32)
            .filter(|&c| covers(c))
        {
            for (w, h) in [(1, 1), (3, 5), (14, 29), (60, 120)] {
                let m = mask(code, w, h, light(w as f32)).expect("a mask");
                assert_eq!(m.len(), (w * h) as usize);
                if w > 3 && code != '\u{2800}' {
                    assert!(m.iter().any(|&p| p > 60), "{code:?} is blank at {w}x{h}");
                }
            }
        }
        assert_eq!(mask('a', 8, 16, light(8.0)), None);
        assert!(
            mask('│', 260, 605, light(260.0)).is_some(),
            "72 points, tall lines, 200%"
        );
    }
}
