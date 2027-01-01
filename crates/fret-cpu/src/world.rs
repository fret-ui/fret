//! World-space raster budgets, projection and viewport compositing.
use crate::{
    CpuFrameStats, CpuGlyphCache, CpuPixelFormat, CpuRenderError, CpuTarget, CpuUiRenderer,
    geometry::{self, PixelRect},
    pixel, validate_target,
};
use fret_render::{DamageRegion, DrawCmd, DrawList, FontResolver, GlyphRunSource, Rect, UiSurface};

const MAX_WORLD_RASTER_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_WORLD_INTERMEDIATE_BYTES: u64 = 256 * 1024 * 1024;

struct WorldPass<'a> {
    renderer: &'a mut CpuUiRenderer,
    raster: Option<Box<WorldRaster>>,
    public_world: bool,
    private_world: bool,
}

impl Drop for WorldPass<'_> {
    fn drop(&mut self) {
        self.renderer.world = self.raster.take();
        self.renderer.glyphs.world_space = self.public_world;
        if let Some(cache) = &mut self.renderer.private_glyphs {
            cache.world_space = self.private_world;
        }
    }
}

impl CpuUiRenderer {
    /// Renders a world-space panel into a fresh CPU viewport using the supplied camera matrix.
    /// The logical panel is rasterized with coverage masks at its requested raster scale, then
    /// projected and composited over the renderer's clear color. Output pixels are replaced across
    /// the entire viewport. The target has no scene depth buffer, and backdrop blur commands are
    /// skipped to match `WorldSpace3D` GPU rendering. A degenerate or nonfinite projection
    /// produces the clear color.
    ///
    /// # Errors
    ///
    /// Returns an error for an invalid surface, target, draw list, or when intermediate panel and
    /// layer canvas storage exceeds the 256 MiB budget. The panel raster is also limited to
    /// 16,777,216 pixels. The target's scale factor must be positive and finite, and viewport
    /// mapping uses the target's physical dimensions.
    pub fn render_world(
        &mut self,
        list: &DrawList,
        mut target: CpuTarget<'_>,
        surface: UiSurface,
        view_projection: [[f32; 4]; 4],
        fonts: &dyn FontResolver,
    ) -> Result<CpuFrameStats, CpuRenderError> {
        let extent = validate_target(&target)?;
        let UiSurface::WorldSpace3D {
            width,
            height,
            pixels_per_unit,
            raster_scale,
            ..
        } = surface
        else {
            return Err(CpuRenderError::InvalidTarget);
        };
        if ![width, height, pixels_per_unit, raster_scale]
            .into_iter()
            .all(|value| value.is_finite() && value > 0.0)
            || !raster_scale.recip().is_finite()
        {
            return Err(CpuRenderError::InvalidTarget);
        }
        let size =
            [width, height].map(|value| (f64::from(value) * f64::from(raster_scale)).ceil() as u32);
        if u64::from(size[0]) * u64::from(size[1]) > MAX_WORLD_RASTER_PIXELS {
            return Err(CpuRenderError::InvalidTarget);
        }
        if extent.is_empty() {
            return Ok(CpuFrameStats::default());
        }
        let clear = pixel::premultiply(self.clear);
        let bounds = Rect::new(0.0, 0.0, width, height);
        let Some(plane) = surface
            .world_clip_matrix(view_projection)
            .and_then(|clip| WorldPlane::new(clip, bounds))
        else {
            composite_world(&mut target, extent, clear, None);
            return Ok(CpuFrameStats {
                pixels_touched: extent.area(),
                ..Default::default()
            });
        };
        let mut pass = WorldPass {
            raster: self.world.take(),
            public_world: self.glyphs.world_space,
            private_world: self.private_glyphs.as_ref().is_some_and(|c| c.world_space),
            renderer: self,
        };
        let world = pass.raster.get_or_insert_with(Default::default);
        pass.renderer
            .draw_world_raster(list, world, size, raster_scale, fonts)
            .map(|mut stats| {
                let image = WorldImage {
                    pixels: &world.pixels,
                    size,
                    bounds,
                    plane,
                    scale: raster_scale,
                };
                composite_world(&mut target, extent, clear, Some(&image));
                stats.pixels_touched = extent.area();
                stats
            })
    }

