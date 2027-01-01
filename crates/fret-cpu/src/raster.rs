use fret_render::{
    BlendMode, ClipBox, ColorTransfer, DamageRegion, Rect, TextureId,
    glyph::{GammaParams, GlyphCoverage},
};
use rustc_hash::FxHashMap;

use crate::blur::{Blur, LayerFilters};
use crate::clip::ClipGeometry;
use crate::geometry::{PixelRect, contains, scanline};
use crate::pixel::{
    Pixel, blend, dither_srgb, filter, lerp, premultiply, rgba8, saturate, scale, src_over, unit,
};
use crate::quad::Spans;
use crate::scene::{Draw, Layer, Op, Paint, PreparedSprite, Scene, blur_radius};
use crate::span::{self, GlyphLut, Solid};
use crate::texture::Sprite;
use crate::{
    BackdropPolicy, CpuMaterialHook, CpuMaterialSample, CpuPixelFormat, CpuRenderError, CpuTexture,
};

#[derive(Default)]
pub(crate) struct Frame {
    pub scene: Scene,
    pub textures: FxHashMap<TextureId, CpuTexture>,
    pub material: Option<Box<dyn CpuMaterialHook>>,
    pub backdrop: BackdropPolicy,
    pub clear: Pixel,
    pub glyph_presentation: (GammaParams, ColorTransfer),
    pub extent: PixelRect,
    pub scale: f32,
    pub replay: [PixelRect; DamageRegion::MAX_RECTS],
    pub dirty: [PixelRect; DamageRegion::MAX_RECTS],
    pub count: usize,
}

#[derive(Debug, Default)]
pub(crate) struct Scratch {
    canvases: Vec<Canvas>,
    blur: Blur,
    filters: LayerFilters,
    lut: GlyphLut,
}

#[derive(Debug, Default)]
struct Canvas {
    pixels: Vec<Pixel>,
    coverage: Vec<f32>,
    rect: PixelRect,
    seeded: bool,
}

pub(crate) fn reserve_vec<T>(buf: &mut Vec<T>, len: usize) -> Result<(), CpuRenderError> {
    if len > buf.capacity() {
        buf.try_reserve_exact(len.saturating_sub(buf.len()))
            .map_err(|_| CpuRenderError::AllocationLimit)?;
    }
    Ok(())
}

pub(crate) fn peak_canvas_bytes(
    scene: &mut Scene,
    regions: &[PixelRect],
) -> Result<u64, CpuRenderError> {
    let pixel_bytes = size_of::<Pixel>() as u64;
    let coverage_bytes = size_of::<f32>() as u64;
    let mut filter_peak = 0;
    let depth_peak = &mut scene.depth_peak;
    let rects = &mut scene.canvas_stack;
    depth_peak.clear();
    for &replay in regions {
        if replay.is_empty() {
            continue;
        }
        rects.clear();
        rects.push(replay);
        let root_pixels = (replay
            .checked_area()
            .ok_or(CpuRenderError::AllocationLimit)? as u64)
            .saturating_mul(pixel_bytes);
        if depth_peak.is_empty() {
            depth_peak.push((root_pixels, 0));
        } else {
            depth_peak[0].0 = depth_peak[0].0.max(root_pixels);
        }
        let mut cursor = 0;
        while let Some(op) = scene.ops.get(cursor) {
            match *op {
                Op::Draw(_) => {}
                Op::Begin(id) => {
                    let layer = &scene.layers[id];
                    let current_depth = rects.len() - 1;
                    let parent = rects[current_depth];
                    let rect = layer.canvas_bounds(parent, current_depth > 0);
                    if !layer.visible || rect.is_empty() {
                        cursor = layer.end;
                        continue;
                    }
                    let next_depth = current_depth + 1;
                    let area = rect.checked_canvas_area()? as u64;
                    let px = area.saturating_mul(pixel_bytes);
                    if layer.effect.is_spatial() {
                        filter_peak = filter_peak.max(px.saturating_mul(3));
                    }
                    let cov = if layer.seeded {
                        area.saturating_mul(coverage_bytes)
                    } else {
                        0
                    };
                    if depth_peak.len() <= next_depth {
                        depth_peak.resize(next_depth + 1, (0, 0));
                    }
                    depth_peak[next_depth].0 = depth_peak[next_depth].0.max(px);
                    depth_peak[next_depth].1 = depth_peak[next_depth].1.max(cov);
                    rects.push(rect);
                }
                Op::End(_) => {
                    rects.pop();
                }
            }
            cursor += 1;
        }
    }
    Ok(depth_peak
        .iter()
        .copied()
        .fold(filter_peak, |total, (px, cov)| {
            total.saturating_add(px).saturating_add(cov)
        }))
}

