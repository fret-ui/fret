use std::sync::LazyLock;

use fret_render::{BlendMode, Color, ColorMatrix};

/// Premultiplied linear RGBA.
pub(crate) type Pixel = [f32; 4];

#[inline]
pub(crate) fn unit(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

#[inline]
pub(crate) fn premultiply(color: Color) -> Pixel {
    let [r, g, b, a] = color.to_array();
    let a = unit(a);
    let channel = |v: f32| if v.is_finite() { v * a } else { 0.0 };
    [channel(r), channel(g), channel(b), a]
}

#[inline]
pub(crate) fn unpremultiply([r, g, b, a]: Pixel) -> Color {
    if a > 0.0 && a.is_finite() {
        let channel = |v: f32| {
            let out = v / a;
            if out.is_finite() { out } else { 0.0 }
        };
        Color::from_linear(channel(r), channel(g), channel(b), a)
    } else {
        Color::TRANSPARENT
    }
}

#[inline]
pub(crate) fn scale(pixel: Pixel, weight: f32) -> Pixel {
    pixel.map(|v| v * weight)
}

#[inline]
pub(crate) fn src_over(src: Pixel, dst: Pixel) -> Pixel {
    let keep = 1.0 - src[3];
    std::array::from_fn(|i| src[i] + dst[i] * keep)
}

#[inline]
pub(crate) fn lerp(from: Pixel, to: Pixel, weight: f32) -> Pixel {
    std::array::from_fn(|i| from[i] + (to[i] - from[i]) * weight)
}

pub(crate) fn blend(src: Pixel, dst: Pixel, mode: BlendMode) -> Pixel {
    let mut combined = src_over(src, dst);
    match mode {
        BlendMode::SrcOver => return combined,
        BlendMode::DstIn => return scale(dst, src[3]),
        BlendMode::DstOut => return scale(dst, 1.0 - src[3]),
        BlendMode::SrcIn => return scale(src, dst[3]),
        BlendMode::Darken if src[3] == 0.0 => return dst,
        BlendMode::Subtract => combined[3] = dst[3],
        _ => {}
    }
    for i in 0..3 {
        let (s, d) = (src[i], dst[i]);
        let mask = s.max(0.0).min(src[3]);
        combined[i] = match mode {
            BlendMode::Multiply => d * (1.0 - src[3] + mask) + s * (1.0 - dst[3]),
            BlendMode::Screen => d * (1.0 - mask) + s,
            BlendMode::Additive => s + d,
            BlendMode::Darken => s.min(d),
            BlendMode::Lighten => s.max(d),
            BlendMode::Subtract => d - s,
            BlendMode::Difference => d + s - 2.0 * (src[3] * d).min(dst[3] * s),
            BlendMode::Exclusion => d + s - 2.0 * s * d,
            BlendMode::SrcOver | BlendMode::DstIn | BlendMode::DstOut | BlendMode::SrcIn => {
                unreachable!()
            }
        };
    }
    combined
}

pub(crate) fn filter(pixel: Pixel, matrix: &ColorMatrix, clip: f32) -> Pixel {
    let [r, g, b, a] = pixel;
    let straight = if a > 0.0 {
        [r / a, g / a, b / a, a]
    } else {
        [0.0; 4]
    };
    let [r, g, b, alpha] = matrix.rows.map(|row| {
        let [r, g, b, a] = straight;
        row[0] * r + row[1] * g + row[2] * b + row[3] * a + row[4]
    });
    let alpha = unit(alpha);
    let old = a.max(0.0).min(alpha);
    premultiply(Color::from_linear(
        r,
        g,
        b,
        (old + (alpha - old) * clip).min(clip),
    ))
}

pub(crate) fn saturate([r, g, b, a]: Pixel, saturation: f32) -> Pixel {
    if saturation == 1.0 {
        return [r, g, b, a];
    }
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    lerp([luma, luma, luma, a], [r, g, b, a], saturation)
}

pub(crate) fn srgb_to_linear(value: f32) -> f32 {
    if value <= 0.04045 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

pub(crate) fn linear_to_srgb(value: f32) -> f32 {
    if value <= 0.003_130_8 {
        12.92 * value
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

pub(crate) static SRGB8_TO_LINEAR: LazyLock<[f32; 256]> =
    LazyLock::new(|| std::array::from_fn(|i| srgb_to_linear(i as f32 / 255.0)));

// Index by exponent and six high mantissa bits, using seven for [0.5, 1).
// Concavity bounds each bucket's code span by its left derivative times
// its width. The worst cases are 112.1 * 0.25^(1/2.4) / 64 < 0.984 and
// 112.1 * 0.5^(1/2.4) / 128 < 0.657. Thus each has at most one transition.
// Pack the base code and first offset rounding up (or the bucket width).
const BASE: u32 = (127 - 11) << 23;
const HALF: u32 = 0.5f32.to_bits();
const SPLIT: usize = 10 * 64;
static ENCODE: [u32; SPLIT + 129] = {
    let mut table = [0; SPLIT + 129];
    let mut code = 2;
    let mut i = 0;
    let mut start = BASE;
    while i < table.len() {
        let width = if i < SPLIT { 1 << 17 } else { 1 << 16 };
        let mut lo = 0;
        let mut hi = width;
        // Invert the half-code threshold at compile time. Compare x^5
        // with y^12 for the 2.4 power to avoid a libm dependency.
        let mid = (code as f64 + 0.5) / 255.0;
        let y = (mid + 0.055) / 1.055;
        let cube = y * y * y;
        while lo < hi {
            let offset = (lo + hi) / 2;
            let x = f32::from_bits(start + offset) as f64;
            let below = if mid <= 0.04045 {
                x * 12.92 < mid
            } else {
                x * x * x * x * x < cube * cube * cube * cube
            };
            if below {
                lo = offset + 1;
            } else {
                hi = offset;
            }
        }
        table[i] = (lo << 8) | code;
        if lo < width {
            code += 1;
        }
        start += width;
        i += 1;
    }
    table
};

#[inline]
pub(crate) fn linear_to_srgb8(value: f32) -> u8 {
    if value < f32::from_bits(BASE) {
        return quantize(value * 12.92);
    }
    if value >= 1.0 {
        return 255;
    }
    if value.is_nan() {
        return 0;
    }
    let bits = value.to_bits();
    let (index, offset) = if bits < HALF {
        (((bits - BASE) >> 17) as usize, bits & 0x1ffff)
    } else {
        (SPLIT + ((bits - HALF) >> 16) as usize, bits & 0xffff)
    };
    let entry = ENCODE[index];
    entry as u8 + u8::from(offset >= entry >> 8)
}

/// Constant part of the framebuffer-space IGN step in `fret_dither_sdr`.
#[inline]
pub(crate) fn dither_amp([r, g, b, a]: Pixel) -> [f32; 3] {
    if a <= 0.0 {
        return [0.0; 3];
    }
    let scale = a * (0.5 / 255.0);
    [r, g, b].map(|channel| {
        let step = (1.4 * unit(channel / a).sqrt()).max(1.0 / 12.92);
        let room = channel.min(a - channel).max(0.0);
        room.min(step * scale)
    })
}

#[inline]
pub(crate) fn ign(x: usize, y: usize) -> f32 {
    let noise = (52.982_918_f32
        * (x as f32)
            .mul_add(0.067_110_56, y as f32 * 0.005_837_15)
            .fract())
    .fract();
    2.0 * noise - 1.0
}

#[inline]
pub(crate) fn dither([r, g, b, a]: Pixel, [dr, dg, db]: [f32; 3], noise: f32) -> Pixel {
    [r + noise * dr, g + noise * dg, b + noise * db, a]
}

#[inline]
pub(crate) fn dither_srgb(color: Pixel, x: usize, y: usize) -> Pixel {
    if color[3] <= 0.0 {
        return color;
    }
    dither(color, dither_amp(color), ign(x, y))
}

pub(crate) fn quantize(value: f32) -> u8 {
    (255.0 * unit(value)).round() as u8
}

#[inline]
pub(crate) fn rgba8([r, g, b, a]: Pixel) -> [u8; 4] {
    if a == 1.0 {
        // Include white via a sentinel bucket. The high bit range switches
        // mantissa precision independently for each channel of mixed colors.
        let bits = [r, g, b].map(|x| x.to_bits().wrapping_sub(BASE));
        if bits[0].max(bits[1]).max(bits[2]) <= 1.0f32.to_bits() - BASE {
            let [r, g, b] = bits.map(|v| {
                let high = u32::from(v >= HALF - BASE);
                let index = (v >> (17 - high)) - high * SPLIT as u32;
                let entry = ENCODE[index as usize];
                entry as u8 + u8::from(v & (0x1ffff >> high) >= entry >> 8)
            });
            return [r, g, b, 255];
        }
        return [
            linear_to_srgb8(r),
            linear_to_srgb8(g),
            linear_to_srgb8(b),
            255,
        ];
    }
    let alpha = quantize(a);
    if alpha == 0 {
        return [0; 4];
    }
    let encode = |v: f32| linear_to_srgb8(v / a);
    [encode(r), encode(g), encode(b), alpha]
}

pub(crate) fn xrgb([r, g, b, _]: Pixel) -> u32 {
    u32::from_be_bytes([
        0,
        linear_to_srgb8(r),
        linear_to_srgb8(g),
        linear_to_srgb8(b),
    ])
}

pub(crate) fn encode_bytes(color: Pixel, format: crate::CpuPixelFormat) -> [u8; 4] {
    use crate::CpuPixelFormat::*;
    match format {
        Rgba8Srgb => rgba8(color),
        Bgra8Srgb => {
            let [r, g, b, a] = rgba8(color);
            [b, g, r, a]
        }
        Bgrx8Srgb => {
            let [_, r, g, b] = xrgb(color).to_be_bytes();
            [b, g, r, 255]
        }
        Xrgb8888 => xrgb(color).to_ne_bytes(),
    }
}

/// Premultiplied linear UNORM16. Only used with a proven opaque base.
pub(crate) type Pixel16 = [u16; 4];

#[inline]
pub(crate) fn pixel16(p: Pixel) -> Pixel16 {
    p.map(|v| (v * 65535.0 + 0.5) as u16)
}

#[cfg(not(target_arch = "wasm32"))]
#[inline]
pub(crate) fn div65535(x: u32) -> u16 {
    let biased = x + 32768;
    ((biased + (biased >> 16)) >> 16) as u16
}

#[cfg(not(target_arch = "wasm32"))]
#[inline]
pub(crate) fn src_over_u16(src: Pixel16, dst: Pixel16) -> Pixel16 {
    let keep = u32::from(!src[3]);
    // Encoded texture texels can round just above alpha.
    std::array::from_fn(|i| src[i].saturating_add(div65535(u32::from(dst[i]) * keep)))
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) static LINEAR16_TO_SRGB8: LazyLock<Box<[u8; 65536]>> = LazyLock::new(|| {
    (0..65536)
        .map(|v| quantize(linear_to_srgb(v as f32 / 65535.0)))
        .collect::<Vec<_>>()
        .into_boxed_slice()
        .try_into()
        .unwrap()
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn srgb8_is_monotone_and_within_one_code_for_every_unit_float() {
        for (code, &value) in SRGB8_TO_LINEAR.iter().enumerate() {
            assert_eq!(linear_to_srgb8(value), code as u8);
        }
        assert_eq!(linear_to_srgb8(f32::NAN), 0);
        assert_eq!(linear_to_srgb8(f32::NEG_INFINITY), 0);
        assert_eq!(linear_to_srgb8(f32::INFINITY), 255);
        // Nonnegative IEEE-754 patterns are already in numeric order.
        let mut previous = 0;
        let mut differences = 0;
        for bits in 0..=1.0f32.to_bits() {
            let value = f32::from_bits(bits);
            let code = linear_to_srgb8(value);
            let reference = quantize(linear_to_srgb(value));
            assert!(code >= previous && code - previous <= 1, "{value}");
            assert!(code.abs_diff(reference) <= 1, "{value}");
            differences += u32::from(code != reference);
            previous = code;
        }
        println!(
            "{differences} one-code differences across {} unit floats",
            1.0f32.to_bits() + 1
        );
        assert!(
            differences < (1.0f32.to_bits() - BASE) / 1000,
            "{differences}"
        );
    }

    #[test]
    fn ign_spans_adjacent_srgb_levels_and_preserves_alpha_and_endpoints() {
        let mid = srgb_to_linear(40.5 / 255.0);
        let source = premultiply(Color::from_linear(mid, 1.0, 0.0, 0.5));
        let mut seen = [false; 2];
        for x in 0..32 {
            let actual = dither_srgb(source, x, 5);
            let [red, green, blue, alpha] = rgba8(actual);
            assert_eq!([green, blue, alpha], [255, 0, 128]);
            assert_eq!(actual[3], source[3]);
            assert!((40..=41).contains(&red));
            seen[usize::from(red - 40)] = true;
            assert_eq!(dither_srgb([0.0; 4], x, 5), [0.0; 4]);
        }
        assert_eq!(seen, [true; 2]);
    }
}

#[cfg(test)]
#[test]
fn unorm_products_transitions_and_srgb_table_cover_the_entire_domain() {
    let max = u32::from(u16::MAX);
    for a in 0..=max {
        let v = a as f32 / 65535.0;
        assert_eq!(LINEAR16_TO_SRGB8[a as usize], quantize(linear_to_srgb(v)));
        let [r, g, b, _] = rgba8([v, 1.0 - v, 1.0, 1.0]);
        assert_eq!(
            [r, g, b],
            [linear_to_srgb8(v), linear_to_srgb8(1.0 - v), 255]
        );
        for b in [0, 1, 2, 255, 32767, 32768, 65534, max, a, max - a] {
            let n = a * b;
            assert_eq!(u32::from(div65535(n)), (n + 32767) / max);
            let src = [a as u16, 0, 0, a as u16];
            let dst = [b as u16, b as u16, 0, 65535];
            let keep = ((b * (max - a) + 32767) / max) as u16;
            assert_eq!(src_over_u16(src, dst), [a as u16 + keep, keep, 0, 65535]);
        }
        if a < max {
            let edge = a * max + 32768;
            assert_eq!(u32::from(div65535(edge - 1)), a);
            assert_eq!(u32::from(div65535(edge)), a + 1);
        }
    }
}
