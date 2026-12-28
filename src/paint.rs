//! Painting the frame's quads on the processor, for a PC with no usable GPU.
//!
//! Windows then runs our shader on the processor itself (WARP), and WARP pays
//! for every triangle: measured on three four-core machines, one 1100x700
//! screen of text took it 110 to 210 ms, and still 70 ms with a shader that
//! read no texture at all. Everything Bayan draws is an upright rectangle that
//! is one flat colour or a copy of atlas pixels, so painting it here is a few
//! nested loops over memory.
//!
//! The result matches the shader: a pixel belongs to a quad that covers its
//! centre, texels are picked by nearest neighbour, and colours blend as
//! `wgpu::BlendState::ALPHA_BLENDING` does.

use crate::gpu::Vertex;

const VERTS_PER_QUAD: usize = 6;
/// Two channels at once: a pixel's bytes 0 and 2, each with room to multiply.
const LANES: u32 = 0x00ff_00ff;

/// RGBA pixels a quad samples: an atlas page or an inline image.
#[derive(Clone, Copy)]
pub struct Texels<'a> {
    pub width: u32,
    pub height: u32,
    pub rgba: &'a [u8],
}

impl Texels<'_> {
    fn complete(&self) -> bool {
        self.width > 0
            && self.height > 0
            && self.rgba.len() as u64 >= u64::from(self.width) * u64::from(self.height) * 4
    }
}

/// The window's picture, four bytes a pixel, rows packed tight.
pub struct Canvas {
    width: u32,
    height: u32,
    /// A pixel's first byte in memory is the lowest one here.
    pixels: Vec<u32>,
    /// Blue first, as most Windows swapchains want it.
    bgr: bool,
    /// Scratch: the texel column under each pixel of a quad.
    columns: Vec<usize>,
}