impl Canvas {
    fn reset(
        &mut self,
        rect: PixelRect,
        clear: Option<Pixel>,
        seed: Option<&Canvas>,
    ) -> Result<(), CpuRenderError> {
        self.rect = rect;
        self.seeded = seed.is_some();
        let area = rect.checked_canvas_area()?;
        reserve_vec(&mut self.pixels, area)?;
        let overlap = seed.map(|seed| rect.intersection(seed.rect));
        if let Some(clear) = clear.filter(|_| overlap != Some(rect)) {
            self.pixels.clear();
            self.pixels.resize(area, clear);
        } else {
            // Safe Vec growth still has to initialize new elements.
            self.pixels.resize(area, [0.0; 4]);
        }
        self.coverage.clear();
        if let Some((seed, overlap)) = seed.zip(overlap) {
            if !overlap.is_empty() {
                for y in overlap.y0..overlap.y1 {
                    let src = seed.rect.index(overlap.x0, y);
                    let dst = rect.index(overlap.x0, y);
                    let width = overlap.width();
                    self.pixels[dst..dst + width].copy_from_slice(&seed.pixels[src..src + width]);
                }
            }
            reserve_vec(&mut self.coverage, area)?;
            self.coverage.resize(area, 0.0);
        }
        Ok(())
    }

    fn fill(&mut self, y: i64, x0: i64, x1: i64, fill: Solid) {
        if x0 >= x1 || fill.color[3] <= 0.0 {
            return;
        }
        let start = self.rect.index(x0, y);
        let end = start + (x1 - x0) as usize;
        if self.seeded {
            for c in &mut self.coverage[start..end] {
                *c += fill.color[3] * (1.0 - *c);
            }
        }
        fill.fill(&mut self.pixels[start..end], x0 as usize, y as usize);
    }

    fn isolate(&mut self, parent: &Canvas) {
        let overlap = self.rect.intersection(parent.rect);
        for y in overlap.y0..overlap.y1 {
            for x in overlap.x0..overlap.x1 {
                let i = self.rect.index(x, y);
                let dst = parent.pixels[parent.rect.index(x, y)];
                let src = self.pixels[i];
                let keep = scene_keep(dst, src, self.coverage[i]);
                self.pixels[i] = std::array::from_fn(|channel| src[channel] - dst[channel] * keep);
            }
        }
        self.seeded = false;
    }

    fn sample(&self, x: i64, y: i64) -> Pixel {
        if self.rect.contains(x, y) {
            self.pixels[self.rect.index(x, y)]
        } else {
            [0.0; 4]
        }
    }

    fn paint(&mut self, index: usize, source: Pixel) {
        if self.seeded {
            let coverage = &mut self.coverage[index];
            *coverage += source[3] * (1.0 - *coverage);
        }
        self.pixels[index] = src_over(source, self.pixels[index]);
    }
}

pub(crate) struct Band<'a> {
    pub pixels: &'a mut [u8],
    pub x0: usize,
    pub y0: usize,
    pub y1: usize,
    pub stride: usize,
    pub format: CpuPixelFormat,
}

