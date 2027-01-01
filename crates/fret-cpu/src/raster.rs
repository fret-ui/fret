use fret_render::{
    BlendMode, ClipBox, ColorTransfer, DrawCmd, DrawList, Rect, TextureId,
    glyph::{GammaParams, GlyphCoverage},
};
use rustc_hash::FxHashMap;

use crate::blur::{Blur, LayerFilters};
use crate::clip::ClipGeometry;
use crate::geometry::{PixelRect, contains};
use crate::pixel::{
    Pixel, blend, dither_srgb, filter, lerp, premultiply, rgba8, saturate, scale, src_over, unit,
};
use crate::scene::{Draw, Layer, Op, Scene, blur_radius};
use crate::texture::Sprite;
use crate::{
    BackdropPolicy, CpuMaterialHook, CpuMaterialSample, CpuPixelFormat, CpuRenderError, CpuTexture,
};

pub(crate) struct Frame<'a> {
    pub list: &'a DrawList,
    pub scene: &'a Scene,
    pub textures: &'a FxHashMap<TextureId, CpuTexture>,
    pub material: Option<&'a dyn CpuMaterialHook>,
    pub backdrop: BackdropPolicy,
    pub clear: Pixel,
    pub glyph_presentation: (GammaParams, ColorTransfer),
    pub extent: PixelRect,
    pub scale: f32,
    pub replay: &'a [PixelRect],
}