impl Canvas {
    pub fn new(width: u32, height: u32, bgr: bool) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize],
            bgr,
            columns: Vec::new(),
        }
    }

    /// `rows` pixel rows from `top`, as bytes for the texture.
    pub fn rows(&self, top: u32, rows: u32) -> &[u8] {
        let width = self.width as usize;
        bytemuck::cast_slice(&self.pixels[top as usize * width..(top + rows) as usize * width])
    }

    /// Replace `rows` rows from `top` with one premultiplied colour.
    pub fn clear(&mut self, (top, rows): (u32, u32), color: [f32; 4]) {
        let width = self.width as usize;
        let color = u32::from_le_bytes(self.order(color));
        self.pixels[top as usize * width..(top + rows) as usize * width].fill(color);
    }

    /// Paint `verts` in order, touching only `rows` rows from `top`.
    /// `texels` is asked for a quad's layer; a quad without one is skipped.
    pub fn paint<'a>(
        &mut self,
        verts: &[Vertex],
        area: (u32, u32),
        texels: impl Fn(u32) -> Option<Texels<'a>>,
    ) {
        for quad in verts.as_chunks::<VERTS_PER_QUAD>().0 {
            // `push_quad` order: first vertex top left, fifth bottom right
            let (a, b) = (&quad[0], &quad[4]);
            if a.uv == b.uv {
                // a solid quad samples the white texel
                self.solid(a, b, area);
            } else if let Some(t) = texels((a.layer + 0.5) as u32).filter(Texels::complete) {
                self.textured(a, b, area, t);
            }
        }
    }

    /// The pixels whose centres are inside the quad, clipped to `area`:
    /// `(x0, x1, y0, y1)`.
    fn covered(
        &self,
        a: &Vertex,
        b: &Vertex,
        (top, rows): (u32, u32),
    ) -> (usize, usize, usize, usize) {
        // `as` clamps below zero to zero
        let edge = |v: f32| (v - 0.5).ceil() as u32;
        let end = (top + rows).min(self.height);
        (
            edge(a.pos[0]) as usize,
            edge(b.pos[0]).min(self.width) as usize,
            edge(a.pos[1]).max(top) as usize,
            edge(b.pos[1]).min(end) as usize,
        )
    }

    /// A colour in the canvas's byte order.
    fn order(&self, color: [f32; 4]) -> [u8; 4] {
        let [r, g, b, a] = color.map(|c| (c.clamp(0.0, 1.0) * 255.0 + 0.5) as u8);
        if self.bgr {
            [b, g, r, a]
        } else {
            [r, g, b, a]
        }
    }

    fn solid(&mut self, a: &Vertex, b: &Vertex, area: (u32, u32)) {
        let (x0, x1, y0, y1) = self.covered(a, b, area);
        if x0 >= x1 {
            return;
        }
        let width = self.width as usize;
        let color = self.order(a.color);
        let alpha = u32::from(color[3]);
        let source = u32::from_le_bytes(color) | 0xff00_0000;
        for y in y0..y1 {
            let row = &mut self.pixels[y * width + x0..y * width + x1];
            if alpha == 255 {
                row.fill(source);
            } else {
                for at in row {
                    *at = blend(*at, source, alpha);
                }
            }
        }
    }

    fn textured(&mut self, a: &Vertex, b: &Vertex, area: (u32, u32), t: Texels<'_>) {
        let (x0, x1, y0, y1) = self.covered(a, b, area);
        if x0 >= x1 {
            return;
        }
        // the texel under a pixel's centre, along one axis
        let texel = |axis: usize, size: u32, px: usize| {
            let along = (px as f32 + 0.5 - a.pos[axis]) / (b.pos[axis] - a.pos[axis]);
            let uv = a.uv[axis] + along * (b.uv[axis] - a.uv[axis]);
            ((uv * size as f32) as usize).min(size as usize - 1)
        };
        let mut columns = std::mem::take(&mut self.columns);
        columns.clear();
        columns.extend((x0..x1).map(|x| texel(0, t.width, x)));
        let color = self.order(a.color);
        let flat = u32::from_le_bytes(color) | 0xff00_0000;
        let (red, blue) = if self.bgr { (2, 0) } else { (0, 2) };
        let (width, across) = (self.width as usize, t.width as usize * 4);
        for y in y0..y1 {
            let from = texel(1, t.height, y) * across;
            let (source, _) = t.rgba[from..from + across].as_chunks::<4>();
            let row = &mut self.pixels[y * width + x0..y * width + x1];
            for (at, &column) in row.iter_mut().zip(&columns) {
                let texel = source[column];
                let shade = |c: u8, t: u8| (u32::from(c) * u32::from(t) + 127) / 255;
                let alpha = shade(color[3], texel[3]);
                if alpha == 0 {
                    continue;
                }
                // a glyph's shape is white, so its colour needs no tinting
                let tinted = if texel[..3] == [255; 3] {
                    flat
                } else {
                    shade(color[red], texel[0]) << (8 * red)
                        | shade(color[1], texel[1]) << 8
                        | shade(color[blue], texel[2]) << (8 * blue)
                        | 0xff00_0000
                };
                *at = blend(*at, tinted, alpha);
            }
        }
        self.columns = columns;
    }
}

