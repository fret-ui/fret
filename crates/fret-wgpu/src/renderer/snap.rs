//! Screen-space snapping, transform bounds, and glyph raster coordinates.

use fret_render::{Affine2d, Homography2d, PixelSnap, Rect};

use crate::atlas::{GlyphDistance, GlyphRaster};

use super::{Bounds, IDENTITY, Matrix};

/// Computes a top-left orthographic matrix for `ScreenOverlay` and `Offscreen` surfaces.
pub fn ortho_projection(width: f32, height: f32) -> Matrix {
    // A cropped layer can span one physical pixel and a fraction of a logical pixel.
    let extent = |value: f32| {
        if value > 0.0 {
            value.max(f32::MIN_POSITIVE)
        } else {
            1.0
        }
    };
    let [w, h] = [width, height].map(extent);
    [
        [2.0 / w, 0.0, 0.0, 0.0],
        [0.0, -2.0 / h, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [-1.0, 1.0, 0.0, 1.0],
    ]
}

pub(super) fn screen_plane(mut projection: Matrix) -> Matrix {
    projection[2][2] = 0.0;
    projection
}

pub(super) fn planar_affine(matrix: Matrix) -> Option<Affine2d> {
    let [x, y, _, offset] = matrix;
    affine_xy(matrix)
        .then(|| Affine2d::from_cols([x[0], x[1]], [y[0], y[1]], [offset[0], offset[1]]))
}

pub(super) fn screen_snap(scale: f32, matrix: Matrix, origin: [f32; 2]) -> Option<PixelSnap> {
    PixelSnap::with_origin(scale, planar_affine(matrix)?, origin)
}

fn translation_xy(matrix: Matrix) -> Option<[f32; 2]> {
    let [x, y, z, translation] = matrix;
    (x == IDENTITY[0]
        && y == IDENTITY[1]
        && z == IDENTITY[2]
        && translation[3] == 1.0
        && translation.into_iter().all(f32::is_finite))
    .then_some([translation[0], translation[1]])
}

pub(super) fn pure_translation_xy(matrix: Matrix) -> Option<[f32; 2]> {
    let [x, y, z, translation] = matrix;
    (x == IDENTITY[0]
        && y == IDENTITY[1]
        && z == IDENTITY[2]
        && translation[2] == 0.0
        && translation[3] == 1.0
        && translation[0].is_finite()
        && translation[1].is_finite())
    .then_some([translation[0], translation[1]])
}

#[inline]
pub(super) fn shift_rect(rect: Rect, offset: [f32; 2]) -> Rect {
    if offset == [0.0, 0.0] {
        return rect;
    }
    Rect {
        x: (f64::from(rect.x) + f64::from(offset[0])) as f32,
        y: (f64::from(rect.y) + f64::from(offset[1])) as f32,
        width: rect.width,
        height: rect.height,
    }
}

/// Folds a pure 2D translation and snaps to physical pixel edges in `f64` surface coordinates.
/// Avoids round-tripping through large local `f32` coordinates where 1px extents lose precision.
#[inline]
pub(super) fn snap_translated_rect(
    bounds: Rect,
    offset: [f32; 2],
    scale: f32,
    pixel_origin: [f32; 2],
) -> Rect {
    let scale_f64 = f64::from(scale);
    if !scale_f64.is_finite()
        || scale_f64 <= 0.0
        || offset
            .into_iter()
            .chain(pixel_origin)
            .any(|v| !v.is_finite())
    {
        return shift_rect(bounds, offset);
    }
    let axis = |origin: f32, length: f32, shift: f32, px_origin: f32| {
        if !origin.is_finite() || !length.is_finite() || length <= 0.0 {
            return ((f64::from(origin) + f64::from(shift)) as f32, length);
        }
        let (surface_start, surface_end) = if shift == 0.0 {
            let end = origin + length;
            if !end.is_finite() {
                return (origin, length);
            }
            (f64::from(origin), f64::from(end))
        } else {
            let start = f64::from(origin) + f64::from(shift);
            (start, start + f64::from(length))
        };
        let px_origin = f64::from(px_origin);
        let start_px = (surface_start * scale_f64 + px_origin + 0.5).floor();
        let end_px = (surface_end * scale_f64 + px_origin + 0.5).floor();
        let span_px = (end_px - start_px).max(1.0);
        let surface_left = ((start_px - px_origin) / scale_f64) as f32;
        let surface_right = ((start_px + span_px - px_origin) / scale_f64) as f32;
        (surface_left, (surface_right - surface_left).max(0.0))
    };
    let (x, width) = axis(bounds.x, bounds.width, offset[0], pixel_origin[0]);
    let (y, height) = axis(bounds.y, bounds.height, offset[1], pixel_origin[1]);
    Rect::new(x, y, width, height)
}

#[inline]
pub(super) fn rect_has_fractional_physical_edges(rect: Rect, scale: f32, origin: [f32; 2]) -> bool {
    let scale = f64::from(scale);
    let is_fractional = |coord: f32, px_origin: f32| {
        let px = f64::from(coord) * scale + f64::from(px_origin);
        px.is_finite() && (px - px.round()).abs() > 1e-4
    };
    is_fractional(rect.x, origin[0])
        || is_fractional(rect.y, origin[1])
        || is_fractional(rect.x + rect.width, origin[0])
        || is_fractional(rect.y + rect.height, origin[1])
}

pub(super) fn affine_xy(transform: Matrix) -> bool {
    transform[0][3] == 0.0 && transform[1][3] == 0.0 && transform[3][3] == 1.0
}

pub(super) fn transformed_bounds(bounds: Bounds, transform: Matrix) -> Option<Bounds> {
    if bounds.is_empty() {
        return Some(bounds);
    }
    if !affine_xy(transform) {
        let [left, top] = bounds.min;
        let [right, bottom] = bounds.max;
        return projected_bounds(
            [[left, top], [left, bottom], [right, top], [right, bottom]],
            transform,
        );
    }
    let [x, y] = bounds.min;
    let [right, bottom] = bounds.max;
    let origin = |axis| transform[3][axis] + transform[0][axis] * x + transform[1][axis] * y;
    let span_x = |axis| transform[0][axis] * (right - x);
    let span_y = |axis| transform[1][axis] * (bottom - y);
    Some(Bounds {
        min: std::array::from_fn(|axis| {
            origin(axis) + span_x(axis).min(0.0) + span_y(axis).min(0.0)
        }),
        max: std::array::from_fn(|axis| {
            origin(axis) + span_x(axis).max(0.0) + span_y(axis).max(0.0)
        }),
    })
}

pub(super) fn projected_bounds(
    points: impl IntoIterator<Item = [f32; 2]>,
    transform: Matrix,
) -> Option<Bounds> {
    let homography = Homography2d::from_mat4_z0(transform);
    let mut min = [f32::INFINITY; 2];
    let mut max = [f32::NEG_INFINITY; 2];
    for point in points {
        for (axis, edge) in homography.point(point)?.into_iter().enumerate() {
            min[axis] = min[axis].min(edge);
            max[axis] = max[axis].max(edge);
        }
    }
    Some(Bounds { min, max })
}

/// Uses `fallback` when a visible projection overflows the finite bounds representation.
pub(super) fn visible_projected_bounds(
    local: Bounds,
    transform: Matrix,
    fallback: Bounds,
) -> Option<Bounds> {
    let homography = Homography2d::from_mat4_z0(transform);
    if let Some(bounds) = homography.bounds(local.as_rect()) {
        return Some(Bounds::from_rect(bounds));
    }
    if !homography.0.iter().flatten().all(|value| value.is_finite()) {
        return None;
    }
    let [x, y, offset] = homography.0.map(|column| f64::from(column[2]));
    let far_edge = |axis: usize, coefficient| {
        f64::from(if coefficient >= 0.0 {
            local.max[axis]
        } else {
            local.min[axis]
        })
    };
    let max_w = x * far_edge(0, x) + y * far_edge(1, y) + offset;
    (max_w > f64::from(1e-4_f32)).then_some(fallback)
}

pub(super) fn glyph_raster(scale: f32, transform: Matrix, world_space: bool) -> GlyphRaster {
    // A subnormal density can yield a finite pen but an unrepresentable coverage tile.
    let scale = if world_space && (!scale.is_finite() || scale <= 0.0 || !scale.recip().is_finite())
    {
        0.0
    } else {
        scale
    };
    let zoom = planar_affine(transform)
        .and_then(|affine| GlyphRaster::screen(scale, affine))
        .map_or(1.0, |raster| raster.zoom);
    let translation = translation_xy(transform).filter(|_| !world_space && zoom == 1.0);
    GlyphRaster {
        scale,
        zoom,
        offset: translation.map_or([0.0; 2], |offset| offset.map(|value| value * scale)),
        snap: translation.is_some(),
    }
}

pub(super) fn glyph_distance(transform: Matrix, world_space: bool) -> GlyphDistance {
    if world_space {
        return GlyphDistance::World;
    }
    let [x_axis, y_axis, ..] = transform;
    if affine_xy(transform)
        && x_axis[0] > 0.0
        && x_axis[0] == y_axis[1]
        && x_axis[1] == 0.0
        && y_axis[0] == 0.0
    {
        GlyphDistance::Upright
    } else {
        GlyphDistance::Transformed
    }
}

#[cfg(test)]
#[test]
fn icon_zoom_buckets_do_not_change_final_screen_snapping_or_resting_dpr() {
    use std::collections::BTreeSet;

    use fret_render::{Icon, IconPath, IconStyle, raster::IconRasterSize};

    let icon = Icon::new([IconPath::new("M2 2H22V22H2Z", IconStyle::Fill)]);
    let fitted = Rect::new(3.2, 8.4, 128.0, 128.0);
    for dpr in [1.0, 1.25, 1.5, 2.0] {
        let mut sizes = BTreeSet::new();
        for frame in 0..=120 {
            let zoom = 1.0 + frame as f32 / 120.0;
            let mut transform = IDENTITY;
            transform[0][0] = zoom;
            transform[1][1] = zoom;
            let snap = screen_snap(dpr, transform, [0.0; 2]).unwrap();
            let (raster, placement, density) =
                glyph_raster(dpr, transform, false).icon_bounds(fitted, Some(snap));
            assert_eq!(placement, snap.rect(fitted));
            let size = IconRasterSize::new(&icon, raster, density, 2048)
                .unwrap()
                .pixels();
            sizes.insert(size);
            if frame == 0 {
                assert_eq!(density, [dpr; 2]);
                assert_eq!(raster, placement);
                assert_eq!(size, [(128.0 * dpr) as u32; 2]);
            }
        }
        assert_eq!(sizes.len(), 5, "DPR {dpr}: {sizes:?}");
    }
}

pub(super) fn material_scissor(
    clip: Bounds,
    scale: f32,
    root_extent: Option<[u32; 2]>,
) -> Option<[i32; 4]> {
    if clip.is_empty() {
        return None;
    }
    let [left, top, right, bottom] = clip.as_array();
    // Match the shader's half-open bounds at physical pixel centers. This also avoids
    // opening a neighboring column when a snapped edge round-trips through logical units.
    let edge = |value, axis| {
        let pixel = (f64::from(value) * f64::from(scale) - 0.5).ceil();
        root_extent.map_or(pixel, |size| pixel.clamp(0.0, f64::from(size[axis]))) as i32
    };
    let [x, y, right, bottom] = [edge(left, 0), edge(top, 1), edge(right, 0), edge(bottom, 1)];
    (x < right && y < bottom).then(|| [x, y, right.saturating_sub(x), bottom.saturating_sub(y)])
}

pub(super) fn project_material_scissor(
    clip: Bounds,
    view_proj: Matrix,
    viewport: [f32; 6],
    attachment: [u32; 2],
) -> Option<[u32; 4]> {
    if clip.is_empty()
        || !viewport[..4].iter().all(|value| value.is_finite())
        || viewport[2] <= 0.0
        || viewport[3] <= 0.0
    {
        return None;
    }
    let projected = Homography2d::from_mat4_z0(view_proj).bounds(clip.as_rect())?;
    let [x, y, width, height, ..] = viewport.map(f64::from);
    let [left, top, right, bottom] = Bounds::from_rect(projected).as_array().map(f64::from);
    // Match RenderSlotEntry::scissor's half-open pixel-center rounding and clamp to attachment.
    let edge = |value: f64, limit: u32| (value - 0.5).ceil().clamp(0.0, f64::from(limit)) as u32;
    let left = edge(x + (1.0 + left) * width * 0.5, attachment[0]);
    let right = edge(x + (1.0 + right) * width * 0.5, attachment[0]);
    let top_px = edge(y + (1.0 - bottom) * height * 0.5, attachment[1]);
    let bottom_px = edge(y + (1.0 - top) * height * 0.5, attachment[1]);
    (left < right && top_px < bottom_px).then(|| [left, top_px, right - left, bottom_px - top_px])
}

pub(super) fn mul(a: Matrix, b: Matrix) -> Matrix {
    b.map(|column| {
        std::array::from_fn(|row| {
            a[0][row] * column[0]
                + a[1][row] * column[1]
                + a[2][row] * column[2]
                + a[3][row] * column[3]
        })
    })
}

#[cfg(test)]
#[test]
fn w2a_screen_plane_suppresses_depth_only() {
    let mut projection = ortho_projection(100.0, 50.0);
    projection[2] = [0.1, 0.2, 3.0, -0.01];
    assert_eq!(screen_plane(projection)[2], [0.1, 0.2, 0.0, -0.01]);
    let mut local = IDENTITY;
    local[3][2] = 20.0;
    assert_eq!(
        mul(screen_plane(ortho_projection(100.0, 50.0)), local)[3][2],
        0.0
    );
    assert_eq!(mul(ortho_projection(100.0, 50.0), local)[3][2], 20.0);
}

#[cfg(test)]
#[test]
fn glyph_scale_animation_preserves_resting_gpu_raster_size_and_snapping() {
    use fret_render::{GlyphKey, PositionedGlyph, Rect};

    for (dpr, subpixel_x) in [(1.0, 1), (1.25, 1), (1.5, 2), (2.0, 2)] {
        let glyph = PositionedGlyph {
            key: GlyphKey {
                size_px_q4: (23.25 * dpr * 16.0) as u16,
                ..GlyphKey::default()
            },
            x: 12.25,
            y: 32.25,
        };
        let placement = glyph_raster(dpr, IDENTITY, false)
            .placement(glyph, 0.0)
            .unwrap();
        assert_eq!(placement.variant.glyph, glyph.key, "DPR {dpr}");
        assert_eq!(placement.variant.subpixel_x, subpixel_x, "DPR {dpr}");
        assert!(!placement.variant.hint_mode, "display size at DPR {dpr}");
        let bounds = placement.bounds(Rect::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!(bounds.y, (glyph.y * dpr).round() / dpr, "DPR {dpr}");
    }
}

#[cfg(test)]
#[test]
fn only_one_to_one_screen_text_gets_exact_texels() {
    use fret_render::{GlyphKey, PositionedGlyph, glyph::GlyphMaskKind};

    let glyph = PositionedGlyph {
        key: GlyphKey {
            size_px_q4: 14 * 16,
            ..GlyphKey::default()
        },
        x: 5.25,
        y: 16.7,
    };
    let translation = glam::Mat4::from_translation(glam::vec3(0.25, 0.5, 0.0)).to_cols_array_2d();
    let zoom = glam::Mat4::from_scale(glam::vec3(2.0, 2.0, 1.0)).to_cols_array_2d();
    let rotation = glam::Mat4::from_rotation_z(0.125).to_cols_array_2d();
    let mut skew = translation;
    skew[1][0] = 0.125;
    let bounds = Rect::new(-1.0, -10.0, 8.0, 11.0);

    for (name, transform, world, exact) in [
        ("screen", translation, false, true),
        ("world", translation, true, false),
        ("zoom", zoom, false, false),
        ("rotation", rotation, false, false),
        ("skew", skew, false, false),
    ] {
        let placement = glyph_raster(1.25, transform, world)
            .placement(glyph, 0.0)
            .unwrap();
        let meta = |kind, extent| placement.mask_meta(kind, bounds, extent);
        assert_eq!(
            meta(GlyphMaskKind::MonochromeText, [8, 11]).exact_texel(),
            exact,
            "{name}"
        );
        assert!(
            !meta(GlyphMaskKind::MonochromeText, [4, 5]).exact_texel(),
            "reduced atlas tile: {name}"
        );
        assert!(
            !meta(GlyphMaskKind::ColorBitmap, [8, 11]).exact_texel(),
            "color emoji: {name}"
        );
    }
}

#[cfg(test)]
#[test]
fn world_glyph_raster_rejects_invalid_density_and_keeps_fractional_baselines() {
    use fret_render::{GlyphKey, PositionedGlyph};

    let glyph = PositionedGlyph {
        key: GlyphKey {
            size_px_q4: 14 * 16,
            ..GlyphKey::default()
        },
        x: 12.25,
        y: 32.25,
    };
    for scale in [0.0, -1.0, f32::from_bits(1), f32::INFINITY, f32::NAN] {
        assert!(
            glyph_raster(scale, IDENTITY, true)
                .placement(glyph, 0.0)
                .is_none()
        );
    }
    for scale in [0.5, 1.0, 2.5, 4.0] {
        let placement = glyph_raster(scale, IDENTITY, true)
            .placement(glyph, 0.0)
            .unwrap();
        assert_eq!(placement.variant.glyph, glyph.key);
        assert!(!placement.variant.hint_mode);
        let bounds = placement.bounds(Rect::new(0.0, 0.0, 1.0, 1.0));
        assert_eq!([bounds.x, bounds.y], [glyph.x, glyph.y]);
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn glyph_scale_animation_reuses_one_distance_field_per_glyph() {
    use fret_render::{FontScope, FontSource, GlyphKey, PositionedGlyph};

    use super::{TextureSamplerDesc, texture_layout};
    use crate::atlas::{GlyphAtlas, GlyphAtlasBudget};

    const FRAMES: u32 = 60;
    const DPR: f32 = 1.25;
    let font = ttf_noto_sans::REGULAR;
    use skrifa::MetadataProvider;
    let charmap = skrifa::FontRef::from_index(font, 0).unwrap().charmap();
    let glyphs =
        [('A', 8.0), ('B', 40.0), ('C', 72.0), ('D', 104.0)].map(|(ch, x)| PositionedGlyph {
            key: GlyphKey {
                font_id: 0,
                glyph_id: charmap.map(ch).unwrap_or_default().to_u32() as u16,
                size_px_q4: 48 * 16,
            },
            x,
            y: 40.0,
        });
    let source = FontSource {
        data: font,
        index: 0,
        normalized_coords: &[],
        embolden: false,
        skew_degrees: None,
    };
    let (_, device, queue) = super::noop_device();
    let layout = texture_layout(&device);
    let sampler = TextureSamplerDesc::LINEAR.create(&device);
    let sdf_layout =
        super::resources::sampled_texture_layout(&device, wgpu::TextureViewDimension::D2Array);
    let mut atlas = GlyphAtlas::new(&layout, &sdf_layout, &sampler);
    let budget = GlyphAtlasBudget {
        max_pages: 2,
        max_bytes: 2 * 1024 * 1024,
    };
    // Seed one coverage page and leave the second slot for the distance-field phase.
    atlas.set_budget(GlyphAtlasBudget {
        max_pages: 1,
        ..budget
    });
    let revision = atlas.revision();
    let scope = FontScope::new(1, 0);
    let mut pins = Vec::new();
    let mut ink = crate::atlas::ClippedInk::default();
    let mut prepare_frame = |atlas: &mut GlyphAtlas, frame, source| {
        let zoom = 1.0 + 0.5 * frame as f32 / (FRAMES - 1) as f32;
        let mut transform = IDENTITY;
        transform[0][0] = zoom;
        transform[1][1] = zoom;
        let raster = glyph_raster(DPR, transform, false);
        atlas.begin_frame();
        pins.clear();
        for glyph in glyphs {
            let tile = atlas
                .tile(
                    &device,
                    (scope, glyph, 0.0),
                    (
                        raster,
                        glyph_distance(transform, false),
                        fret_render::SnapMode::Pixel,
                    ),
                    &|_| source,
                    (&mut pins, &mut ink),
                    |_| true,
                )
                .unwrap_or_else(|err| panic!("animation frame {frame}: {err}"));
            assert!(tile.is_some(), "missing glyph in frame {frame}");
        }
        assert_eq!(atlas.revision(), revision, "frame {frame}");
        atlas.flush(&device, &queue).unwrap()
    };
    assert_ne!(prepare_frame(&mut atlas, 0, Some(source)), 0);
    assert_eq!(atlas.page_count(), 1);
    atlas.set_budget(budget);
    let mut rasterizations = atlas.rasterizations;
    let mut upload_frames = 1;
    for frame in 1..FRAMES {
        upload_frames += u32::from(prepare_frame(&mut atlas, frame, Some(source)) != 0);
        rasterizations += atlas.rasterizations;
    }
    assert_eq!(atlas.page_count(), 2);
    assert_eq!(rasterizations, 2 * glyphs.len() as u32);
    assert_eq!(upload_frames, 2);

    for frame in [0, FRAMES / 2, FRAMES - 1] {
        assert_eq!(prepare_frame(&mut atlas, frame, None), 0, "frame {frame}");
        assert_eq!(atlas.rasterizations, 0, "frame {frame}");
    }
}

#[cfg(test)]
#[test]
fn pure_translation_xy_rejects_nonzero_z_and_non_translations() {
    assert_eq!(pure_translation_xy(IDENTITY), Some([0.0, 0.0]));

    let mut xy = IDENTITY;
    xy[3][0] = -120.5;
    xy[3][1] = 24_000_000.0;
    assert_eq!(pure_translation_xy(xy), Some([-120.5, 24_000_000.0]));

    let mut with_z = xy;
    with_z[3][2] = 0.25;
    assert_eq!(pure_translation_xy(with_z), None);

    let mut scaled = xy;
    scaled[0][0] = 2.0;
    assert_eq!(pure_translation_xy(scaled), None);

    let mut projective = xy;
    projective[3][3] = 2.0;
    assert_eq!(pure_translation_xy(projective), None);

    let mut non_finite = xy;
    non_finite[3][1] = f32::NAN;
    assert_eq!(pure_translation_xy(non_finite), None);

    // 1M-row f64 scroll shift precision.
    let shifted = shift_rect(
        Rect::new(0.0, 24_000_024.0, 320.0, 24.0),
        [0.0, -24_000_000.0],
    );
    assert_eq!(shifted, Rect::new(0.0, 24.0, 320.0, 24.0));
}

#[cfg(test)]
#[test]
fn snap_translated_rect_preserves_1px_extents_at_large_coordinates() {
    for scale in [1.0_f32, 1.25, 1.5, 1.75] {
        let local = Rect::new(0.0, 24_000_000.0, 100.0, 1.0);
        let snapped = snap_translated_rect(local, [0.0, -24_000_000.0], scale, [0.0; 2]);
        let expected_px = (f64::from(scale) + 0.5).floor().max(1.0);
        assert_eq!(snapped.y, 0.0, "scale={scale}");
        assert!(
            (f64::from(snapped.height) * f64::from(scale) - expected_px).abs() < 1e-4,
            "scale={scale}: got height={} ({}px), expected {expected_px}px",
            snapped.height,
            f64::from(snapped.height) * f64::from(scale)
        );
        // Unshifted coordinates match PixelSnap::rect exactly.
        let normal = Rect::new(12.3, 45.7, 33.4, 19.1);
        let snap = screen_snap(scale, IDENTITY, [0.25, 0.5]).unwrap();
        assert_eq!(
            snap_translated_rect(normal, [0.0, 0.0], scale, [0.25, 0.5]),
            snap.rect(normal),
            "scale={scale}"
        );
    }
}

#[cfg(test)]
#[test]
fn project_material_scissor_handles_scaling_origin_negative_and_empty_clips() {
    let attachment = [128, 128];
    let proj_64 = ortho_projection(64.0, 64.0);
    let clip = Bounds::from_rect(Rect::new(8.0, 12.0, 24.0, 20.0));

    // 1x shifted sub-viewport: [8..32, 12..32] + (32, 48) -> [40..64, 60..80].
    assert_eq!(
        project_material_scissor(
            clip,
            proj_64,
            [32.0, 48.0, 64.0, 64.0, 0.0, 1.0],
            attachment
        ),
        Some([40, 60, 24, 20])
    );
    // Non-uniform downscale sub-viewport near edge: [8..32, 12..32] in 64x64 mapped to
    // [104, 108, 24, 20] -> [107..116, 112..118].
    assert_eq!(
        project_material_scissor(
            clip,
            proj_64,
            [104.0, 108.0, 24.0, 20.0, 0.0, 1.0],
            attachment
        ),
        Some([107, 112, 9, 6])
    );
    // 2x upscale viewport: [8..32, 12..32] -> [16..64, 24..64].
    assert_eq!(
        project_material_scissor(
            clip,
            proj_64,
            [0.0, 0.0, 128.0, 128.0, 0.0, 1.0],
            attachment
        ),
        Some([16, 24, 48, 40])
    );
    // Non-uniform upscale/downscale viewport (1.5x X, 0.5x Y): [28..64, 14..24].
    assert_eq!(
        project_material_scissor(clip, proj_64, [16.0, 8.0, 96.0, 32.0, 0.0, 1.0], attachment),
        Some([28, 14, 36, 10])
    );
    // Negative projected bounds clamp cleanly to 0 on left/top.
    let mut shifted_left = IDENTITY;
    shifted_left[3][0] = -16.0;
    shifted_left[3][1] = -20.0;
    assert_eq!(
        project_material_scissor(
            clip,
            mul(proj_64, shifted_left),
            [0.0, 0.0, 64.0, 64.0, 0.0, 1.0],
            attachment
        ),
        Some([0, 0, 16, 12])
    );
    // Fractional sub-viewport origin uses exact half-open pixel-center rounding:
    // x: [18.4, 42.4) -> [18, 42), y: [32.6, 52.6) -> [33, 53).
    assert_eq!(
        project_material_scissor(
            clip,
            proj_64,
            [10.4, 20.6, 64.0, 64.0, 0.0, 1.0],
            attachment
        ),
        Some([18, 33, 24, 20])
    );
    // Zero-area and offscreen clips return None.
    assert_eq!(
        project_material_scissor(
            Bounds::from_rect(Rect::new(8.0, 12.0, 0.0, 20.0)),
            proj_64,
            [0.0, 0.0, 64.0, 64.0, 0.0, 1.0],
            attachment
        ),
        None
    );
    assert_eq!(
        project_material_scissor(
            clip,
            proj_64,
            [130.0, 0.0, 64.0, 64.0, 0.0, 1.0],
            attachment
        ),
        None
    );
}
