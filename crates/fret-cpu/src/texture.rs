use fret_render::{
    BgImagePaint, Color, GpuBgImagePayload, Rect, TextureFit, TexturePaint, TextureSampling,
    UvRect, linear_region_uv, map_bg_image_local_to_uv, map_sprite_local_to_uv, nearest_region_uv,
};

use crate::CpuRenderError;
use crate::pixel::{Pixel, SRGB8_TO_LINEAR, lerp, linear_to_srgb, premultiply, quantize, unit};

/// How texels contribute to a sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CpuTextureFilter {
    /// Selects the nearest texel.
    Nearest,
    /// Interpolates the four surrounding texels in linear light.
    #[default]
    Linear,
}

/// How one texture axis is sampled beyond the unit interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CpuTextureAddress {
    /// Extends the edge texel beyond each boundary.
    #[default]
    ClampToEdge,
    /// Wraps coordinates to repeat the texture.
    Repeat,
    /// Alternates forward and reflected copies of the texture.
    MirrorRepeat,
}

/// Software texture sampling options. Defaults to linear filtering and clamped edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct CpuSampler {
    /// Texel filter used for each sample.
    pub filter: CpuTextureFilter,
    /// Addressing modes for the U and V axes, respectively.
    pub address: [CpuTextureAddress; 2],
}

impl CpuSampler {
    /// Selects how neighboring texels contribute to a sample.
    #[must_use]
    pub const fn with_filter(mut self, filter: CpuTextureFilter) -> Self {
        self.filter = filter;
        self
    }

    /// Sets the U and V addressing modes, in that order.
    #[must_use]
    pub const fn with_address(mut self, address: [CpuTextureAddress; 2]) -> Self {
        self.address = address;
        self
    }
}

/// A CPU texture registered by the caller, sampled in linear light.
#[derive(Debug)]
pub struct CpuTexture {
    size: [u32; 2],
    // Like the GPU's static sprite upload, store sRGB-encoded linear premultiplied RGB.
    texels: Vec<[u8; 4]>,
    sampler: CpuSampler,
}

impl CpuTexture {
    /// Uploads tightly packed straight sRGB RGBA8 texels in top-to-bottom row order.
    pub fn from_rgba8(width: u32, height: u32, bytes: &[u8]) -> Result<Self, CpuRenderError> {
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|len| len.checked_mul(4));
        if width == 0 || height == 0 || len != Some(bytes.len()) {
            return Err(CpuRenderError::InvalidTexture);
        }
        let decode = &*SRGB8_TO_LINEAR;
        let texels = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&[r, g, b, a]| {
                let encode = |s: u8| {
                    if a == 255 {
                        s
                    } else {
                        quantize(linear_to_srgb(decode[s as usize] * (f32::from(a) / 255.0)))
                    }
                };
                [encode(r), encode(g), encode(b), a]
            })
            .collect();
        Ok(Self {
            size: [width, height],
            texels,
            sampler: CpuSampler::default(),
        })
    }

    /// Selects the sampler used when drawing this texture.
    #[must_use]
    pub fn with_sampler(mut self, sampler: CpuSampler) -> Self {
        self.sampler = sampler;
        self
    }

    /// Returns the width and height in texels.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    fn sample(&self, uv: [f32; 2], sampler: CpuSampler) -> Pixel {
        let coords = std::array::from_fn(|axis| {
            let value = uv[axis];
            let extent = self.size[axis] as f32;
            let pixel = value * extent;
            if sampler.filter == CpuTextureFilter::Nearest && pixel.abs() < 2_147_483_520.0 {
                return pixel;
            }
            let value = match sampler.address[axis] {
                CpuTextureAddress::ClampToEdge => value.clamp(0.0, 1.0),
                CpuTextureAddress::Repeat => value % 1.0,
                CpuTextureAddress::MirrorRepeat => value % 2.0,
            };
            value * extent
        });
        let decode = &*SRGB8_TO_LINEAR;
        let texel = |coords: [i64; 2]| {
            let [x, y] = std::array::from_fn(|axis| {
                let extent = i64::from(self.size[axis]);
                (match sampler.address[axis] {
                    CpuTextureAddress::Repeat => coords[axis].rem_euclid(extent),
                    CpuTextureAddress::MirrorRepeat => {
                        // Resolve the texel first so an exact edge reflects like the GPU sampler.
                        let tile = coords[axis].rem_euclid(2 * extent);
                        tile.min(2 * extent - 1 - tile)
                    }
                    CpuTextureAddress::ClampToEdge => coords[axis].clamp(0, extent - 1),
                }) as usize
            });
            let [r, g, b, a] = self.texels[y * self.size[0] as usize + x];
            [
                decode[r as usize],
                decode[g as usize],
                decode[b as usize],
                f32::from(a) / 255.0,
            ]
        };
        if sampler.filter == CpuTextureFilter::Nearest {
            return texel(coords.map(|value| value.floor() as i64));
        }
        let [x, y] = coords.map(|value| value - 0.5);
        let (left, top) = (x.floor() as i64, y.floor() as i64);
        let (dx, dy) = (x - left as f32, y - top as f32);
        let row = |y| lerp(texel([left, y]), texel([left + 1, y]), dx);
        lerp(row(top), row(top + 1), dy)
    }
}