/// `src * alpha + dst * (1 - alpha)` in every channel, to the nearest shade.
/// `src` carries 255 in its alpha byte, as the blend state's `One` has it.
fn blend(under: u32, source: u32, alpha: u32) -> u32 {
    let mix = |under: u32, source: u32| {
        let sum = source * alpha + under * (255 - alpha) + 0x0080_0080;
        // the exact way to divide both lanes by 255
        (sum + ((sum >> 8) & LANES)) >> 8 & LANES
    };
    mix(under & LANES, source & LANES) | mix(under >> 8 & LANES, source >> 8 & LANES) << 8
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quad(pos: [f32; 4], uv: [f32; 4], color: [f32; 4]) -> [Vertex; 6] {
        let v = |x: usize, y: usize| Vertex {
            pos: [pos[x], pos[y]],
            uv: [uv[x], uv[y]],
            layer: 0.0,
            color,
        };
        [v(0, 1), v(2, 1), v(0, 3), v(2, 1), v(2, 3), v(0, 3)]
    }

    const SOLID: [f32; 4] = [0.5; 4];
    const WHITE: [f32; 4] = [1.0; 4];

    fn pixel(c: &Canvas, x: usize, y: usize) -> [u8; 4] {
        c.pixels[y * c.width as usize + x].to_le_bytes()
    }

    fn painted(c: &Canvas) -> Vec<(usize, usize)> {
        (0..c.height as usize)
            .flat_map(|y| (0..c.width as usize).map(move |x| (x, y)))
            .filter(|&(x, y)| pixel(c, x, y) != [0; 4])
            .collect()
    }

    #[test]
    fn a_pixel_belongs_to_the_quad_over_its_centre() {
        let mut c = Canvas::new(6, 4, false);
        // 0.4 to 2.4 covers the centres 0.5 and 1.5; two quads that share an
        // edge never both paint a pixel, and never leave a gap
        c.paint(&quad([0.4, 0.6, 2.4, 1.6], SOLID, WHITE), (0, 4), |_| None);
        assert_eq!(painted(&c), [(0, 1), (1, 1)]);
        c.paint(&quad([2.4, 0.6, 4.4, 1.6], SOLID, WHITE), (0, 4), |_| None);
        assert_eq!(painted(&c), [(0, 1), (1, 1), (2, 1), (3, 1)]);
    }

    #[test]
    fn painting_stays_inside_the_window_and_the_changed_rows() {
        let mut c = Canvas::new(4, 6, true);
        let big = quad([-10.0, -10.0, 90.0, 90.0], SOLID, WHITE);
        c.paint(&big, (2, 2), |_| None);
        assert!(painted(&c).iter().all(|&(_, y)| y == 2 || y == 3));
        assert_eq!(painted(&c).len(), 8);
        // off the window on either side
        c.paint(&quad([-9.0, 0.0, -1.0, 6.0], SOLID, WHITE), (0, 6), |_| {
            None
        });
        c.paint(&quad([7.0, 0.0, 9.0, 6.0], SOLID, WHITE), (0, 6), |_| None);
        assert_eq!(painted(&c).len(), 8);
        assert_eq!(c.rows(2, 2), &[255; 32]);
        assert_eq!(c.rows(4, 2), &[0; 32]);
    }

    #[test]
    fn colours_blend_as_the_shader_blends_them() {
        let formula = |s: f64, d: u8, a: f64| s * a * 255.0 + f64::from(d) * (1.0 - a);
        for bgr in [false, true] {
            for alpha in [0.0, 0.1, 0.35, 0.5, 0.92, 1.0] {
                let mut c = Canvas::new(1, 1, bgr);
                c.clear((0, 1), [0.2, 0.4, 0.6, 1.0]);
                let under = pixel(&c, 0, 0);
                let color = [0.9, 0.5, 0.1, alpha];
                c.paint(&quad([0.0, 0.0, 1.0, 1.0], SOLID, color), (0, 1), |_| None);
                let src = if bgr {
                    [0.1, 0.5, 0.9]
                } else {
                    [0.9, 0.5, 0.1]
                };
                let got = pixel(&c, 0, 0);
                for i in 0..3 {
                    let want = formula(src[i], under[i], f64::from(alpha));
                    assert!((f64::from(got[i]) - want).abs() <= 1.01, "{got:?} {want}");
                }
                assert_eq!(got[3], 255);
            }
        }
    }

    #[test]
    fn a_see_through_window_keeps_its_alpha_and_clearing_replaces_it() {
        let mut c = Canvas::new(1, 1, true);
        c.clear((0, 1), [0.1, 0.1, 0.1, 0.5]);
        c.clear((0, 1), [0.1, 0.1, 0.1, 0.5]);
        assert_eq!(pixel(&c, 0, 0)[3], 128);
        let half = [1.0, 1.0, 1.0, 0.5];
        c.paint(&quad([0.0, 0.0, 1.0, 1.0], SOLID, half), (0, 1), |_| None);
        assert!(pixel(&c, 0, 0)[3].abs_diff(191) <= 1);
    }

    #[test]
    fn a_glyph_lands_texel_for_pixel_and_takes_its_colour() {
        // 4x4 page; the glyph is its middle 2x2, coverage in alpha
        let mut page = vec![0u8; 64];
        for (x, y, a) in [(1, 1, 255), (2, 1, 0), (1, 2, 0), (2, 2, 128)] {
            page[(y * 4 + x) * 4..][..4].copy_from_slice(&[255, 255, 255, a]);
        }
        let texels = |_| {
            Some(Texels {
                width: 4,
                height: 4,
                rgba: &page,
            })
        };
        let uv = [0.25, 0.25, 0.75, 0.75];
        let red = [1.0, 0.0, 0.0, 1.0];
        let mut c = Canvas::new(4, 4, true);
        c.paint(&quad([1.0, 0.0, 3.0, 2.0], uv, red), (0, 4), texels);
        assert_eq!(painted(&c), [(1, 0), (2, 1)]);
        assert_eq!(pixel(&c, 1, 0), [0, 0, 255, 255]);
        assert_eq!(pixel(&c, 2, 1), [0, 0, 128, 128]);
        // the same glyph cut to its lower row, as a pane edge cuts it
        let mut cut = Canvas::new(4, 4, true);
        cut.paint(&quad([1.0, 0.0, 3.0, 2.0], uv, red), (1, 1), texels);
        assert_eq!(painted(&cut), [(2, 1)]);
    }

    #[test]
    fn a_stretched_picture_repeats_its_pixels_and_a_broken_one_is_skipped() {
        let picture = [[255, 0, 0, 255], [0, 0, 255, 255]].concat();
        let texels = |rgba| {
            move |_| {
                Some(Texels {
                    width: 2,
                    height: 1,
                    rgba,
                })
            }
        };
        let whole = [0.0, 0.0, 1.0, 1.0];
        let mut c = Canvas::new(6, 2, false);
        let area = quad([0.0, 0.0, 6.0, 2.0], whole, WHITE);
        c.paint(&area, (0, 2), texels(&picture[..5]));
        assert_eq!(painted(&c), []);
        c.paint(&area, (0, 2), texels(&picture));
        for x in 0..6 {
            let want = if x < 3 { &picture[..4] } else { &picture[4..] };
            assert_eq!(pixel(&c, x, 1), want);
        }
    }

    /// `cargo test --release -- --ignored measure_painting --nocapture`
    #[test]
    #[ignore = "measurement"]
    fn measure_painting_a_screen_of_text() {
        // a letter leaves most of its cell empty
        let page: Vec<u8> = (0..2048 * 2048)
            .flat_map(|i| [255, 255, 255, if i % 4 == 0 { 200 } else { 0 }])
            .collect();
        let texels = |_| {
            Some(Texels {
                width: 2048,
                height: 2048,
                rgba: &page,
            })
        };
        for (w, h) in [(1100u32, 700u32), (1920, 1080), (3840, 2160)] {
            let mut verts = Vec::new();
            for y in 0..h / 21 {
                for x in 0..w / 10 {
                    let (x, y) = (x as f32 * 10.0, y as f32 * 21.0);
                    let uv = [0.1, 0.1, 0.1 + 10.0 / 2048.0, 0.1 + 21.0 / 2048.0];
                    verts.extend(quad([x, y, x + 10.0, y + 21.0], uv, WHITE));
                }
            }
            let mut c = Canvas::new(w, h, true);
            let mut times: Vec<_> = (0..20)
                .map(|_| {
                    let from = std::time::Instant::now();
                    c.clear((0, h), [0.1, 0.1, 0.1, 1.0]);
                    c.paint(&verts, (0, h), texels);
                    from.elapsed()
                })
                .collect();
            times.sort();
            println!(
                "PAINT {w}x{h} quads={} p50={:.2?}",
                verts.len() / 6,
                times[10]
            );
        }
    }
}