impl Frame {
    pub fn render_band(
        &self,
        scratch: &mut Scratch,
        band: Band<'_>,
    ) -> Result<usize, CpuRenderError> {
        let damage = &self.dirty[..self.count];
        let clip = PixelRect {
            y0: band.y0 as i64,
            y1: band.y1 as i64,
            ..self.extent
        };
        let mut count = 0;
        for (i, &region) in damage.iter().enumerate() {
            let dirty = region.intersection(clip);
            if dirty.is_empty() {
                continue;
            }
            let replay = if dirty == region {
                self.replay[i]
            } else {
                self.scene.replay_region(dirty, self.extent)
            };
            self.replay(scratch, replay)?;
            let canvas = &scratch.canvases[0];
            for y in dirty.y0..dirty.y1 {
                let start = (y as usize - band.y0) * band.stride;
                let row = &mut band.pixels[start + (dirty.x0 as usize - band.x0) * 4
                    ..start + (dirty.x1 as usize - band.x0) * 4];
                if i == 0 {
                    let offset = canvas.rect.index(dirty.x0, y);
                    let src = &canvas.pixels[offset..offset + dirty.width()];
                    let pairs = src.iter().zip(row.as_chunks_mut::<4>().0);
                    match band.format {
                        CpuPixelFormat::Rgba8Srgb => {
                            for (&c, dst) in pairs {
                                *dst = rgba8(c);
                            }
                        }
                        CpuPixelFormat::Bgra8Srgb => {
                            for (&c, dst) in pairs {
                                let [r, g, b, a] = rgba8(c);
                                *dst = [b, g, r, a];
                            }
                        }
                    }
                    count += dirty.width();
                    continue;
                }
                for (x, pixel) in (dirty.x0..dirty.x1).zip(row.as_chunks_mut::<4>().0) {
                    // Outward rounding can create a shared physical edge pixel.
                    if damage[..i].iter().any(|&prior| prior.contains(x, y)) {
                        continue;
                    }
                    *pixel = rgba8(canvas.pixels[canvas.rect.index(x, y)]);
                    if band.format == CpuPixelFormat::Bgra8Srgb {
                        pixel.swap(0, 2);
                    }
                    count += 1;
                }
            }
        }
        Ok(count)
    }

    fn opaque_background(&self, bounds: PixelRect) -> bool {
        let mut cursor = 0;
        while let Some(op) = self.scene.ops.get(cursor) {
            match op {
                Op::Begin(id) => {
                    let layer = &self.scene.layers[*id];
                    if layer.visible && !layer.canvas_bounds(bounds, false).is_empty() {
                        return false;
                    }
                    cursor = layer.end;
                    continue;
                }
                Op::Draw(draw) if !draw.bounds.intersection(bounds).is_empty() => {
                    let Paint::Quad(id) = draw.paint else {
                        return false;
                    };
                    return matches!(
                        self.scene.quad_spans(id),
                        Some(Spans::SolidAxisRect {rect,fill})
                            if fill.color[3]==1.0 && rect.intersection(bounds)==bounds
                    );
                }
                _ => {}
            }
            cursor += 1;
        }
        false
    }

