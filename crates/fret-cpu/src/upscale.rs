//! Zero-allocation integer nearest-neighbor upscaling and letterbox blit for pixel-art canvases.

use fret_render::Color;

use crate::{CpuPixelFormat, CpuRenderError, CpuTarget, Pixels, pixel, validate_target};

/// Blits a low-resolution pixel canvas into a full destination [`CpuTarget`] using the largest
/// whole-number integer scale `k >= 1` that fits inside `dst`, centering the upscaled canvas
/// and filling any letterbox/pillarbox margins with `letterbox_color` (linear RGBA).
///
/// Supports arbitrary combinations of [`CpuPixelFormat`] with zero heap allocations:
/// - Same-format blits copy pixels directly without float conversion.
/// - Alpha-bearing sources (`Rgba8Srgb`, `Bgra8Srgb`) blitted into opaque targets (`Xrgb8888`,
///   `Bgrx8Srgb`) are composited over black in linear light, matching [`crate::CpuUiRenderer`].
/// - An empty `src` canvas (`width == 0 || height == 0`) clears `dst` with `letterbox_color`
///   and returns `(0, [0, 0], [0, 0])`.
///
/// Returns `(scale, [offset_x, offset_y], [scaled_w, scaled_h])` in destination physical pixels.
///
/// # Errors
/// Returns [`CpuRenderError::InvalidTarget`] if either target fails validation or if a
/// non-empty `src` is larger than `dst` in either dimension (cannot fit at `scale >= 1`).
pub fn blit_integer_upscale(
    src: &CpuTarget<'_>,
    dst: &mut CpuTarget<'_>,
    letterbox_color: Color,
) -> Result<(u32, [u32; 2], [u32; 2]), CpuRenderError> {
    let _ = validate_target(src)?;
    let _ = validate_target(dst)?;

    if dst.width == 0 || dst.height == 0 {
        return Ok((0, [0, 0], [0, 0]));
    }

    let clear_pixel = pixel::encode_bytes(pixel::premultiply(letterbox_color), dst.format);
    if src.width == 0 || src.height == 0 {
        for y in 0..dst.height as usize {
            fill_row_span(dst, y, 0, dst.width as usize, clear_pixel);
        }
        return Ok((0, [0, 0], [0, 0]));
    }

    let scale = (dst.width / src.width).min(dst.height / src.height);
    if scale == 0 {
        return Err(CpuRenderError::InvalidTarget);
    }

    let scaled_w = src.width * scale;
    let scaled_h = src.height * scale;
    let offset_x = (dst.width - scaled_w) / 2;
    let offset_y = (dst.height - scaled_h) / 2;

    // Fill letterbox (top/bottom) rows.
    for y in 0..offset_y {
        fill_row_span(dst, y as usize, 0, dst.width as usize, clear_pixel);
    }
    for y in (offset_y + scaled_h)..dst.height {
        fill_row_span(dst, y as usize, 0, dst.width as usize, clear_pixel);
    }

    let same_format = src.format == dst.format;
    let scale_usize = scale as usize;
    let src_w = src.width as usize;
    let dst_w = dst.width as usize;
    let off_x = offset_x as usize;
    let right_start = off_x + scaled_w as usize;

    for sy in 0..src.height as usize {
        let first_dy = offset_y as usize + sy * scale_usize;

        // Fill left/right pillarbox margins on the first expanded row.
        if off_x > 0 {
            fill_row_span(dst, first_dy, 0, off_x, clear_pixel);
        }
        if right_start < dst_w {
            fill_row_span(dst, first_dy, right_start, dst_w, clear_pixel);
        }

        // Horizontally expand one source row into `first_dy`.
        for sx in 0..src_w {
            let packed = if same_format {
                read_raw_pixel(src, sx, sy)
            } else {
                convert_pixel(read_raw_pixel(src, sx, sy), src.format, dst.format)
            };
            let dx0 = off_x + sx * scale_usize;
            fill_row_span(dst, first_dy, dx0, dx0 + scale_usize, packed);
        }

        // Vertically duplicate the complete row (including pillarbox bars) `scale - 1` times.
        for dup in 1..scale_usize {
            copy_full_row(dst, first_dy, first_dy + dup);
        }
    }

    Ok((scale, [offset_x, offset_y], [scaled_w, scaled_h]))
}