#[derive(Debug, Default)]
pub(crate) struct Scratch {
    canvases: Vec<Canvas>,
    blur: Blur,
    filters: LayerFilters,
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

pub(crate) fn peak_canvas_bytes(scene: &mut Scene, regions: &[PixelRect]) -> u64 {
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
        let root_pixels = (replay.area() as u64).saturating_mul(pixel_bytes);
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
                    let px = (rect.area() as u64).saturating_mul(pixel_bytes);
                    if layer.effect.is_spatial() {
                        filter_peak = filter_peak.max(px.saturating_mul(3));
                    }
                    let cov = if layer.seeded {
                        (rect.area() as u64).saturating_mul(coverage_bytes)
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
    depth_peak
        .iter()
        .copied()
        .fold(filter_peak, |total, (px, cov)| {
            total.saturating_add(px).saturating_add(cov)
        })
}

impl Canvas {
    fn reset(
        &mut self,
        rect: PixelRect,
        clear: Pixel,
        seed: Option<&Canvas>,
    ) -> Result<(), CpuRenderError> {
        self.rect = rect;
        self.seeded = seed.is_some();
        let area = rect.area();
        reserve_vec(&mut self.pixels, area)?;
        self.pixels.resize(area, clear);
        self.pixels.fill(clear);
        self.coverage.clear();
        if let Some(seed) = seed {
            let overlap = rect.intersection(seed.rect);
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
    pub y0: usize,
    pub y1: usize,
    pub stride: usize,
    pub format: CpuPixelFormat,
}

impl Frame<'_> {
    pub fn render_band(
        &self,
        scratch: &mut Scratch,
        band: Band<'_>,
        damage: &[PixelRect],
    ) -> Result<usize, CpuRenderError> {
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
                let row =
                    &mut band.pixels[start + dirty.x0 as usize * 4..start + dirty.x1 as usize * 4];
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

    fn replay(&self, scratch: &mut Scratch, bounds: PixelRect) -> Result<(), CpuRenderError> {
        let Scratch {
            canvases,
            blur,
            filters,
        } = scratch;
        if canvases.is_empty() {
            canvases
                .try_reserve_exact(1)
                .map_err(|_| CpuRenderError::AllocationLimit)?;
            canvases.push(Canvas::default());
        }
        canvases[0].reset(bounds, self.clear, None)?;
        let mut depth = 0;
        let mut cursor = 0;
        while let Some(op) = self.scene.ops.get(cursor) {
            match *op {
                Op::Draw(ref draw) => self.draw(draw, &mut canvases[depth], blur, depth == 0),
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
                    top[0].reset(rect, [0.0; 4], layer.seeded.then(|| &stack[depth - 1]))?;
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

    fn draw(&self, draw: &Draw, canvas: &mut Canvas, blur: &mut Blur, root: bool) {
        let pixels = draw.bounds.intersection(canvas.rect);
        if pixels.is_empty() {
            return;
        }
        let command = &self.list.commands()[draw.command];
        let snapped = |bounds| {
            draw.space
                .pixel_snap(self.scale, self.list.pixel_origin())
                .map_or(bounds, |snap| snap.rect(bounds))
        };
        let derivative = draw.space.derivative;
        let local = |x, y| draw.space.inverse.point(self.point(x, y));
        let clip = |x, y| {
            if draw.clip_needed {
                self.coverage(draw.clip, x, y)
            } else {
                1.0
            }
        };
        match *command {
            DrawCmd::SdfQuad { .. } => {
                let quad = &self.scene.quads[draw.quad.expect("prepared quad")];
                paint_pixels(canvas, pixels, |x, y| {
                    let ring_clip = if draw.ring_clip_needed {
                        self.coverage(draw.ring_clip, x, y)
                    } else {
                        1.0
                    };
                    let color = quad.paint_clipped(local(x, y), clip(x, y), ring_clip);
                    if root {
                        dither_srgb(color, x as usize, y as usize)
                    } else {
                        color
                    }
                });
            }
            DrawCmd::Sprite {
                bounds,
                texture,
                uv,
                tint,
                paint: _,
            }
            | DrawCmd::ExternalTexture {
                bounds,
                texture,
                uv,
                tint,
                paint: _,
            } => {
                let Some(texture) = self.textures.get(&texture) else {
                    return;
                };
                let external = matches!(command, DrawCmd::ExternalTexture { .. });
                let Some(resolved) = self.list.resolve_cmd(command) else {
                    return;
                };
                let bg_image = resolved.background;
                let paint_params = resolved.texture;
                let bounds = snapped(bounds);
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
                    fit: resolved.fit,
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
                        Some((image, payload)) => sprite.sample_bg_image(point, payload, image),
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
            DrawCmd::GlyphRun {
                flags, gradient, ..
            } => {
                let (gamma, transfer) = self.glyph_presentation;
                let gradient = gradient
                    .and_then(|id| self.list.glyph_gradient(id))
                    .and_then(|(gradient, bounds)| {
                        crate::glyph::GlyphGradient::new(gradient, bounds)
                    });
                let mut ink = None;
                for (mask, color) in &self.scene.masks[draw.masks.clone()] {
                    let color = *color;
                    let coverage = match ink {
                        Some((previous, coverage)) if previous == color => coverage,
                        _ => {
                            let coverage = GlyphCoverage::new(color, gamma, transfer);
                            ink = Some((color, coverage));
                            coverage
                        }
                    };
                    let gradient = gradient
                        .as_ref()
                        .filter(|_| !mask.has_native_color(flags.tint_color_glyphs()));
                    let pixels = draw.space.bounds(mask.bounds, pixels, self.scale, 0.0);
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
                                .unwrap_or_else(|| {
                                    mask.sample(point, color, flags.tint_color_glyphs(), coverage)
                                }),
                                clip(x, y),
                            )
                        } else {
                            [0.0; 4]
                        }
                    });
                }
            }
            DrawCmd::BackdropBlur {
                bounds,
                corners,
                radius,
                opacity,
                saturation,
            } => {
                let bounds = snapped(bounds);
                let contour = ClipBox::new(bounds, corners).resolve(None);
                let contour = ClipGeometry::from_box(contour, derivative);
                let opacity = unit(opacity);
                let backdrop_coverage = |x, y| {
                    let point = local(x, y);
                    if contains(bounds, point) {
                        opacity * clip(x, y).min(contour.coverage(point, derivative, &[]))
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
            DrawCmd::CustomMaterial {
                bounds,
                material,
                payload,
                opacity,
                vertex_count,
            } => {
                let Some(hook) = self.material else {
                    return;
                };
                let payload = self.list.material_payload(payload).unwrap_or_default();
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
            _ => {}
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