pub(crate) struct Sprite<'a> {
    pub texture: &'a CpuTexture,
    pub bounds: Rect,
    pub uv: UvRect,
    pub tint: Color,
    pub paint: TexturePaint,
    pub fit: TextureFit,
    pub external: bool,
}

impl Sprite<'_> {
    pub(crate) fn sample(&self, point: [f32; 2]) -> Pixel {
        let size = self.texture.size().map(|value| value as f32);
        let mut sampler = self.texture.sampler;
        let mut paint = self.paint;
        if paint.sampling == TextureSampling::Nearest || sampler.filter == CpuTextureFilter::Nearest
        {
            paint.sampling = TextureSampling::Nearest;
            sampler.filter = CpuTextureFilter::Nearest;
        }
        let uv = if self.external {
            let [x, y] = point;
            let unit = [
                (x - self.bounds.x) / self.bounds.width,
                (y - self.bounds.y) / self.bounds.height,
            ];
            self.uv.interpolate(unit)
        } else {
            let Some(uv) =
                map_sprite_local_to_uv(point, self.bounds, self.uv, self.fit, size, paint, false)
            else {
                return [0.0; 4];
            };
            uv
        };
        if !uv.into_iter().all(f32::is_finite) {
            return [0.0; 4];
        }
        let uv = if self.external {
            match paint.sampling {
                TextureSampling::Linear => linear_region_uv(uv, self.uv, size),
                TextureSampling::Nearest => nearest_region_uv(uv, self.uv, size),
            }
        } else {
            uv
        };
        let texel = self.texture.sample(uv, sampler);
        let tint = premultiply(self.tint);
        std::array::from_fn(|i| texel[i] * tint[i])
    }

    pub(crate) fn sample_bg_image(
        &self,
        point: [f32; 2],
        payload: &GpuBgImagePayload,
        paint: BgImagePaint,
    ) -> Pixel {
        let size = self.texture.size().map(|value| value as f32);
        let Some(uv) = map_bg_image_local_to_uv(point, self.bounds, size, payload, paint.rtl())
        else {
            return [0.0; 4];
        };
        let filter = if payload.modes_packed.to_le_bytes()[2] == 1 {
            CpuTextureFilter::Nearest
        } else {
            CpuTextureFilter::Linear
        };
        let texel = self.texture.sample(
            uv,
            CpuSampler {
                filter,
                address: [CpuTextureAddress::ClampToEdge; 2],
            },
        );
        let opacity = unit(paint.opacity());
        std::array::from_fn(|i| texel[i] * payload.tint_rgba[i] * opacity)
    }
}

#[cfg(test)]
mod upload_tests {
    use super::*;
    use crate::pixel::{filter, rgba8};
    use fret_render::ColorMatrix;

    #[test]
    fn sprite_upload_matches_gpu_for_every_channel_and_alpha() {
        let input: Vec<_> = (0..=255u8)
            .flat_map(|a| (0..=255u8).flat_map(move |s| [s, s, s, a]))
            .collect();
        let texture = CpuTexture::from_rgba8(256, 256, &input).unwrap();
        for (&[s, _, _, a], actual) in input.as_chunks::<4>().0.iter().zip(texture.texels) {
            let linear = Color::from_srgb8(s, 0, 0, 255).r * (f32::from(a) / 255.0);
            let code = quantize(linear_to_srgb(linear));
            assert_eq!(actual, [code, code, code, a], "s={s} a={a}");
        }
    }

    #[test]
    fn contrast_amplifies_upload_rounding() {
        let texture = CpuTexture::from_rgba8(1, 1, &[183, 0, 0, 188]).unwrap();
        let alpha = 188.0 / 255.0;
        let code = quantize(linear_to_srgb(SRGB8_TO_LINEAR[183] * alpha));
        let expected = [SRGB8_TO_LINEAR[code as usize], 0.0, 0.0, alpha];
        let contrast = |pixel| rgba8(filter(pixel, &ColorMatrix::contrast(4.0), 1.0));
        assert_eq!(
            contrast(texture.sample([0.5; 2], texture.sampler)),
            contrast(expected)
        );
    }
}
