//! Contiguous runs of premultiplied linear pixels.
use crate::pixel::{Pixel, dither, dither_amp, ign, premultiply, src_over};
use fret_render::{
    Color, ColorTransfer,
    glyph::{GammaParams, GlyphCoverage},
};

#[derive(Debug, Clone, Copy)]
pub(crate) struct Solid {
    pub color: Pixel,
    pub amp: [f32; 3],
}

impl Solid {
    pub fn new(color: Pixel, root: bool) -> Self {
        Self {
            color,
            amp: if root { dither_amp(color) } else { [0.0; 3] },
        }
    }

    #[inline]
    pub fn fill(self, row: &mut [Pixel], x: usize, y: usize) {
        if self.color[3] <= 0.0 {
            return;
        }
        match (self.amp == [0.0; 3], self.color[3] == 1.0) {
            (true, true) => row.fill(self.color),
            (true, false) => unroll(row, |_, dst| *dst = src_over(self.color, *dst)),
            (false, true) => unroll(row, |i, dst| {
                *dst = dither(self.color, self.amp, ign(x + i, y))
            }),
            (false, false) => unroll(row, |i, dst| {
                *dst = src_over(dither(self.color, self.amp, ign(x + i, y)), *dst)
            }),
        }
    }
}

#[inline]
fn unroll(row: &mut [Pixel], mut paint: impl FnMut(usize, &mut Pixel)) {
    let (chunks, tail) = row.as_chunks_mut::<4>();
    let mut x = 0;
    for group in chunks {
        paint(x, &mut group[0]);
        paint(x + 1, &mut group[1]);
        paint(x + 2, &mut group[2]);
        paint(x + 3, &mut group[3]);
        x += 4;
    }
    for dst in tail {
        paint(x, dst);
        x += 1;
    }
}

#[derive(Debug)]
pub(crate) struct GlyphLut {
    key: Option<(Color, f32, GammaParams, ColorTransfer)>,
    table: [Pixel; 256],
}

impl Default for GlyphLut {
    fn default() -> Self {
        Self {
            key: None,
            table: [[0.0; 4]; 256],
        }
    }
}

impl GlyphLut {
    pub fn get(
        &mut self,
        color: Color,
        strength: f32,
        presentation: (GammaParams, ColorTransfer),
        coverage: GlyphCoverage,
    ) -> &[Pixel; 256] {
        let key = (color, strength, presentation.0, presentation.1);
        if self.key != Some(key) {
            for (i, pixel) in self.table.iter_mut().enumerate() {
                *pixel =
                    premultiply(color.modulate_alpha(coverage.apply(i as f32 / 255.0, strength)));
            }
            self.key = Some(key);
        }
        &self.table
    }
}

pub(crate) fn glyph_row(row: &mut [Pixel], mask: &[u8], lut: &[Pixel; 256]) {
    for (dst, &alpha) in row.iter_mut().zip(mask) {
        if alpha != 0 {
            *dst = src_over(lut[alpha as usize], *dst);
        }
    }
}

#[cfg(test)]
#[test]
fn unrolled_spans_and_tails_match_scalar_ign_and_blending() {
    use crate::pixel::{dither_srgb, linear_to_srgb8, rgba8};
    for color in [
        [0.0, 0.5, 0.0, 0.5],
        [0.01, 0.05, 0.43, 1.0],
        [0.5, 0.08, 0.4, 0.6],
        [1.0, 0.0, 1.0, 1.0],
    ] {
        for root in [true, false] {
            let paint = Solid::new(color, root);
            for len in 1..17 {
                let seed = [0.18, 0.34, 0.08, 1.0];
                let mut row = [seed; 16];
                paint.fill(&mut row[..len], 32, 77);
                for (x, &dst) in row.iter().enumerate() {
                    let src = if root {
                        dither_srgb(color, 32 + x, 77)
                    } else {
                        color
                    };
                    let expected = if x < len { src_over(src, seed) } else { seed };
                    assert_eq!(dst, expected);
                    let [r, g, b, _] = dst.map(linear_to_srgb8);
                    assert_eq!(rgba8(dst), [r, g, b, 255]);
                }
            }
        }
    }
}
