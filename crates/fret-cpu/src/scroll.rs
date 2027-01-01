use crate::{CpuRenderError, CpuTarget, Pixels, geometry::PixelRect, validate_target};
use fret_render::{DamageRegion, Rect};

/// Shifts the outward-rounded, clipped logical rectangle by whole physical pixels.
/// Returns logical damage for the exposed rows and columns. Repaint it with the
/// new draw list. The retained content must be translation invariant, including
/// any screen-space dithering, clips and backdrop reads.
///
/// # Errors
/// Returns [`CpuRenderError::InvalidTarget`] before copying if validation fails.
pub fn scroll_pixels(
    target: &mut CpuTarget<'_>,
    rect: Rect,
    delta_px: [i32; 2],
) -> Result<DamageRegion, CpuRenderError> {
    let extent = validate_target(target)?;
    let scale = target.scale_factor;
    let area = PixelRect::cover(rect, extent, scale, 0.0);
    if area.is_empty() || delta_px == [0, 0] {
        return Ok(DamageRegion::EMPTY);
    }
    let [dx, dy] = delta_px.map(i64::from);
    let kept = area.intersection(PixelRect::from_edges([
        [area.x0 + dx, area.y0 + dy],
        [area.x1 + dx, area.y1 + dy],
    ]));
    let mut damage = DamageRegion::EMPTY;
    let mut expose = |r: PixelRect| {
        if r.is_empty() {
            return;
        }
        if let Some(logical) = exposed_rect(r, extent, scale) {
            damage.add(logical);
        } else {
            damage = DamageRegion::FULL;
        }
    };
    if kept.is_empty() {
        expose(area);
        return Ok(damage);
    }
    for i in 0..kept.height() as i64 {
        let y = if dy > 0 { kept.y1 - 1 - i } else { kept.y0 + i };
        let src = (y - dy) as usize * target.stride + (kept.x0 - dx) as usize * 4;
        let dst = y as usize * target.stride + kept.x0 as usize * 4;
        match &mut target.pixels {
            Pixels::Bytes(p) => p.copy_within(src..src + kept.width() * 4, dst),
            Pixels::Words(p) => p.copy_within(src / 4..src / 4 + kept.width(), dst / 4),
        }
    }
    expose(if dy > 0 {
        PixelRect {
            y1: kept.y0,
            ..area
        }
    } else {
        PixelRect {
            y0: kept.y1,
            ..area
        }
    });
    expose(if dx > 0 {
        PixelRect {
            x0: area.x0,
            x1: kept.x0,
            ..kept
        }
    } else {
        PixelRect {
            x0: kept.x1,
            x1: area.x1,
            ..kept
        }
    });
    Ok(damage)
}