#[inline]
fn convert_pixel(raw: [u8; 4], src: CpuPixelFormat, dst: CpuPixelFormat) -> [u8; 4] {
    let [r, g, b, a] = match src {
        CpuPixelFormat::Rgba8Srgb => raw,
        CpuPixelFormat::Bgra8Srgb => [raw[2], raw[1], raw[0], raw[3]],
        CpuPixelFormat::Bgrx8Srgb => [raw[2], raw[1], raw[0], 255],
        CpuPixelFormat::Xrgb8888 => {
            let word = u32::from_ne_bytes(raw);
            [
                ((word >> 16) & 0xFF) as u8,
                ((word >> 8) & 0xFF) as u8,
                (word & 0xFF) as u8,
                255,
            ]
        }
    };
    match dst {
        CpuPixelFormat::Rgba8Srgb => [r, g, b, a],
        CpuPixelFormat::Bgra8Srgb => [b, g, r, a],
        CpuPixelFormat::Xrgb8888 | CpuPixelFormat::Bgrx8Srgb => {
            // Composite straight-alpha sRGB over black in linear light, matching CpuUiRenderer.
            let [er, eg, eb] = match a {
                0 => [0, 0, 0],
                255 => [r, g, b],
                _ => {
                    let alpha = f32::from(a) / 255.0;
                    let lut = &*pixel::SRGB8_TO_LINEAR;
                    [
                        pixel::linear_to_srgb8(lut[usize::from(r)] * alpha),
                        pixel::linear_to_srgb8(lut[usize::from(g)] * alpha),
                        pixel::linear_to_srgb8(lut[usize::from(b)] * alpha),
                    ]
                }
            };
            match dst {
                CpuPixelFormat::Bgrx8Srgb => [eb, eg, er, 255],
                CpuPixelFormat::Xrgb8888 => {
                    ((u32::from(er) << 16) | (u32::from(eg) << 8) | u32::from(eb)).to_ne_bytes()
                }
                _ => unreachable!(),
            }
        }
    }
}

#[inline]
fn read_raw_pixel(target: &CpuTarget<'_>, x: usize, y: usize) -> [u8; 4] {
    let byte_offset = y * target.stride + x * 4;
    match &target.pixels {
        Pixels::Bytes(bytes) => [
            bytes[byte_offset],
            bytes[byte_offset + 1],
            bytes[byte_offset + 2],
            bytes[byte_offset + 3],
        ],
        Pixels::Words(words) => words[byte_offset / 4].to_ne_bytes(),
    }
}

#[inline]
fn fill_row_span(target: &mut CpuTarget<'_>, y: usize, x0: usize, x1: usize, pixel: [u8; 4]) {
    if x0 >= x1 {
        return;
    }
    let row_start = y * target.stride;
    match &mut target.pixels {
        Pixels::Bytes(bytes) => {
            let slice = &mut bytes[row_start + x0 * 4..row_start + x1 * 4];
            for chunk in slice.as_chunks_mut::<4>().0 {
                *chunk = pixel;
            }
        }
        Pixels::Words(words) => {
            let word = u32::from_ne_bytes(pixel);
            let row_words = row_start / 4;
            words[row_words + x0..row_words + x1].fill(word);
        }
    }
}