    fn draw_world_raster(
        &mut self,
        list: &DrawList,
        world: &mut WorldRaster,
        [width, height]: [u32; 2],
        scale_factor: f32,
        fonts: &dyn FontResolver,
    ) -> Result<CpuFrameStats, CpuRenderError> {
        check_world_preflight_budget(list, [width, height], scale_factor, world)?;
        let len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|pixels| pixels.checked_mul(4))
            .ok_or(CpuRenderError::AllocationLimit)?;
        if len > world.pixels.capacity() {
            world
                .pixels
                .try_reserve_exact(len.saturating_sub(world.pixels.len()))
                .map_err(|_| CpuRenderError::AllocationLimit)?;
        }
        world.pixels.resize(len, 0);
        if self.private_glyphs.is_none()
            && list.commands().iter().any(|cmd| {
                matches!(
                    cmd,
                    DrawCmd::GlyphRun {
                        source: GlyphRunSource::PrivateText { .. },
                        ..
                    }
                )
            })
        {
            self.private_glyphs = Some(Box::new(CpuGlyphCache::new(256 * 1024)));
        }
        self.glyphs.world_space = true;
        if let Some(cache) = &mut self.private_glyphs {
            cache.world_space = true;
        }
        let canvas_budget = MAX_WORLD_INTERMEDIATE_BYTES.saturating_sub(len as u64);
        self.render_with_budget(
            list,
            CpuTarget {
                pixels: crate::Pixels::Bytes(&mut world.pixels),
                width,
                height,
                stride: width as usize * 4,
                format: CpuPixelFormat::Rgba8Srgb,
                scale_factor,
            },
            DamageRegion::FULL,
            fonts,
            Some(canvas_budget),
        )
    }
}

fn check_world_preflight_budget(
    list: &DrawList,
    [width, height]: [u32; 2],
    scale_factor: f32,
    world: &mut WorldRaster,
) -> Result<(), CpuRenderError> {
    let panel_pixels = u64::from(width) * u64::from(height);
    let rgba8_bytes = panel_pixels.saturating_mul(4);
    let pixel_bytes = size_of::<pixel::Pixel>() as u64;
    let root_bytes = panel_pixels.saturating_mul(pixel_bytes);
    let mut peak_canvas_total = root_bytes;
    if rgba8_bytes.saturating_add(peak_canvas_total) > MAX_WORLD_INTERMEDIATE_BYTES {
        return Err(CpuRenderError::AllocationLimit);
    }
    let extent = PixelRect::new(width as usize, height as usize);
    let mut transform_depth = 0usize;
    let stack = &mut world.stack;
    let depth_peak = &mut world.depth_peak;
    stack.clear();
    depth_peak.clear();
    depth_peak.push(root_bytes);
    for command in list.commands() {
        match *command {
            // Preserve the reference checks formerly performed when copying
            // the list into a transform wrapper, including invisible draws.
            DrawCmd::GlyphRun { source, .. } => {
                let valid = match source {
                    GlyphRunSource::Icon { index, .. } => (index as usize) < list.icons().len(),
                    GlyphRunSource::Text { start, count }
                    | GlyphRunSource::PrivateText { start, count } => start
                        .checked_add(count)
                        .is_some_and(|end| end as usize <= list.glyphs().len()),
                };
                if !valid {
                    return Err(CpuRenderError::InvalidDrawList);
                }
            }
            DrawCmd::CustomMaterial { payload, .. } if list.material_payload(payload).is_none() => {
                return Err(CpuRenderError::InvalidDrawList);
            }
            DrawCmd::ExternalTexture {
                paint: Some(id), ..
            } if list.texture_bg_image(id).is_some_and(|image| {
                list.paint_payloads()
                    .and_then(|p| p.bg_image(image.index()))
                    .is_none()
            }) =>
            {
                return Err(CpuRenderError::InvalidDrawList);
            }
            DrawCmd::PushTransform(_) => transform_depth += 1,
            DrawCmd::PopTransform => {
                transform_depth = transform_depth.saturating_sub(1);
            }
            DrawCmd::PushLayer {
                opacity,
                blend_mode,
                bounds,
                effect,
            } => {
                let spatial = effect
                    .and_then(|id| list.layer_effect(id))
                    .copied()
                    .unwrap_or_default();
                let parent_pixels = stack.last().copied().unwrap_or(panel_pixels);
                let visible = pixel::unit(opacity) > 0.0 || blend_mode.clears_without_source();
                let layer_pixels = if !visible {
                    0
                } else if (!stack.is_empty() && blend_mode.clears_without_source())
                    || transform_depth > 0
                {
                    parent_pixels
                } else {
                    let covered =
                        PixelRect::cover(bounds, extent, scale_factor, spatial.outer_outset());
                    (covered.area() as u64).min(parent_pixels)
                };
                let depth = stack.len() + 1;
                let layer_bytes = layer_pixels.saturating_mul(pixel_bytes);
                if depth_peak.len() <= depth {
                    depth_peak.resize(depth + 1, 0);
                }
                if layer_bytes > depth_peak[depth] {
                    peak_canvas_total =
                        peak_canvas_total.saturating_add(layer_bytes - depth_peak[depth]);
                    depth_peak[depth] = layer_bytes;
                    if rgba8_bytes.saturating_add(peak_canvas_total) > MAX_WORLD_INTERMEDIATE_BYTES
                    {
                        return Err(CpuRenderError::AllocationLimit);
                    }
                }
                stack.push(layer_pixels);
            }
            DrawCmd::PopLayer => {
                stack.pop();
            }
            _ => {}
        }
    }
    Ok(())
}

