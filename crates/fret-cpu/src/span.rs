//! Contiguous runs of premultiplied linear pixels.
use crate::pixel::{Pixel, dither, dither_amp, ign, premultiply, rgba8, src_over};
#[cfg(not(target_arch = "wasm32"))]
use crate::pixel::{Pixel16, pixel16, src_over_u16};
use fret_render::{
    Color, ColorTransfer,
    glyph::{GammaParams, GlyphCoverage},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Dither {
    Off,
    Output,
    // A later blend can amplify differences hidden by sRGB quantization.
    Blended,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Solid {
    pub color: Pixel,
    pub amp: [f32; 3],
}

impl Solid {
    pub fn new(color: Pixel, mode: Dither) -> Self {
        let mut amp = if mode != Dither::Off {
            dither_amp(color)
        } else {
            [0.0; 3]
        };
        if mode == Dither::Output
            && color[3] == 1.0
            && rgba8(dither(color, amp, -1.0)) == rgba8(dither(color, amp, 1.0))
        {
            amp = [0.0; 3];
        }
        Self { color, amp }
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
    #[cfg(not(target_arch = "wasm32"))]
    #[inline]
    pub fn fill_u16(self, row: &mut [Pixel16], x: usize, y: usize) {
        let src = pixel16(self.color);
        match (self.amp == [0.0; 3], self.color[3] == 1.0) {
            (true, true) => row.fill(src),
            (true, false) => unroll(row, |_, dst| *dst = src_over_u16(src, *dst)),
            (false, true) => unroll(row, |i, dst| {
                *dst = pixel16(dither(self.color, self.amp, ign(x + i, y)))
            }),
            (false, false) => unroll(row, |i, dst| {
                *dst = src_over_u16(pixel16(dither(self.color, self.amp, ign(x + i, y))), *dst)
            }),
        }
    }
}

#[inline]
fn unroll<P>(row: &mut [P], mut paint: impl FnMut(usize, &mut P)) {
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
pub(crate) struct GlyphLut<P = Pixel> {
    key: Option<(Color, f32, GammaParams, ColorTransfer)>,
    table: [P; 256],
}

impl<P: Default + Copy> Default for GlyphLut<P> {
    fn default() -> Self {
        Self {
            key: None,
            table: [P::default(); 256],
        }
    }
}

impl<P> GlyphLut<P> {
    pub fn get(
        &mut self,
        color: Color,
        strength: f32,
        presentation: (GammaParams, ColorTransfer),
        coverage: GlyphCoverage,
        convert: impl Fn(Pixel) -> P,
    ) -> &[P; 256] {
        let key = (color, strength, presentation.0, presentation.1);
        if self.key != Some(key) {
            for (i, pixel) in self.table.iter_mut().enumerate() {
                *pixel = convert(premultiply(
                    color.modulate_alpha(coverage.apply(i as f32 / 255.0, strength)),
                ));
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

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type GlyphLut16 = GlyphLut<Pixel16>;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn glyph_row_u16(row: &mut [Pixel16], mask: &[u8], lut: &[Pixel16; 256]) {
    for (dst, &alpha) in row.iter_mut().zip(mask) {
        *dst = src_over_u16(lut[alpha as usize], *dst);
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
            let paint = Solid::new(color, if root { Dither::Output } else { Dither::Off });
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

#[cfg(test)]
#[test]
fn solid_dither_elision_follows_encoded_endpoints_even_on_the_linear_toe() {
    for code in 0..=255 {
        let c = premultiply(Color::from_srgb8(code, code, code, 255));
        let solid = Solid::new(c, Dither::Output);
        let amp = dither_amp(c);
        // Very dark values can land exactly on a half-code threshold.
        let flat = rgba8(dither(c, amp, -1.0)) == rgba8(dither(c, amp, 1.0));
        assert_eq!(solid.amp == [0.0; 3], flat, "{code}");
        if !flat {
            continue;
        }
        let mut row = [[0; 4]; 17];
        solid.fill_u16(&mut row, 9, 2);
        assert_eq!(row, [pixel16(c); 17]);
    }
    let mid = crate::pixel::srgb_to_linear(40.5 / 255.0);
    let mut row = [[0.0; 4]; 32];
    Solid::new([mid, mid, mid, 1.0], Dither::Output).fill(&mut row, 0, 5);
    for code in [40, 41] {
        assert!(row.iter().any(|&p| rgba8(p)[0] == code));
    }
}
