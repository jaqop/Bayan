//! Which part of the window a frame changed, for windows the CPU draws.
//!
//! Without a usable GPU, Windows runs the shader on the processor (WARP), and
//! the cost of a frame is the number of pixels in it. Most frames change one
//! line: a typed letter, a blinking cursor, a spinner. So the window is cut
//! into horizontal bands, each band keeps a hash of the quads that touch it,
//! in the order they are painted, and only bands whose hash moved are drawn
//! again. The hash covers everything a pixel depends on (position, color,
//! glyph slot, order), so an unchanged band is an unchanged picture.

use crate::gpu::Vertex;

/// Band height in pixels: about a text line, so a line is one to three bands.
const BAND: u32 = 16;
/// More separate runs than this are joined at the narrowest gaps. Each run is
/// another pass over the frame's vertices.
const MAX_RUNS: usize = 4;
const VERTS_PER_QUAD: usize = 6;

#[derive(Debug, Default)]
pub struct Bands {
    hashes: Vec<u64>,
    /// Scratch for the frame being compared; swapped with `hashes`.
    next: Vec<u64>,
    size: (u32, u32),
}

fn mix(h: u64, v: u64) -> u64 {
    (h.rotate_left(5) ^ v).wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

fn hash_quad(quad: &[Vertex]) -> u64 {
    let bytes: &[u8] = bytemuck::cast_slice(quad);
    bytes.chunks(8).fold(0, |h, c| {
        let mut word = [0; 8];
        word[..c.len()].copy_from_slice(c);
        mix(h, u64::from_le_bytes(word))
    })
}

impl Bands {
    /// Forget the last frame: the next one is drawn whole.
    pub fn invalidate(&mut self) {
        self.size = (0, 0);
    }

    /// Compare a frame with the last one and remember it. Returns the changed
    /// rows as `(top, height)` in pixels, top to bottom, inside the window.
    pub fn changed(&mut self, verts: &[Vertex], width: u32, height: u32) -> Vec<(u32, u32)> {
        let count = height.div_ceil(BAND) as usize;
        self.next.clear();
        self.next.resize(count, 0);
        for quad in verts.as_chunks::<VERTS_PER_QUAD>().0 {
            // `paint` reads these two corners and nothing else of a quad
            let quad = [quad[0], quad[4]];
            let (top, bottom) = (quad[0].pos[1], quad[1].pos[1]);
            // `as` clamps: above the window is band 0, below it is past the end
            let first = (top.floor() as u32 / BAND) as usize;
            let last = (bottom.ceil() as u32).div_ceil(BAND) as usize;
            let quad = hash_quad(&quad);
            for band in self.next.iter_mut().take(last).skip(first) {
                *band = mix(*band, quad);
            }
        }
        let whole = self.size != (width, height);
        self.size = (width, height);
        std::mem::swap(&mut self.hashes, &mut self.next);
        if whole {
            return vec![(0, height)];
        }
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for (i, (now, before)) in self.hashes.iter().zip(&self.next).enumerate() {
            if now == before {
                continue;
            }
            match runs.last_mut() {
                Some(run) if run.1 == i => run.1 = i + 1,
                _ => runs.push((i, i + 1)),
            }
        }
        while runs.len() > MAX_RUNS {
            let narrowest = (1..runs.len())
                .min_by_key(|&i| runs[i].0 - runs[i - 1].1)
                .expect("more than one run");
            runs[narrowest - 1].1 = runs[narrowest].1;
            runs.remove(narrowest);
        }
        runs.into_iter()
            .map(|(first, last)| {
                let top = first as u32 * BAND;
                (top, (last as u32 * BAND).min(height) - top)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(x: f32, y: f32, w: f32, h: f32, shade: f32) -> [Vertex; 6] {
        let v = |x: f32, y: f32| Vertex {
            pos: [x, y],
            uv: [0.0, 0.0],
            layer: 0.0,
            color: [shade, shade, shade, 1.0],
        };
        let (r, b) = (x + w, y + h);
        [v(x, y), v(r, y), v(x, b), v(r, y), v(r, b), v(x, b)]
    }

    /// A 640x640 window: a backdrop and one 16 px quad per line.
    fn screen() -> Vec<Vertex> {
        let mut out = quad(0.0, 0.0, 640.0, 640.0, 0.1).to_vec();
        for line in 0..40 {
            out.extend(quad(0.0, line as f32 * 16.0, 100.0, 16.0, 0.5));
        }
        out
    }

    #[test]
    fn the_first_frame_and_a_resize_are_drawn_whole() {
        let mut bands = Bands::default();
        let frame = screen();
        assert_eq!(bands.changed(&frame, 640, 640), vec![(0, 640)]);
        assert_eq!(bands.changed(&frame, 640, 640), vec![]);
        assert_eq!(bands.changed(&frame, 800, 640), vec![(0, 640)]);
        bands.invalidate();
        assert_eq!(bands.changed(&frame, 800, 640), vec![(0, 640)]);
    }

    #[test]
    fn a_typed_letter_redraws_its_own_line() {
        let mut bands = Bands::default();
        let mut frame = screen();
        bands.changed(&frame, 640, 640);
        // inserted mid-list, as a real line's new glyph is
        let at = 6 * 11;
        frame.splice(at..at, quad(100.0, 160.0, 8.0, 16.0, 0.9));
        assert_eq!(bands.changed(&frame, 640, 640), vec![(160, 16)]);
    }

    #[test]
    fn a_quad_that_moved_redraws_where_it_was_and_where_it_is() {
        let mut bands = Bands::default();
        let mut frame = screen();
        frame.extend(quad(0.0, 32.0, 8.0, 16.0, 0.9));
        bands.changed(&frame, 640, 640);
        frame.truncate(frame.len() - 6);
        frame.extend(quad(0.0, 320.0, 8.0, 16.0, 0.9));
        assert_eq!(bands.changed(&frame, 640, 640), vec![(32, 16), (320, 16)]);
    }

    #[test]
    fn paint_order_is_part_of_the_picture() {
        let mut bands = Bands::default();
        let (a, b) = (
            quad(0.0, 64.0, 50.0, 16.0, 0.2),
            quad(25.0, 64.0, 50.0, 16.0, 0.8),
        );
        bands.changed(&[a, b].concat(), 640, 640);
        assert_eq!(bands.changed(&[b, a].concat(), 640, 640), vec![(64, 16)]);
    }

    #[test]
    fn a_quad_between_pixels_covers_both_of_its_bands() {
        let mut bands = Bands::default();
        bands.changed(&[], 640, 640);
        let frame = quad(0.0, 15.5, 8.0, 1.0, 0.9);
        assert_eq!(bands.changed(&frame, 640, 640), vec![(0, 32)]);
    }

    #[test]
    fn scattered_changes_join_at_the_narrowest_gap_and_stay_in_the_window() {
        let mut bands = Bands::default();
        bands.changed(&[], 640, 630);
        let frame: Vec<Vertex> = [0.0, 100.0, 140.0, 300.0, 500.0, 620.0]
            .iter()
            .flat_map(|&y| quad(0.0, y, 8.0, 8.0, 0.9))
            .collect();
        let runs = bands.changed(&frame, 640, 630);
        assert_eq!(runs.len(), MAX_RUNS);
        for y in [0, 100, 140, 300, 500, 620] {
            assert!(
                runs.iter().any(|&(top, h)| top <= y && y < top + h),
                "{y} is not covered by {runs:?}"
            );
        }
        let (top, h) = *runs.last().unwrap();
        assert_eq!(top + h, 630);
    }
}