#[derive(Default)]
pub(crate) struct WorldRaster {
    stack: Vec<u64>,
    depth_peak: Vec<u64>,
    pixels: Vec<u8>,
}

struct WorldPlane {
    clip: [[f64; 4]; 4],
    inverse: [[f64; 3]; 3],
}

impl WorldPlane {
    fn new(clip: [[f32; 4]; 4], bounds: Rect) -> Option<Self> {
        if !clip.iter().flatten().all(|value| value.is_finite()) {
            return None;
        }
        // Normalize homogeneous units relative to the panel so uniform camera rescaling
        // produces identical clip-space coordinates.
        let clip = clip.map(|column| column.map(f64::from));
        let reference_w = clip[3][3]
            .abs()
            .max((clip[0][3] * f64::from(bounds.width)).abs())
            .max((clip[1][3] * f64::from(bounds.height)).abs());
        if !reference_w.is_finite() || reference_w == 0.0 {
            return None;
        }
        let clip = clip.map(|column| column.map(|value| value / reference_w));
        if !clip.iter().flatten().all(|value| value.is_finite()) {
            return None;
        }
        let forward = [
            [clip[0][0], clip[0][1], clip[0][3]],
            [clip[1][0], clip[1][1], clip[1][3]],
            [clip[3][0], clip[3][1], clip[3][3]],
        ];
        let plane = Self {
            clip,
            inverse: invert_3x3(forward)?,
        };
        let [width, height] = [bounds.width, bounds.height];
        let corners = [[0.0, 0.0], [width, 0.0], [0.0, height], [width, height]]
            .map(|[x, y]| plane.clip_zw(f64::from(x), f64::from(y)));
        // Reject panels wholly outside WebGPU clip space (`w > 0 && 0 <= z <= w`).
        if corners.iter().all(|&(_, w)| !w.is_finite() || w <= 0.0)
            || corners.iter().all(|&(z, _)| !z.is_finite() || z < 0.0)
            || corners
                .iter()
                .all(|&(z, w)| !(w - z).is_finite() || w - z < 0.0)
        {
            return None;
        }
        Some(plane)
    }