    fn replay(&self, scratch: &mut Scratch, bounds: PixelRect) -> Result<(), CpuRenderError> {
        let Scratch {
            canvases,
            blur,
            filters,
            lut,
        } = scratch;
        if canvases.is_empty() {
            canvases
                .try_reserve_exact(1)
                .map_err(|_| CpuRenderError::AllocationLimit)?;
            canvases.push(Canvas::default());
        }
        let clear = (!self.opaque_background(bounds)).then_some(self.clear);
        canvases[0].reset(bounds, clear, None)?;
        let mut depth = 0;
        let mut cursor = 0;
        while let Some(op) = self.scene.ops.get(cursor) {
            match *op {
                Op::Draw(ref draw) => self.draw(draw, &mut canvases[depth], blur, lut, depth == 0),
                Op::Begin(id) => {
                    let layer = &self.scene.layers[id];
                    let parent = canvases[depth].rect;
                    let rect = layer.canvas_bounds(parent, depth > 0);
                    if !layer.visible || rect.is_empty() {
                        cursor = layer.end;
                        continue;
                    }
                    depth += 1;
                    if canvases.len() <= depth {
                        canvases
                            .try_reserve(1)
                            .map_err(|_| CpuRenderError::AllocationLimit)?;
                        canvases.push(Canvas::default());
                    }
                    let (stack, top) = canvases.split_at_mut(depth);
                    top[0].reset(
                        rect,
                        Some([0.0; 4]),
                        layer.seeded.then(|| &stack[depth - 1]),
                    )?;
                }
                Op::End(id) => {
                    let (stack, top) = canvases.split_at_mut(depth);
                    let (ancestors, parent) = stack.split_at_mut(depth - 1);
                    let layer = &self.scene.layers[id];
                    let source = &mut top[0];
                    if layer.effect.is_spatial() {
                        if source.seeded {
                            source.isolate(&parent[0]);
                        }
                        filters.apply(
                            &mut source.pixels,
                            [source.rect.width(), source.rect.height()],
                            layer.effect,
                            self.scale,
                        )?;
                    }
                    self.resolve_layer(layer, source, &mut parent[0], ancestors.last());
                    depth -= 1;
                }
            }
            cursor += 1;
        }
        Ok(())
    }

    fn resolve_layer(
        &self,
        layer: &Layer,
        source: &Canvas,
        parent: &mut Canvas,
        underlay: Option<&Canvas>,
    ) {
        let matrix = layer.effect.color_matrix.as_ref();
        let overlap = source.rect.intersection(parent.rect);
        for y in overlap.y0..overlap.y1 {
            for x in overlap.x0..overlap.x1 {
                let j = source.rect.index(x, y);
                let i = parent.rect.index(x, y);
                let src = source.pixels[j];
                let dst = parent.pixels[i];
                let clip = if layer.deferred_clip || matrix.is_some() || source.seeded {
                    self.coverage(layer.clip, x, y)
                } else {
                    1.0
                };
                if clip == 0.0 {
                    continue;
                }
                let filter_clip = if layer.deferred_clip { 1.0 } else { clip };
                if layer.mode.is_destination_mask() {
                    let alpha = matrix.map_or(src, |matrix| filter(src, matrix, filter_clip))[3]
                        * layer.opacity;
                    let remove = if layer.mode == BlendMode::DstOut {
                        alpha
                    } else {
                        1.0 - alpha
                    };
                    let keep = unit(1.0 - clip * remove);
                    if parent.seeded
                        && let Some(underlay) = underlay
                    {
                        let background = underlay.sample(x, y);
                        parent.pixels[i] = lerp(background, dst, keep);
                        parent.coverage[i] *= keep;
                    } else {
                        parent.pixels[i] = scale(dst, keep);
                    }
                } else if source.seeded {
                    let mut keep = scene_keep(dst, src, source.coverage[j]);
                    let (color, opacity) = if let Some(matrix) = matrix {
                        let isolated =
                            std::array::from_fn(|channel| src[channel] - dst[channel] * keep);
                        let mapped = filter(isolated, matrix, clip);
                        let max_keep = if dst[3] > 0.0 {
                            ((1.0 - mapped[3]) / dst[3]).min(1.0)
                        } else {
                            1.0
                        };
                        keep = (keep + isolated[3] - mapped[3]).clamp(0.0, max_keep);
                        (
                            std::array::from_fn(|channel| dst[channel] * keep + mapped[channel]),
                            layer.opacity,
                        )
                    } else {
                        (src, layer.opacity * clip)
                    };
                    parent.pixels[i] = lerp(dst, color, opacity);
                    if parent.seeded {
                        let coverage = &mut parent.coverage[i];
                        *coverage += opacity * (1.0 - keep) * (1.0 - *coverage);
                    }
                } else {
                    let weight = if layer.deferred_clip {
                        clip * layer.opacity
                    } else {
                        layer.opacity
                    };
                    let mut src = scale(
                        matrix.map_or(src, |matrix| filter(src, matrix, filter_clip)),
                        weight,
                    );
                    if underlay.is_none() && !layer.mode.reads_destination() {
                        src = dither_srgb(src, x as usize, y as usize);
                    }
                    if layer.mode == BlendMode::SrcIn {
                        let keep = 1.0 - clip;
                        let (seed, dst_alpha) = if let Some(underlay) =
                            underlay.filter(|_| parent.seeded)
                        {
                            let seed = underlay.sample(x, y);
                            let dst_alpha =
                                unit(dst[3] - seed[3] * scene_keep(seed, dst, parent.coverage[i]));
                            parent.coverage[i] *= keep + src[3];
                            (seed, dst_alpha)
                        } else {
                            ([0.0; 4], dst[3])
                        };
                        parent.pixels[i] = std::array::from_fn(|channel| {
                            src[channel] * dst_alpha
                                + dst[channel] * keep
                                + seed[channel] * (clip - src[3] * dst_alpha)
                        });
                    } else {
                        parent.pixels[i] = blend(src, dst, layer.mode);
                        if parent.seeded {
                            let coverage = &mut parent.coverage[i];
                            *coverage += src[3] * (1.0 - *coverage);
                        }
                    }
                }
            }
        }
    }

