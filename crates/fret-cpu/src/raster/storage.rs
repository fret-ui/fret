use super::*;
use crate::Pixels;
use crate::pixel;
#[cfg(not(target_arch = "wasm32"))]
use crate::pixel::{LINEAR16_TO_SRGB8, div65535, pixel16, src_over_u16};

/// Compile the draw loop for each storage type. Geometry, sampling, clipping
/// and coverage stay in the same coordinate system and arithmetic order.
pub(super) trait Storage: Copy + Default {
    fn convert(c: Pixel) -> Self;
    fn to_pixel(self) -> Pixel;
    fn over(src: Pixel, dst: Self) -> Self;
    fn fill(row: &mut [Self], fill: Solid, x: usize, y: usize);
    fn glyph(row: &mut [Self], mask: &[u8], lut: &[Self; 256], coverage: Option<&mut [f32]>);
    fn backdrop(
        blur: &mut Blur,
        canvas: &mut Canvas<Self>,
        pixels: PixelRect,
        radius: usize,
        saturation: f32,
        weight: impl Fn(i64, i64) -> f32,
    );
    fn material_backdrop(
        blur: &mut Blur,
        canvas: &mut Canvas<Self>,
        pixels: PixelRect,
        radius: usize,
        sample: impl FnMut(i64, i64, Pixel, Pixel) -> Pixel,
    );
    fn write(row: &[Self], pixels: &mut Pixels<'_>, start: usize, format: CpuPixelFormat);
    fn encoded(self, format: CpuPixelFormat) -> [u8; 4];
}

impl Storage for Pixel {
    fn convert(c: Pixel) -> Self {
        c
    }
    fn to_pixel(self) -> Pixel {
        self
    }
    fn over(src: Pixel, dst: Self) -> Self {
        src_over(src, dst)
    }
    fn fill(row: &mut [Self], fill: Solid, x: usize, y: usize) {
        fill.fill(row, x, y);
    }
    fn glyph(row: &mut [Self], mask: &[u8], lut: &[Self; 256], coverage: Option<&mut [f32]>) {
        span::glyph_row(row, mask, lut);
        if let Some(coverage) = coverage {
            for (c, &alpha) in coverage.iter_mut().zip(mask) {
                *c += lut[alpha as usize][3] * (1.0 - *c);
            }
        }
    }
    fn backdrop(
        blur: &mut Blur,
        canvas: &mut Canvas<Self>,
        pixels: PixelRect,
        radius: usize,
        saturation: f32,
        weight: impl Fn(i64, i64) -> f32,
    ) {
        let Canvas {
            pixels: dst,
            rect,
            seeded,
            coverage,
        } = canvas;
        blur.apply(dst, *rect, pixels, radius, |x, y, filtered, dst| {
            let weight = weight(x, y);
            if weight > 0.0 {
                *dst = lerp(*dst, saturate(filtered, saturation), weight);
                if *seeded {
                    let c = &mut coverage[rect.index(x, y)];
                    *c += weight * (1.0 - *c);
                }
            }
        });
    }
    fn material_backdrop(
        blur: &mut Blur,
        canvas: &mut Canvas<Self>,
        pixels: PixelRect,
        radius: usize,
        mut sample: impl FnMut(i64, i64, Pixel, Pixel) -> Pixel,
    ) {
        let Canvas {
            pixels: dst,
            rect,
            seeded,
            coverage,
        } = canvas;
        blur.apply(dst, *rect, pixels, radius, |x, y, filtered, dst| {
            let source = sample(x, y, filtered, *dst);
            if source[3] > 0.0 {
                if *seeded {
                    let c = &mut coverage[rect.index(x, y)];
                    *c += source[3] * (1.0 - *c);
                }
                *dst = src_over(source, *dst);
            }
        });
    }
    fn encoded(self, format: CpuPixelFormat) -> [u8; 4] {
        pixel::encode_bytes(self, format)
    }
    fn write(row: &[Self], pixels: &mut Pixels<'_>, start: usize, format: CpuPixelFormat) {
        match pixels {
            Pixels::Words(p) => {
                for (dst, &c) in p[start / 4..].iter_mut().zip(row) {
                    *dst = pixel::xrgb(c);
                }
            }
            Pixels::Bytes(p) => {
                for (dst, &c) in p[start..].as_chunks_mut::<4>().0.iter_mut().zip(row) {
                    *dst = pixel::encode_bytes(c, format);
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Storage for Pixel16 {
    fn convert(c: Pixel) -> Self {
        pixel16(c)
    }
    fn to_pixel(self) -> Pixel {
        self.map(|v| f32::from(v) * (1.0 / 65535.0))
    }
    fn over(src: Pixel, dst: Self) -> Self {
        src_over_u16(pixel16(src), dst)
    }
    fn fill(row: &mut [Self], fill: Solid, x: usize, y: usize) {
        fill.fill_u16(row, x, y);
    }
    fn glyph(row: &mut [Self], mask: &[u8], lut: &[Self; 256], _: Option<&mut [f32]>) {
        span::glyph_row_u16(row, mask, lut);
    }
    fn backdrop(
        blur: &mut Blur,
        canvas: &mut Canvas<Self>,
        pixels: PixelRect,
        radius: usize,
        saturation: f32,
        weight: impl Fn(i64, i64) -> f32,
    ) {
        blur.apply_u16(
            &mut canvas.pixels,
            canvas.rect,
            pixels,
            radius,
            |x, y, filtered, dst| {
                let w = weight(x, y);
                if w <= 0.0 {
                    return;
                }
                if saturation == 1.0 {
                    let w = (w * 65535.0 + 0.5) as u32;
                    *dst = std::array::from_fn(|i| {
                        div65535(u32::from(dst[i]) * (65535 - w) + u32::from(filtered[i]) * w)
                    });
                } else {
                    let linear = |p: Pixel16| p.map(|v| f32::from(v) * (1.0 / 65535.0));
                    *dst = pixel16(lerp(
                        linear(*dst),
                        saturate(linear(filtered), saturation),
                        w,
                    ));
                }
            },
        );
    }
    fn material_backdrop(
        blur: &mut Blur,
        canvas: &mut Canvas<Self>,
        pixels: PixelRect,
        radius: usize,
        mut sample: impl FnMut(i64, i64, Pixel, Pixel) -> Pixel,
    ) {
        blur.apply_u16(
            &mut canvas.pixels,
            canvas.rect,
            pixels,
            radius,
            |x, y, filtered, dst| {
                let linear = filtered.map(|v| f32::from(v) * (1.0 / 65535.0));
                let raw_linear = dst.map(|v| f32::from(v) * (1.0 / 65535.0));
                let source = sample(x, y, linear, raw_linear);
                if source[3] > 0.0 {
                    *dst = src_over_u16(pixel16(source), *dst);
                }
            },
        );
    }
    fn encoded(self, format: CpuPixelFormat) -> [u8; 4] {
        let [r, g, b] = rgb(&LINEAR16_TO_SRGB8, self);
        match format {
            CpuPixelFormat::Rgba8Srgb => [r, g, b, 255],
            CpuPixelFormat::Bgra8Srgb | CpuPixelFormat::Bgrx8Srgb => [b, g, r, 255],
            CpuPixelFormat::Xrgb8888 => u32::from_be_bytes([0, r, g, b]).to_ne_bytes(),
        }
    }
    fn write(row: &[Self], pixels: &mut Pixels<'_>, start: usize, format: CpuPixelFormat) {
        let table = &**LINEAR16_TO_SRGB8;
        let word = |c| {
            let [r, g, b] = rgb(table, c);
            u32::from_be_bytes([0, r, g, b])
        };
        match pixels {
            Pixels::Words(p) => {
                for (dst, &c) in p[start / 4..].iter_mut().zip(row) {
                    *dst = word(c);
                }
            }
            Pixels::Bytes(p) => {
                let pairs = p[start..].as_chunks_mut::<4>().0.iter_mut().zip(row);
                match format {
                    CpuPixelFormat::Rgba8Srgb => {
                        for (dst, &c) in pairs {
                            let [r, g, b] = rgb(table, c);
                            *dst = [r, g, b, 255];
                        }
                    }
                    CpuPixelFormat::Bgra8Srgb | CpuPixelFormat::Bgrx8Srgb => {
                        for (dst, &c) in pairs {
                            let [r, g, b] = rgb(table, c);
                            *dst = [b, g, r, 255];
                        }
                    }
                    CpuPixelFormat::Xrgb8888 => {
                        for (dst, &c) in pairs {
                            *dst = word(c).to_ne_bytes();
                        }
                    }
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[inline]
fn rgb(table: &[u8; 65536], [r, g, b, _]: Pixel16) -> [u8; 3] {
    [table[r as usize], table[g as usize], table[b as usize]]
}

impl Band<'_> {
    fn offset(&self, x: i64, y: i64) -> usize {
        (y as usize - self.y0) * self.stride + (x as usize - self.x0) * 4
    }
    pub(super) fn output<P: Storage>(&mut self, canvas: &Canvas<P>, rect: PixelRect) {
        for y in rect.y0..rect.y1 {
            let i = canvas.rect.index(rect.x0, y);
            let start = self.offset(rect.x0, y);
            P::write(
                &canvas.pixels[i..i + rect.width()],
                &mut self.pixels,
                start,
                self.format,
            );
        }
    }
    pub(super) fn uniform(&mut self, rect: PixelRect, encoded: [u8; 4]) {
        for y in rect.y0..rect.y1 {
            let start = self.offset(rect.x0, y);
            match &mut self.pixels {
                Pixels::Words(p) => {
                    p[start / 4..][..rect.width()].fill(u32::from_ne_bytes(encoded))
                }
                Pixels::Bytes(p) => p[start..][..rect.width() * 4]
                    .as_chunks_mut::<4>()
                    .0
                    .fill(encoded),
            }
        }
    }
}