    fn unproject(&self, [ndc_x, ndc_y]: [f32; 2]) -> Option<[f32; 2]> {
        let [nx, ny] = [f64::from(ndc_x), f64::from(ndc_y)];
        let [c0, c1, c2] = self.inverse;
        let hx = c0[0] * nx + c1[0] * ny + c2[0];
        let hy = c0[1] * nx + c1[1] * ny + c2[1];
        let hw = c0[2] * nx + c1[2] * ny + c2[2];
        if !hw.is_finite() || hw == 0.0 {
            return None;
        }
        let local_x = hx / hw;
        let local_y = hy / hw;
        if !local_x.is_finite() || !local_y.is_finite() {
            return None;
        }
        let (clip_z, clip_w) = self.clip_zw(local_x, local_y);
        if !clip_z.is_finite()
            || !clip_w.is_finite()
            || clip_w <= 0.0
            || clip_z < 0.0
            || clip_z > clip_w
        {
            return None;
        }
        let local = [local_x as f32, local_y as f32];
        local.into_iter().all(f32::is_finite).then_some(local)
    }

    fn clip_zw(&self, x: f64, y: f64) -> (f64, f64) {
        let evaluate =
            |row: usize| self.clip[0][row] * x + self.clip[1][row] * y + self.clip[3][row];
        (evaluate(2), evaluate(3))
    }
}

fn invert_3x3(matrix: [[f64; 3]; 3]) -> Option<[[f64; 3]; 3]> {
    let [x, y, t] = matrix;
    let cross = |[ax, ay, az]: [f64; 3], [bx, by, bz]: [f64; 3]| {
        [ay * bz - az * by, az * bx - ax * bz, ax * by - ay * bx]
    };
    let rows = [cross(y, t), cross(t, x), cross(x, y)];
    let det: f64 = x.into_iter().zip(rows[0]).map(|(a, b)| a * b).sum();
    if !det.is_finite() || det == 0.0 {
        return None;
    }
    let columns = std::array::from_fn(|col| rows.map(|row| row[col] / det));
    columns
        .iter()
        .flatten()
        .all(|value| value.is_finite())
        .then_some(columns)
}

struct WorldImage<'a> {
    pixels: &'a [u8],
    size: [u32; 2],
    bounds: Rect,
    plane: WorldPlane,
    scale: f32,
}

impl WorldImage<'_> {
    fn screen_bounds(&self, extent: PixelRect) -> PixelRect {
        let m = self.plane.clip;
        // The inverse drives scalar coverage. If its rounding error can
        // exceed the NDC guard band, forward corners cannot bound that result.
        let norm = |matrix: [[f64; 3]; 3]| {
            matrix
                .map(|col| col.map(f64::abs).into_iter().sum::<f64>())
                .into_iter()
                .fold(0.0, f64::max)
        };
        let forward = [0, 1, 3].map(|i| [m[i][0], m[i][1], m[i][3]]);
        let condition = norm(forward) * norm(self.plane.inverse);
        if condition * (32.0 * f64::EPSILON) >= f64::from(f32::EPSILON) {
            return extent;
        }
        let mut left = f64::INFINITY;
        let mut right = f64::NEG_INFINITY;
        let mut top = f64::INFINITY;
        let mut bottom = f64::NEG_INFINITY;
        for x in [0.0, f64::from(self.bounds.width)] {
            for y in [0.0, f64::from(self.bounds.height)] {
                let (z, w) = self.plane.clip_zw(x, y);
                if w <= 0.0 || z < 0.0 {
                    return extent;
                }
                let ndc = |i: usize| (m[0][i] * x + m[1][i] * y + m[3][i]) / w;
                let u = (1.0 + ndc(0)) * 0.5 * extent.width() as f64;
                let v = (1.0 - ndc(1)) * 0.5 * extent.height() as f64;
                if !u.is_finite() || !v.is_finite() {
                    return extent;
                }
                left = left.min(u);
                right = right.max(u);
                top = top.min(v);
                bottom = bottom.max(v);
            }
        }
        // Include a guard pixel plus the NDC rounding error of large targets.
        let pad = 1.0 + extent.width().max(extent.height()) as f64 * f64::from(f32::EPSILON) * 2.0;
        PixelRect {
            x0: (left - pad).floor() as i64,
            y0: (top - pad).floor() as i64,
            x1: (right + pad).ceil() as i64,
            y1: (bottom + pad).ceil() as i64,
        }
        .intersection(extent)
    }

    fn sample(&self, point: [f32; 2]) -> Option<pixel::Pixel> {
        let [x, y] = self.plane.unproject(point)?;
        if !geometry::contains(self.bounds, [x, y]) {
            return None;
        }
        let [x, y] = [x, y].map(|value| value * self.scale - 0.5);
        let decode = &*pixel::SRGB8_TO_LINEAR;
        let texel = |x: i32, y: i32| {
            let x = x.clamp(0, self.size[0] as i32 - 1) as usize;
            let y = y.clamp(0, self.size[1] as i32 - 1) as usize;
            let offset = 4 * (y * self.size[0] as usize + x);
            let alpha = f32::from(self.pixels[offset + 3]) / 255.0;
            let linear = |channel: usize| decode[self.pixels[offset + channel] as usize] * alpha;
            [linear(0), linear(1), linear(2), alpha]
        };
        let (left, top) = (x.floor() as i32, y.floor() as i32);
        let (dx, dy) = (x - left as f32, y - top as f32);
        let row = |y| pixel::lerp(texel(left, y), texel(left + 1, y), dx);
        Some(pixel::lerp(row(top), row(top + 1), dy))
    }
}