fn exposed_rect(r: PixelRect, extent: PixelRect, scale: f32) -> Option<Rect> {
    // Bias each edge inward by at most one representable step. The
    // outward floor/ceil in cover then lands on the original pixel edge,
    // without joining the two legs of diagonal damage at fractional DPI.
    let axis = |lo: i64, hi: i64| {
        let scale = f64::from(scale);
        let mut start = (lo as f64 / scale) as f32;
        if f64::from(start) * scale < lo as f64 {
            start = start.next_up();
        }
        let mut len = (hi as f64 / scale - f64::from(start)) as f32;
        if f64::from(start + len) * scale > hi as f64 {
            len = ((start + len).next_down() - start).next_down();
        }
        (start, len)
    };
    let (x, w) = axis(r.x0, r.x1);
    let (y, h) = axis(r.y0, r.y1);
    let logical = Rect::new(x, y, w, h);
    // A rounded-away edge can still cover a physical pixel after floor/ceil,
    // but DamageRegion drops logically empty rectangles.
    (x.is_finite()
        && y.is_finite()
        && x + w > x
        && y + h > y
        && PixelRect::cover(logical, extent, scale, 0.0).intersection(r) == r)
        .then_some(logical)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CpuPixelFormat, CpuUiRenderer};
    use fret_render::{Color, DrawList, font_resolver};

    #[test]
    fn collapsed_logical_scroll_edge_requires_full_damage() {
        let extent = PixelRect::new(7_340_034, 1);
        let strip = PixelRect {
            x0: extent.x1 - 1,
            ..extent
        };
        assert!(exposed_rect(strip, extent, 1.75).is_none());
    }

    fn pattern(scale: f32, [dx, dy]: [i32; 2]) -> DrawList {
        let mut list = DrawList::new();
        for y in -1..10 {
            for x in -1..12 {
                let color = Color::from_srgb8(
                    (x * 19 + 32) as u8,
                    (y * 21 + 23) as u8,
                    (x * 7 + y * 9 + 32) as u8,
                    255,
                );
                list.push_quad(
                    Rect::new(
                        (x * 9 + dx) as f32 / scale,
                        (y * 8 + dy) as f32 / scale,
                        9.0 / scale,
                        8.0 / scale,
                    ),
                    color,
                    Default::default(),
                    1.0,
                    Default::default(),
                );
            }
        }
        list
    }

    #[test]
    fn shifted_rows_and_exposed_damage_match_full_redraw() {
        let mut renderer = CpuUiRenderer::new();
        let fonts = font_resolver(|_| None);
        for scale in [1.0, 2.0] {
            let rect = Rect::new(0.0, 0.0, 93.0 / scale, 71.0 / scale);
            let base = pattern(scale, [0, 0]);
            for delta @ [dx, dy] in [
                [0, 0],
                [0, 3],
                [0, -4],
                [5, 0],
                [-7, 0],
                [3, 6],
                [-3, 6],
                [5, -4],
                [-3, -6],
                [93, 0],
                [0, -71],
            ] {
                let shifted = pattern(scale, delta);
                for format in [
                    CpuPixelFormat::Rgba8Srgb,
                    CpuPixelFormat::Bgra8Srgb,
                    CpuPixelFormat::Bgrx8Srgb,
                    CpuPixelFormat::Xrgb8888,
                ] {
                    let render = |renderer: &mut CpuUiRenderer, incremental| {
                        let mut bytes = vec![37; 379 * 71];
                        let mut words = vec![0xdeadbeef; 97 * 71];
                        fn target<'a>(
                            bytes: &'a mut [u8],
                            words: &'a mut [u32],
                            format: CpuPixelFormat,
                            scale: f32,
                        ) -> CpuTarget<'a> {
                            if format == CpuPixelFormat::Xrgb8888 {
                                CpuTarget::from_xrgb32(words, 93, 71, 97, scale)
                            } else {
                                CpuTarget::new(bytes, 93, 71, 379, format, scale)
                            }
                        }
                        let mut damage = DamageRegion::FULL;
                        if incremental {
                            renderer
                                .render(
                                    &base,
                                    target(&mut bytes, &mut words, format, scale),
                                    damage,
                                    &fonts,
                                )
                                .unwrap();
                            damage = scroll_pixels(
                                &mut target(&mut bytes, &mut words, format, scale),
                                rect,
                                delta,
                            )
                            .unwrap();
                            let area = 93 * 71 - (93 - dx.abs()) * (71 - dy.abs());
                            assert_eq!(damage.area() * f64::from(scale * scale), f64::from(area));
                        }
                        renderer
                            .render(
                                &shifted,
                                target(&mut bytes, &mut words, format, scale),
                                damage,
                                &fonts,
                            )
                            .unwrap();
                        (bytes, words)
                    };
                    assert!(
                        render(&mut renderer, true) == render(&mut renderer, false),
                        "{delta:?} {scale} {format:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn scroll_validates_clips_and_preserves_padding_at_fractional_scale() {
        let mut words: Vec<u32> = (0..144).collect();
        let rect = Rect::new(-1.0, 1.0, 6.0, 4.5);
        let mut target = CpuTarget::from_xrgb32(&mut words, 10, 12, 12, 1.25);
        let damage = scroll_pixels(&mut target, rect, [-2, 1]).unwrap();
        let extent = PixelRect::new(10, 12);
        for y in 0..12 {
            for x in 0..12 {
                let inside = (1..7).contains(&y) && x < 7;
                let moved = inside && y >= 2 && x < 5;
                let index = y * 12 + x;
                assert_eq!(
                    target.pixels_u32()[index],
                    if moved {
                        (index - 10) as u32
                    } else {
                        index as u32
                    }
                );
                if inside && !moved {
                    assert!(damage.iter().any(|r| {
                        PixelRect::cover(r, extent, 1.25, 0.0).contains(x as i64, y as i64)
                    }));
                }
            }
        }
        assert!(
            !scroll_pixels(&mut target, rect, [i32::MIN, 0])
                .unwrap()
                .is_empty()
        );
        let mut invalid = CpuTarget::from_xrgb32(&mut words, 13, 12, 12, 1.25);
        assert_eq!(
            scroll_pixels(&mut invalid, rect, [0, 0]),
            Err(CpuRenderError::InvalidTarget)
        );
    }
}