#[inline]
fn copy_full_row(target: &mut CpuTarget<'_>, src_y: usize, dst_y: usize) {
    let width = target.width as usize;
    let src_off = src_y * target.stride;
    let dst_off = dst_y * target.stride;
    match &mut target.pixels {
        Pixels::Bytes(bytes) => bytes.copy_within(src_off..src_off + width * 4, dst_off),
        Pixels::Words(words) => {
            words.copy_within(src_off / 4..src_off / 4 + width, dst_off / 4);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer_upscale_centers_and_letterboxes_rgba8_to_xrgb8888() {
        let mut src_buf = [
            255, 0, 0, 255, // (0,0) red
            0, 255, 0, 255, // (1,0) green
            0, 0, 255, 255, // (0,1) blue
            255, 255, 255, 255, // (1,1) white
        ];
        let src = CpuTarget::new(&mut src_buf, 2, 2, 8, CpuPixelFormat::Rgba8Srgb, 1.0);

        // Destination 7x6 -> max integer scale = min(3, 3) = 3 -> 6x6 centered at (0, 0) with 1px right pillarbox.
        let mut dst_words = vec![0x0011_2233_u32; 7 * 6];
        let mut dst = CpuTarget::from_xrgb32(&mut dst_words, 7, 6, 7, 1.0);

        let (scale, offset, size) = blit_integer_upscale(&src, &mut dst, Color::BLACK).unwrap();
        assert_eq!(scale, 3);
        assert_eq!(offset, [0, 0]);
        assert_eq!(size, [6, 6]);

        // Top-left 3x3 block is pure red (0x00FF0000).
        for y in 0..3 {
            for x in 0..3 {
                assert_eq!(dst_words[y * 7 + x], 0x00FF_0000);
            }
            // Top-right 3x3 block is pure green (0x0000FF00).
            for x in 3..6 {
                assert_eq!(dst_words[y * 7 + x], 0x0000_FF00);
            }
            // Right 1px pillarbox is black (0x00000000).
            assert_eq!(dst_words[y * 7 + 6], 0x0000_0000);
        }
        // Bottom-left 3x3 block is blue, bottom-right is white.
        assert_eq!(dst_words[3 * 7], 0x0000_00FF);
        assert_eq!(dst_words[5 * 7 + 5], 0x00FF_FFFF);
    }

    #[test]
    fn integer_upscale_premultiplies_alpha_over_black_into_opaque_targets() {
        // Transparent red [255, 0, 0, 0] and 50% red [255, 0, 0, 128] in straight sRGB RGBA.
        let mut src_buf = [255, 0, 0, 0, 255, 0, 0, 128];
        let src = CpuTarget::new(&mut src_buf, 2, 1, 8, CpuPixelFormat::Rgba8Srgb, 1.0);

        let mut xrgb_words = vec![0x00FF_FFFF_u32; 3];
        let mut xrgb_dst = CpuTarget::from_xrgb32(&mut xrgb_words, 3, 1, 3, 1.0);
        // Semi-transparent white letterbox (linear 1.0 * 0.5 -> sRGB ~188).
        let half_white = Color::from_linear(1.0, 1.0, 1.0, 0.5);
        blit_integer_upscale(&src, &mut xrgb_dst, half_white).unwrap();
        // Transparent red composites over black to pure black (0x00000000), NOT 0x00FF0000.
        assert_eq!(xrgb_words[0], 0x0000_0000);
        // 50% linear red (1.0 * 128/255 ≈ 0.502) -> sRGB ~188.
        let red_50 = (xrgb_words[1] >> 16) & 0xFF;
        assert!((186..=190).contains(&red_50), "expected ~188, got {red_50}");
        assert_eq!(xrgb_words[1] & 0xFFFF, 0);
        // Letterbox bar uses premultiplied linear letterbox_color.
        let lb_r = (xrgb_words[2] >> 16) & 0xFF;
        assert!((186..=190).contains(&lb_r), "expected ~188, got {lb_r}");

        // Same check for Bgrx8Srgb target.
        let mut bgrx_buf = vec![0xFFu8; 3 * 4];
        let mut bgrx_dst = CpuTarget::new(&mut bgrx_buf, 3, 1, 12, CpuPixelFormat::Bgrx8Srgb, 1.0);
        blit_integer_upscale(&src, &mut bgrx_dst, Color::TRANSPARENT).unwrap();
        assert_eq!(&bgrx_buf[0..4], &[0, 0, 0, 255]);
        assert!((186..=190).contains(&bgrx_buf[6]));
        assert_eq!(bgrx_buf[7], 255);
        // Transparent letterbox clears opaque target to black.
        assert_eq!(&bgrx_buf[8..12], &[0, 0, 0, 255]);
    }

    #[test]
    fn integer_upscale_empty_source_clears_destination_and_rejects_oversized() {
        let mut empty_src = [];
        let src = CpuTarget::new(&mut empty_src, 0, 0, 0, CpuPixelFormat::Rgba8Srgb, 1.0);
        let mut dst_buf = vec![0xAAu8; 2 * 2 * 4];
        let mut dst = CpuTarget::new(&mut dst_buf, 2, 2, 8, CpuPixelFormat::Rgba8Srgb, 1.0);
        assert_eq!(
            blit_integer_upscale(&src, &mut dst, Color::BLACK).unwrap(),
            (0, [0, 0], [0, 0])
        );
        assert!(
            dst_buf
                .as_chunks::<4>()
                .0
                .iter()
                .all(|&p| p == [0, 0, 0, 255])
        );

        let mut src_buf = vec![0u8; 4 * 4 * 4];
        let mut dst_buf = vec![0u8; 2 * 4 * 4];
        let src = CpuTarget::new(&mut src_buf, 4, 4, 16, CpuPixelFormat::Rgba8Srgb, 1.0);
        let mut dst = CpuTarget::new(&mut dst_buf, 2, 4, 8, CpuPixelFormat::Rgba8Srgb, 1.0);
        assert_eq!(
            blit_integer_upscale(&src, &mut dst, Color::BLACK),
            Err(CpuRenderError::InvalidTarget)
        );
    }
}