fn composite_world(
    target: &mut CpuTarget<'_>,
    extent: PixelRect,
    clear: pixel::Pixel,
    image: Option<&WorldImage<'_>>,
) {
    let stride = target.stride;
    let format = target.format;
    match &mut target.pixels {
        crate::Pixels::Words(p) => composite_rows(
            extent,
            clear,
            image,
            pixel::xrgb,
            p.chunks_mut((stride / 4).max(1))
                .map(|row| &mut row[..extent.width()]),
        ),
        crate::Pixels::Bytes(p) => composite_rows(
            extent,
            clear,
            image,
            |c| pixel::encode_bytes(c, format),
            p.chunks_mut(stride.max(1))
                .map(|row| row[..extent.width() * 4].as_chunks_mut::<4>().0),
        ),
    }
}

fn composite_rows<'a, T: Copy + Eq + 'a>(
    extent: PixelRect,
    clear: pixel::Pixel,
    image: Option<&WorldImage<'_>>,
    encode: impl Fn(pixel::Pixel) -> T,
    rows: impl Iterator<Item = &'a mut [T]>,
) {
    let [dx, dy] = [extent.width(), extent.height()].map(|size| 2.0 / size as f32);
    let aabb = image.map_or_else(PixelRect::default, |image| image.screen_bounds(extent));
    let amp = pixel::dither_amp(clear);
    let flat = amp == [0.0; 3]
        || encode(pixel::dither(clear, amp, -1.0)) == encode(pixel::dither(clear, amp, 1.0));
    let encoded = encode(clear);
    for (y, row) in rows.take(extent.height()).enumerate() {
        let exterior = |span: &mut [T], x0: usize| {
            if flat {
                span.fill(encoded);
            } else {
                for (x, dst) in (x0..).zip(span) {
                    *dst = encode(pixel::dither(clear, amp, pixel::ign(x, y)));
                }
            }
        };
        let Some(image) =
            image.filter(|_| !aabb.is_empty() && (aabb.y0..aabb.y1).contains(&(y as i64)))
        else {
            exterior(row, 0);
            continue;
        };
        let x0 = aabb.x0 as usize;
        let x1 = aabb.x1 as usize;
        exterior(&mut row[..x0], 0);
        exterior(&mut row[x1..], x1);
        let ndc_y = 1.0 - (y as f32 + 0.5) * dy;
        // Accumulate the exact product in double precision and round before
        // subtracting one, as in the scalar viewport transform.
        let mut ndc_x = (x0 as f64 + 0.5) * f64::from(dx);
        for (x, dst) in (x0..x1).zip(&mut row[x0..x1]) {
            let u = if x < 1 << 23 {
                ndc_x as f32
            } else {
                (x as f32 + 0.5) * dx
            };
            ndc_x += f64::from(dx);
            let color = image
                .sample([u - 1.0, ndc_y])
                .map_or(clear, |src| pixel::src_over(src, clear));
            *dst = encode(pixel::dither_srgb(color, x, y));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_render::Color;

    #[test]
    fn projected_bounds_match_full_viewport_unprojection() {
        let extent = PixelRect::new(127, 83);
        let bounds = Rect::new(0.0, 0.0, 8.0, 6.0);
        let texels: Vec<_> = (0..8 * 6 * 4).map(|i| (i * 37) as u8).collect();
        let stride = extent.width() * 4 + 3;
        for (matrix, bounds, fallback) in [
            (0.02, 0.0, -0.6),
            (0.02, 0.0, 1.2),
            (-0.15, 0.0, -0.8),
            (0.0, -0.1, -0.4),
        ]
        .map(|(w, z, offset)| {
            (
                [
                    [0.14, 0.03, z, w],
                    [0.04, -0.12, 0.0, 0.0],
                    [0.0; 4],
                    [offset, 0.4, 0.3, 1.0],
                ],
                bounds,
                w < 0.0 || z < 0.0,
            )
        })
        .into_iter()
        .chain([
            // At width 8 the determinant rounds to exactly zero during normalization.
            (
                [
                    [-3.5, 1.0, 0.0, -9.0],
                    [0.5, 1.0, 0.0, -1.0],
                    [0.0, 0.0, 1.0, 0.0],
                    [3.0, 2.0_f32.powi(-60), 0.0, 6.0],
                ],
                Rect::new(0.0, 0.0, 1.125, 1.0),
                true,
            ),
            // Positive w everywhere, but numerically unstable inverse.
            (
                [
                    [0.125, 0.125, 0.0, 0.0],
                    [0.125, 0.125 + f32::EPSILON, 0.0, 0.0],
                    [0.0; 4],
                    [0.0, 0.0, 0.0, 1.0],
                ],
                bounds,
                true,
            ),
        ]) {
            let image = WorldImage {
                pixels: &texels,
                size: [8, 6],
                bounds,
                scale: 1.0,
                plane: WorldPlane::new(matrix, bounds).unwrap(),
            };
            let aabb = image.screen_bounds(extent);
            assert_eq!(aabb == extent, fallback);
            for (clear, format) in [
                ([0.0; 4], CpuPixelFormat::Rgba8Srgb),
                ([0.123, 0.345, 0.05, 0.7], CpuPixelFormat::Bgra8Srgb),
                ([0.123, 0.345, 0.05, 0.7], CpuPixelFormat::Bgrx8Srgb),
                (
                    pixel::premultiply(Color::from_srgb8(16, 18, 22, 255)),
                    CpuPixelFormat::Rgba8Srgb,
                ),
            ] {
                let mut pixels = vec![99; stride * extent.height()];
                let mut expected = pixels.clone();
                let mut words = vec![u32::MAX; 129 * 83];
                composite_world(
                    &mut CpuTarget::from_xrgb32(&mut words, 127, 83, 129, 1.0),
                    extent,
                    clear,
                    Some(&image),
                );
                composite_world(
                    &mut CpuTarget::new(&mut pixels, 127, 83, stride, format, 1.0),
                    extent,
                    clear,
                    Some(&image),
                );
                for y in 0..83 {
                    for x in 0..127 {
                        let p = [
                            (x as f32 + 0.5) * (2.0 / 127.0) - 1.0,
                            1.0 - (y as f32 + 0.5) * (2.0 / 83.0),
                        ];
                        let c = image.sample(p).map_or(clear, |s| pixel::src_over(s, clear));
                        let dithered = pixel::dither_srgb(c, x, y);
                        assert_eq!(words[y * 129 + x], pixel::xrgb(dithered));
                        let mut rgba = pixel::rgba8(dithered);
                        if format == CpuPixelFormat::Bgra8Srgb {
                            rgba.swap(0, 2);
                        } else if format == CpuPixelFormat::Bgrx8Srgb {
                            let [_, r, g, b] = words[y * 129 + x].to_be_bytes();
                            rgba = [b, g, r, 255];
                        }
                        let i = y * stride + x * 4;
                        expected[i..i + 4].copy_from_slice(&rgba);
                    }
                }
                assert!(pixels == expected);
            }
        }
    }
}