    fn draw(
        &self,
        draw: &Draw,
        canvas: &mut Canvas,
        blur: &mut Blur,
        lut: &mut GlyphLut,
        root: bool,
    ) {
        let pixels = draw.bounds.intersection(canvas.rect);
        if pixels.is_empty() {
            return;
        }
        let derivative = draw.space.derivative;
        let local = |x, y| draw.space.inverse.point(self.point(x, y));
        let clip = |x, y| {
            if draw.clip_needed {
                self.coverage(draw.clip, x, y)
            } else {
                1.0
            }
        };
        match draw.paint {
            Paint::Quad(id) => {
                let quad = &self.scene.quads[id];
                let spans = self.scene.quad_spans(id);
                let style = quad.style(&self.scene.quad_styles);
                if let Some(Spans::SolidAxisRect { rect, fill }) = spans {
                    let rect = rect.intersection(pixels);
                    for y in rect.y0..rect.y1 {
                        canvas.fill(y, rect.x0, rect.x1, fill);
                    }
                    return;
                }
                for y in pixels.y0..pixels.y1 {
                    let edge = |canvas: &mut Canvas, x0: i64, x1: i64| {
                        let mut next = scanline(draw.space, self.scale, x0, y);
                        for x in x0..x1 {
                            let ring_clip = if draw.ring_clip_needed {
                                self.coverage(draw.ring_clip, x, y)
                            } else {
                                1.0
                            };
                            let src = quad.paint_clipped(style, next(), clip(x, y), ring_clip);
                            if src[3] > 0.0 {
                                let color = if root {
                                    dither_srgb(src, x as usize, y as usize)
                                } else {
                                    src
                                };
                                canvas.paint(canvas.rect.index(x, y), color);
                            }
                        }
                    };
                    if let Some(Spans::RoundedSolidCard {
                        core,
                        body,
                        fill,
                        uniform,
                    }) = spans
                    {
                        let (span, paint) = if (core.y0..core.y1).contains(&y) {
                            (body, fill)
                        } else if (body.y0..body.y1).contains(&y) {
                            (core, fill)
                        } else if uniform {
                            // Both rounded contours have a flat edge across this strip.
                            (
                                core,
                                Solid::new(
                                    quad.paint_clipped(style, local(core.x0, y), 1.0, 1.0),
                                    root,
                                ),
                            )
                        } else {
                            edge(canvas, pixels.x0, pixels.x1);
                            continue;
                        };
                        let left = span.x0.clamp(pixels.x0, pixels.x1);
                        let right = span.x1.clamp(pixels.x0, pixels.x1);
                        edge(canvas, pixels.x0, left);
                        canvas.fill(y, left, right, paint);
                        edge(canvas, right, pixels.x1);
                    } else {
                        edge(canvas, pixels.x0, pixels.x1);
                    }
                }
            }
            Paint::Sprite(id) => {
                let PreparedSprite {
                    bounds,
                    texture,
                    uv,
                    tint,
                    external,
                    paint: paint_params,
                    fit,
                    background: bg_image,
                } = self.scene.sprites[id];
                let texture = &self.textures[&texture];
                let contour = ClipBox::new(bounds, paint_params.corners)
                    .with_corner_smoothing(paint_params.corner_smoothing)
                    .resolve(None);
                let contour = ClipGeometry::from_box(contour, derivative);
                let antialias = draw.space.antialias_texture_edges(paint_params.corners);
                let sprite = Sprite {
                    texture,
                    bounds: if antialias {
                        Rect::new(0.0, 0.0, bounds.width, bounds.height)
                    } else {
                        bounds
                    },
                    uv,
                    tint,
                    paint: paint_params,
                    fit,
                    external,
                };
                paint_pixels(canvas, pixels, |x, y| {
                    let point = local(x, y);
                    if !antialias && !contains(bounds, point) {
                        return [0.0; 4];
                    }
                    let coverage = clip(x, y).min(contour.coverage(point, derivative, &[]));
                    if coverage == 0.0 {
                        return [0.0; 4];
                    }
                    let point = if antialias {
                        [
                            (point[0] - bounds.x).clamp(0.0, bounds.width),
                            (point[1] - bounds.y).clamp(0.0, bounds.height),
                        ]
                    } else {
                        point
                    };
                    let sample = match bg_image {
                        Some((image, payload)) => sprite.sample_bg_image(point, &payload, image),
                        None => sprite.sample(point),
                    };
                    let color = scale(sample, coverage);
                    if root && external {
                        dither_srgb(color, x as usize, y as usize)
                    } else {
                        color
                    }
                });
            }
            Paint::GlyphRun {
                start,
                end,
                gradient,
                tint,
            } => {
                let (gamma, transfer) = self.glyph_presentation;
                let gradient = gradient.map(|id| &self.scene.gradients[id]);
                let mut ink = None;
                for (mask, color) in &self.scene.masks[start..end] {
                    let color = *color;
                    let coverage = match ink {
                        Some((previous, coverage)) if previous == color => coverage,
                        _ => {
                            let coverage = GlyphCoverage::new(color, gamma, transfer);
                            ink = Some((color, coverage));
                            coverage
                        }
                    };
                    let gradient = gradient.filter(|_| !mask.has_native_color(tint));
                    let pixels = draw.space.bounds(mask.bounds, pixels, self.scale, 0.0);
                    if !draw.clip_needed
                        && gradient.is_none()
                        && !tint
                        && let Some(rows) = mask.alpha_rows(draw.space, self.scale, pixels)
                    {
                        let table =
                            lut.get(color, rows.strength, self.glyph_presentation, coverage);
                        for (y, mask) in (pixels.y0..pixels.y1).zip(rows.data.chunks(rows.stride)) {
                            let start = canvas.rect.index(pixels.x0, y);
                            let end = start + pixels.width();
                            let mask = &mask[..pixels.width()];
                            span::glyph_row(&mut canvas.pixels[start..end], mask, table);
                            if canvas.seeded {
                                for (c, &alpha) in canvas.coverage[start..end].iter_mut().zip(mask)
                                {
                                    *c += table[alpha as usize][3] * (1.0 - *c);
                                }
                            }
                        }
                        continue;
                    }
                    paint_pixels(canvas, pixels, |x, y| {
                        let point = local(x, y);
                        if contains(mask.bounds, point) {
                            let (color, coverage) =
                                gradient.map_or((color, coverage), |gradient| {
                                    let color = gradient.color(point, color.a);
                                    (color, GlyphCoverage::new(color, gamma, transfer))
                                });
                            scale(
                                mask.sample_distance(
                                    point,
                                    derivative,
                                    [x as usize, y as usize],
                                    color,
                                    coverage,
                                )
                                .unwrap_or_else(|| mask.sample(point, color, tint, coverage)),
                                clip(x, y),
                            )
                        } else {
                            [0.0; 4]
                        }
                    });
                }
            }
            Paint::BackdropBlur {
                bounds,
                corners,
                radius,
                opacity,
                saturation,
            } => {
                let contour = ClipBox::new(bounds, corners).resolve(None);
                let geometry = ClipGeometry::from_box(contour, derivative);
                let inner = if draw.clip_needed {
                    PixelRect::default()
                } else {
                    crate::clip::interior(contour, geometry, draw.space, draw.bounds, self.scale)
                };
                let opacity = unit(opacity);
                let backdrop_coverage = |x, y| {
                    if inner.contains(x, y) {
                        return opacity;
                    }
                    let point = local(x, y);
                    if contains(bounds, point) {
                        opacity * clip(x, y).min(geometry.coverage(point, derivative, &[]))
                    } else {
                        0.0
                    }
                };
                match self.backdrop {
                    BackdropPolicy::Blur => {
                        let Canvas {
                            pixels: dst,
                            rect,
                            seeded,
                            coverage,
                        } = canvas;
                        let saturation = if saturation.is_finite() {
                            saturation.max(0.0)
                        } else {
                            1.0
                        };
                        blur.apply(
                            dst,
                            *rect,
                            pixels,
                            blur_radius(radius, self.scale, self.extent),
                            |x, y, filtered, dst| {
                                let weight = backdrop_coverage(x, y);
                                if weight > 0.0 {
                                    *dst = lerp(*dst, saturate(filtered, saturation), weight);
                                    if *seeded {
                                        let coverage = &mut coverage[rect.index(x, y)];
                                        *coverage += weight * (1.0 - *coverage);
                                    }
                                }
                            },
                        );
                    }
                    BackdropPolicy::TintedFallback { tint } => {
                        let tint = premultiply(tint);
                        paint_pixels(canvas, pixels, |x, y| scale(tint, backdrop_coverage(x, y)));
                    }
                }
            }
            Paint::CustomMaterial {
                bounds,
                material,
                payload,
                opacity,
                vertex_count,
            } => {
                let Some(hook) = &self.material else {
                    return;
                };
                let payload = &self.scene.payloads[payload.0..payload.1];
                paint_pixels(canvas, pixels, |x, y| {
                    let point = local(x, y);
                    let coverage = clip(x, y);
                    if coverage == 0.0 || !contains(bounds, point) {
                        return [0.0; 4];
                    }
                    let color = hook.sample(CpuMaterialSample {
                        material,
                        bounds,
                        point,
                        payload,
                        vertex_count,
                    });
                    scale(premultiply(color), coverage * unit(opacity))
                });
            }
            Paint::Pending | Paint::Skipped => unreachable!("unprepared draw"),
        }
    }

    fn point(&self, x: i64, y: i64) -> [f32; 2] {
        [(x as f32 + 0.5) / self.scale, (y as f32 + 0.5) / self.scale]
    }

    fn coverage(&self, clip: Option<usize>, x: i64, y: i64) -> f32 {
        self.scene.coverage(clip, [x, y], self.point(x, y))
    }
}

fn paint_pixels(canvas: &mut Canvas, rect: PixelRect, mut sample: impl FnMut(i64, i64) -> Pixel) {
    for y in rect.y0..rect.y1 {
        for x in rect.x0..rect.x1 {
            let source = sample(x, y);
            if source[3] > 0.0 {
                canvas.paint(canvas.rect.index(x, y), source);
            }
        }
    }
}

fn scene_keep(underlay: Pixel, result: Pixel, coverage: f32) -> f32 {
    underlay
        .into_iter()
        .zip(result)
        .fold(1.0 - coverage, |keep, (before, after)| {
            if before > 0.0 {
                keep.min(after / before.max(1e-20))
            } else {
                keep
            }
        })
        .clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests;
