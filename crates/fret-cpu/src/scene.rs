use fret_render::{
    Affine2d, BgImagePaint, BlendMode, Color, Corners, DrawCmd, DrawList, FontResolver,
    GlyphRunSource, GpuBgImagePayload, LayerEffect, MaterialId, Rect, TextureFit, TextureId,
    TexturePaint, UvRect, layer_pixel_bounds,
};
use rustc_hash::FxHashMap;

use crate::clip::{ClipGeometry, ResolvedClip};
use crate::geometry::{PixelRect, Space, affine};
use crate::glyph::{CpuGlyphCache, GlyphPass, GlyphReplay, PlacedMask};
use crate::pixel::unit;
use crate::quad::Quad;
use crate::{BackdropPolicy, CpuFrameStats, CpuMaterialHook, CpuRenderError, CpuTexture};

pub(crate) struct Setup<'a> {
    pub list: &'a DrawList,
    pub world: bool,
    pub fonts: &'a dyn FontResolver,
    pub textures: &'a FxHashMap<TextureId, CpuTexture>,
    pub material: Option<&'a dyn CpuMaterialHook>,
    pub replay: &'a [PixelRect],
    pub extent: PixelRect,
    pub scale: f32,
    pub backdrop: BackdropPolicy,
}

#[derive(Debug, Default)]
pub(crate) struct Scene {
    pub ops: Vec<Op>,
    pub masks: Vec<(PlacedMask, Color)>,
    pub layers: Vec<Layer>,
    pub quads: Vec<Quad>,
    pub sprites: Vec<PreparedSprite>,
    pub gradients: Vec<crate::glyph::GlyphGradient>,
    pub payloads: Vec<u8>,
    clips: Vec<ResolvedClip>,
    planes: Vec<[f32; 4]>,
    transforms: Vec<Option<Space>>,
    clip_stack: Vec<(usize, Option<usize>)>,
    layer_stack: Vec<usize>,
    backdrops: Vec<(PixelRect, usize)>,
    spatial: Vec<SpatialInput>,
    pub canvas_stack: Vec<PixelRect>,
    pub depth_peak: Vec<(u64, u64)>,
}

#[derive(Debug)]
struct SpatialInput {
    output: PixelRect,
    source: PixelRect,
}

#[derive(Debug)]
pub(crate) enum Op {
    Draw(Draw),
    Begin(usize),
    End(usize),
}

#[derive(Debug)]
pub(crate) struct Draw {
    pub command: usize,
    pub space: Space,
    pub clip: Option<usize>,
    pub ring_clip: Option<usize>,
    pub bounds: PixelRect,
    pub paint: Paint,
    pub clip_needed: bool,
    pub ring_clip_needed: bool,
}

// No draw-list or font borrows survive preparation. Indices address the
// frame's reusable storage and remain stable until the last band finishes.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Paint {
    Pending,
    Quad(usize),
    Sprite(usize),
    GlyphRun {
        start: usize,
        end: usize,
        tint: bool,
        gradient: Option<usize>,
    },
    BackdropBlur {
        bounds: Rect,
        corners: Corners,
        radius: f32,
        opacity: f32,
        saturation: f32,
    },
    CustomMaterial {
        bounds: Rect,
        material: MaterialId,
        payload: (usize, usize),
        opacity: f32,
        vertex_count: u32,
    },
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PreparedSprite {
    pub bounds: Rect,
    pub texture: TextureId,
    pub uv: UvRect,
    pub tint: Color,
    pub external: bool,
    pub paint: TexturePaint,
    pub fit: TextureFit,
    pub background: Option<(BgImagePaint, GpuBgImagePayload)>,
}

#[derive(Debug)]
pub(crate) struct Layer {
    pub bounds: PixelRect,
    logical_bounds: Option<Rect>,
    source_clip: Rect,
    source_pixels: PixelRect,
    output_clip: (Rect, PixelRect),
    spatial_input: bool,
    pub opacity: f32,
    pub mode: BlendMode,
    pub effect: LayerEffect,
    pub deferred_clip: bool,
    clip_floor: usize,
    pub clip: Option<usize>,
    pub seeded: bool,
    pub visible: bool,
    pub end: usize,
    depths: [usize; 2],
    active: bool,
    has_content: bool,
}

impl Layer {
    pub fn canvas_bounds(&self, parent: PixelRect, nested: bool) -> PixelRect {
        if nested && self.mode.clears_without_source() {
            if self.effect.is_spatial() {
                self.bounds.union(parent)
            } else {
                parent
            }
        } else {
            let overlap = self.bounds.intersection(parent);
            if self.effect.is_spatial() && !overlap.is_empty() {
                self.bounds
            } else {
                overlap
            }
        }
    }
}

impl Scene {
    pub fn prepare(
        &mut self,
        setup: &Setup<'_>,
        replay: &mut [PixelRect],
        (glyphs, private_glyphs): (&mut CpuGlyphCache, &mut Option<Box<CpuGlyphCache>>),
    ) -> Result<CpuFrameStats, CpuRenderError> {
        self.ops.clear();
        self.backdrops.clear();
        self.spatial.clear();
        self.masks.clear();
        self.layers.clear();
        self.clips.clear();
        self.planes.clear();
        self.quads.clear();
        self.sprites.clear();
        self.gradients.clear();
        self.payloads.clear();
        self.transforms.clear();
        self.clip_stack.clear();
        self.layer_stack.clear();
        self.transforms.push(Space::new(
            Affine2d::IDENTITY,
            setup.scale,
            if setup.world {
                fret_render::SnapMode::Preserve
            } else {
                fret_render::SnapMode::Pixel
            },
        ));
        // Layer crops depend on the ink inside them. For partial updates, stage
        // root draws until all crops and backdrop reads are known. In particular
        // an unrelated shadow must not trigger viewport-wide glyph rasterization.
        let staged = setup.replay != [setup.extent]
            && setup.list.summary().is_none_or(|s| s.has_layers_or_blurs())
            && setup.list.commands().iter().any(|command| match *command {
                DrawCmd::BackdropBlur {
                    radius, opacity, ..
                } => setup.backdrop == BackdropPolicy::Blur && radius > 0.0 && opacity > 0.0,
                DrawCmd::PushLayer {
                    effect: Some(id), ..
                } => setup
                    .list
                    .layer_effect(id)
                    .is_some_and(LayerEffect::is_spatial),
                _ => false,
            });
        let surface = setup.logical_extent();
        let mut stats = CpuFrameStats::default();
        for (index, command) in setup.list.commands().iter().enumerate() {
            validate_paint(setup.list, command)?;
            let space = self.transforms.last().copied().flatten();
            let parent = self.layer_stack.last().copied();
            let clip_floor = parent.map_or(0, |id| self.layers[id].clip_floor);
            let (clip, ring_clip) = self.clip_stack[clip_floor..]
                .last()
                .map_or((None, None), |&(clip, ring)| (Some(clip), ring));
            let (scope_clip, scope_pixels, spatial_input) =
                parent.map_or((surface, setup.extent, false), |id| {
                    let layer = &self.layers[id];
                    (layer.source_clip, layer.source_pixels, layer.spatial_input)
                });
            let clip_bounds = clip.map_or(scope_pixels, |id| self.clips[id].bounds);
            let logical_clip = clip.map_or(scope_clip, |id| self.clips[id].surface_bounds);
            let visible = parent.is_none_or(|id| self.layers[id].active);
            let depths = [self.clip_stack.len(), self.transforms.len()];
            let layer_depths = parent.map_or([0, 1], |id| self.layers[id].depths);
            match *command {
                DrawCmd::PushTransform(id) => {
                    let matrix = *setup
                        .list
                        .transform(id)
                        .ok_or(CpuRenderError::InvalidDrawList)?;
                    let transform = affine(matrix);
                    let snap = setup
                        .list
                        .transform_snap(id)
                        .ok_or(CpuRenderError::InvalidDrawList)?;
                    stats.unsupported_transforms +=
                        usize::from(space.is_some() && transform.is_none());
                    self.transforms
                        .push(space.zip(transform).and_then(|(parent, local)| {
                            Space::new(
                                parent.world.compose(local),
                                setup.scale,
                                parent.snap.inherit(snap),
                            )
                        }));
                }
                DrawCmd::PopTransform => {
                    if depths[1] <= layer_depths[1] {
                        return Err(CpuRenderError::InvalidDrawList);
                    }
                    self.transforms.pop();
                }
                DrawCmd::PushClip(shape) => {
                    let snap = space.and_then(|s| s.pixel_snap(setup.scale, setup.pixel_origin()));
                    let contour = setup
                        .list
                        .resolve_clip(shape, snap)
                        .ok_or(CpuRenderError::InvalidDrawList)?;
                    let geometry = space.map_or(ClipGeometry::Empty, |space| {
                        ClipGeometry::new(contour, space.derivative, &mut self.planes)
                    });
                    let make_clip = |parent: Option<usize>| {
                        ResolvedClip::new(
                            contour,
                            geometry,
                            space,
                            setup.scale,
                            snap.is_some(),
                            (scope_clip, scope_pixels),
                            parent.map(|id| (id, &self.clips[id])),
                        )
                    };
                    let full = make_clip(clip);
                    let hard = contour.hard.then(|| make_clip(ring_clip));
                    let id = self.clips.len();
                    self.clips.push(full);
                    let ring_clip = if let Some(hard) = hard {
                        self.clips.push(hard);
                        Some(id + 1)
                    } else {
                        ring_clip
                    };
                    self.clip_stack.push((id, ring_clip));
                }
                DrawCmd::PopClip => {
                    if depths[0] <= layer_depths[0] {
                        return Err(CpuRenderError::InvalidDrawList);
                    }
                    self.clip_stack.pop();
                }
                DrawCmd::PushLayer {
                    opacity,
                    blend_mode,
                    bounds,
                    effect,
                } => {
                    let effect = effect
                        .map(|id| {
                            setup
                                .list
                                .layer_effect(id)
                                .copied()
                                .ok_or(CpuRenderError::InvalidDrawList)
                        })
                        .transpose()?
                        .unwrap_or_default();
                    let opacity = unit(opacity);
                    let deferred_clip = blend_mode.clips_layer_composite() || effect.is_spatial();
                    let active = visible
                        && space.is_some()
                        && !clip_bounds.is_empty()
                        && (opacity > 0.0 || blend_mode.clears_without_source());
                    let (source_clip, source_pixels) = if effect.is_spatial() {
                        let edges = effect.required_source(rect_edges(logical_clip), setup.scale);
                        let rect = rect_from_edges(edges);
                        let pixels = layer_pixel_bounds(edges, 0.0, setup.scale)
                            .map_or_else(PixelRect::default, PixelRect::from_edges);
                        (rect, pixels)
                    } else {
                        (scope_clip, scope_pixels)
                    };
                    let logical_bounds = space.and_then(|space| {
                        space.world.bounds(bounds).intersection(if deferred_clip {
                            source_clip
                        } else {
                            logical_clip
                        })
                    });
                    let bounds = logical_bounds.map_or_else(PixelRect::default, |bounds| {
                        PixelRect::cover(bounds, source_pixels, setup.scale, 0.0)
                    });
                    self.ops.push(Op::Begin(self.layers.len()));
                    self.layer_stack.push(self.layers.len());
                    self.layers.push(Layer {
                        bounds,
                        logical_bounds,
                        source_clip,
                        source_pixels,
                        output_clip: (logical_clip, clip_bounds),
                        spatial_input: spatial_input || effect.is_spatial(),
                        opacity,
                        mode: blend_mode,
                        effect,
                        deferred_clip,
                        clip_floor: if deferred_clip { depths[0] } else { clip_floor },
                        clip,
                        seeded: false,
                        visible: false,
                        end: 0,
                        depths,
                        active,
                        has_content: false,
                    });
                }
                DrawCmd::PopLayer => {
                    let Some(id) = self.layer_stack.pop().filter(|_| layer_depths == depths) else {
                        return Err(CpuRenderError::InvalidDrawList);
                    };
                    self.ops.push(Op::End(id));
                    let layer = &mut self.layers[id];
                    layer.end = self.ops.len();
                    let alpha_bias = layer.opacity > 0.0
                        && layer
                            .effect
                            .color_matrix
                            .is_some_and(|matrix| matrix.rows[3][4] > 0.0);
                    layer.visible = layer.active
                        && (layer.has_content || layer.mode.clears_without_source() || alpha_bias);
                    if layer.effect.is_spatial() {
                        let outset = layer.effect.outer_outset();
                        layer.bounds = layer
                            .logical_bounds
                            .and_then(|bounds| {
                                layer_pixel_bounds(rect_edges(bounds), outset, setup.scale)
                            })
                            .map_or_else(PixelRect::default, PixelRect::from_edges)
                            .intersection(layer.source_pixels);
                        layer.logical_bounds = layer.logical_bounds.map(|bounds| {
                            let [min, max] = rect_edges(bounds);
                            rect_from_edges([min.map(|v| v - outset), max.map(|v| v + outset)])
                        });
                    }
                    let (clip, clip_bounds) = layer.output_clip;
                    let (bounds, seeded) = (layer.bounds.intersection(clip_bounds), layer.seeded);
                    let logical_bounds = layer
                        .logical_bounds
                        .and_then(|bounds| bounds.intersection(clip));
                    if layer.visible
                        && !layer.mode.is_destination_mask()
                        && !layer.mode.clears_without_source()
                        && let Some(&parent) = self.layer_stack.last()
                    {
                        let parent = &mut self.layers[parent];
                        parent.bounds = parent.bounds.union(bounds);
                        if let Some(bounds) = logical_bounds {
                            include_rect(&mut parent.logical_bounds, bounds);
                        }
                        parent.has_content = true;
                        parent.seeded |= seeded && parent.mode == BlendMode::SrcOver;
                    }
                }
                DrawCmd::CustomMaterial {
                    vertex_count: 0, ..
                } => {}
                DrawCmd::BackdropBlur { .. } if setup.world => {}
                _ if visible => {
                    if let Some(space) = space {
                        let mut draw = Draw {
                            command: index,
                            space,
                            clip,
                            ring_clip,
                            bounds: clip_bounds,
                            paint: Paint::Pending,
                            clip_needed: false,
                            ring_clip_needed: false,
                        };
                        let defer = staged
                            && parent.is_none()
                            && !matches!(command, DrawCmd::BackdropBlur { .. });
                        if defer
                            || self.prepare_draw(
                                setup,
                                (glyphs, private_glyphs),
                                &mut stats,
                                (scope_clip, scope_pixels, staged || spatial_input),
                                &mut draw,
                            )
                        {
                            self.ops.push(Op::Draw(draw));
                        }
                    } else {
                        stats.unsupported_slots +=
                            usize::from(matches!(command, DrawCmd::RenderSlot { .. }));
                        stats.unsupported_materials +=
                            usize::from(matches!(command, DrawCmd::CustomMaterial { .. }));
                    }
                }
                _ => {}
            }
        }
        if !self.layer_stack.is_empty() || !self.clip_stack.is_empty() || self.transforms.len() != 1
        {
            return Err(CpuRenderError::InvalidDrawList);
        }
        self.compute_replay_regions(setup.replay, setup.extent, replay);
        if staged {
            let resolved = Setup { replay, ..*setup };
            // Compact in place and repair layer jump targets after culling.
            let mut ops = std::mem::take(&mut self.ops);
            let mut cursor = 0;
            stats.commands_drawn = 0;
            ops.retain_mut(|op| {
                match op {
                    Op::Begin(id) => self.layer_stack.push(*id),
                    Op::End(id) => {
                        self.layer_stack.pop();
                        self.layers[*id].end = cursor + 1;
                    }
                    Op::Draw(draw) => {
                        if matches!(draw.paint, Paint::Pending) {
                            if !self.prepare_draw(
                                &resolved,
                                (glyphs, private_glyphs),
                                &mut stats,
                                (surface, setup.extent, false),
                                draw,
                            ) {
                                return false;
                            }
                        } else if resolved.intersects(draw.bounds) {
                            stats.commands_drawn += 1;
                        } else if !self
                            .layer_stack
                            .last()
                            .is_some_and(|&id| self.layers[id].spatial_input)
                        {
                            return false;
                        }
                    }
                }
                cursor += 1;
                true
            });
            self.ops = ops;
        }
        Ok(stats)
    }

    fn prepare_draw(
        &mut self,
        setup: &Setup<'_>,
        (glyphs, private_glyphs): (&mut CpuGlyphCache, &mut Option<Box<CpuGlyphCache>>),
        stats: &mut CpuFrameStats,
        (scope_clip, scope_pixels, spatial_input): (Rect, PixelRect, bool),
        draw: &mut Draw,
    ) -> bool {
        let command = &setup.list.commands()[draw.command];
        let snap = draw.space.pixel_snap(setup.scale, setup.pixel_origin());
        let mut logical_bounds = None;
        let mut include = |rect: Rect, pad: f32, clip: Option<usize>, pixels| {
            let bounds = draw.space.bounds(rect, pixels, setup.scale, pad);
            if !bounds.is_empty() && !self.layer_stack.is_empty() {
                let visual = draw
                    .space
                    .world
                    .bounds(rect)
                    .outset(Default::default(), pad / setup.scale);
                let clip = clip.map_or(scope_clip, |id| self.clips[id].surface_bounds);
                if let Some(visible) = visual.intersection(clip) {
                    include_rect(&mut logical_bounds, visible);
                }
            }
            bounds
        };
        let mut draw_bounds = |rect, pad| include(rect, pad, draw.clip, draw.bounds);
        let intersects = |bounds: PixelRect| spatial_input || setup.intersects(bounds);
        let snapped = |rect| snap.map_or(rect, |snap| snap.rect(rect));
        let mut blur = 0;
        let bounds = match *command {
            DrawCmd::SdfQuad { .. } => {
                let ring_visible = |caster| {
                    let clip = draw
                        .clip
                        .map_or(scope_clip, |id| self.clips[id].surface_bounds);
                    clip.intersection(draw.space.world.bounds(caster)).is_some()
                };
                let Some(quad) = Quad::new(
                    setup.list,
                    command,
                    snap,
                    draw.space.derivative,
                    ring_visible,
                ) else {
                    return false;
                };
                let (clip, pixels) = if quad.has_ring() {
                    (
                        draw.ring_clip,
                        draw.ring_clip
                            .map_or(scope_pixels, |id| self.clips[id].bounds),
                    )
                } else {
                    (draw.clip, draw.bounds)
                };
                let bounds = include(quad.bounds(), quad.aa_padding(), clip, pixels);
                if intersects(bounds) {
                    draw.paint = Paint::Quad(self.quads.len());
                    self.quads.push(quad);
                }
                bounds
            }
            DrawCmd::Sprite {
                bounds,
                texture,
                uv,
                tint,
                paint,
            }
            | DrawCmd::ExternalTexture {
                bounds,
                texture,
                uv,
                tint,
                paint,
            } => {
                let corners = paint
                    .and_then(|id| setup.list.texture_paint(id))
                    .map_or_else(Default::default, |paint| paint.corners);
                let pad = if draw.space.antialias_texture_edges(corners) {
                    1.0
                } else {
                    0.0
                };
                let local = snapped(bounds);
                let bounds = draw_bounds(local, pad);
                if !setup.textures.contains_key(&texture) {
                    stats.missing_textures += usize::from(intersects(bounds));
                    return false;
                }
                let Some(resolved) = setup.list.resolve_cmd(command) else {
                    return false;
                };
                draw.paint = Paint::Sprite(self.sprites.len());
                self.sprites.push(PreparedSprite {
                    bounds: local,
                    texture,
                    uv,
                    tint,
                    external: matches!(command, DrawCmd::ExternalTexture { .. }),
                    paint: resolved.texture,
                    fit: resolved.fit,
                    background: resolved.background.map(|(image, row)| (image, *row)),
                });
                bounds
            }
            DrawCmd::GlyphRun {
                source,
                color,
                offset,
                stroke_width,
                flags,
                gradient,
            } => {
                if draw.bounds.is_empty() || unit(color.a) == 0.0 {
                    return false;
                }
                let mut bounds = PixelRect::default();
                let start = self.masks.len();
                let mut include = |mask: PlacedMask, color| {
                    let pixels = draw_bounds(mask.bounds, 0.0);
                    bounds = bounds.union(pixels);
                    if intersects(pixels) {
                        self.masks.push((mask, color));
                    }
                };
                match source {
                    GlyphRunSource::Text { start, count }
                    | GlyphRunSource::PrivateText { start, count } => {
                        let start = start as usize;
                        let Some(glyph_run) = start
                            .checked_add(count as usize)
                            .and_then(|end| setup.list.glyphs().get(start..end))
                        else {
                            stats.unsupported_commands += 1;
                            return false;
                        };
                        let layer = self.layer_stack.last().map(|&id| &self.layers[id]);
                        let needed = |pixels: PixelRect| {
                            !pixels.is_empty()
                                && (intersects(pixels)
                                    || layer.is_some_and(|layer| {
                                        // Offscreen ink can activate a layer or extend its footprint.
                                        (!layer.has_content && !layer.mode.clears_without_source())
                                            || pixels.intersection(layer.bounds) != pixels
                                    }))
                        };
                        if !needed(draw.bounds) {
                            return false;
                        }
                        let clip_fully_replayed = spatial_input || setup.covers(draw.bounds);
                        let ink_needed = |local| {
                            let rect = draw.space.world.bounds(local);
                            let Rect {
                                x,
                                y,
                                width,
                                height,
                            } = rect;
                            ![x, y, x + width, y + height]
                                .into_iter()
                                .all(f32::is_finite)
                                || {
                                    let inside_clip =
                                        PixelRect::cover(rect, draw.bounds, setup.scale, 0.0);
                                    !inside_clip.is_empty()
                                        && (clip_fully_replayed || needed(inside_clip))
                                }
                        };
                        let pass = GlyphPass {
                            offset,
                            stroke_width,
                            has_gradient: gradient.is_some(),
                            mode: flags.render_mode_or(glyphs.text_render_mode()),
                        };
                        let cache = if matches!(source, GlyphRunSource::PrivateText { .. }) {
                            private_glyphs
                                .get_or_insert_with(|| Box::new(CpuGlyphCache::new(256 * 1024)))
                        } else {
                            glyphs
                        };
                        let modulation = setup.list.glyph_modulations(source).unwrap_or_default();
                        for (index, &glyph) in glyph_run.iter().enumerate() {
                            let color = modulation.get(index).map_or(color, |sample| {
                                sample
                                    .apply(color, stroke_width == 0.0 && !flags.tint_color_glyphs())
                            });
                            if unit(color.a) == 0.0 {
                                continue;
                            }
                            match cache.glyph_for_replay(
                                setup.list.font_scope(),
                                glyph,
                                pass,
                                (
                                    draw.space.world,
                                    setup.scale,
                                    draw.space.snap,
                                    setup.pixel_origin(),
                                ),
                                setup.fonts,
                                Some(GlyphReplay {
                                    needed: &ink_needed,
                                    probe_visible_pens: !clip_fully_replayed,
                                }),
                            ) {
                                Ok(Some(mask)) => include(mask, color),
                                Ok(None) => {}
                                Err(_) => stats.missing_glyphs += 1,
                            }
                        }
                    }
                    GlyphRunSource::Icon { index, bounds } => {
                        if let Some(icon) = setup.list.icons().get(index as usize) {
                            if let Some(mask) = glyphs.icon(
                                icon,
                                bounds,
                                draw.space.world,
                                setup.scale,
                                draw.space.snap,
                                setup.pixel_origin(),
                            ) {
                                include(mask, color);
                            }
                        } else {
                            stats.unsupported_commands += 1;
                        }
                    }
                }
                let gradient = gradient
                    .and_then(|id| setup.list.glyph_gradient(id))
                    .and_then(|(g, b)| crate::glyph::GlyphGradient::new(g, b))
                    .map(|g| {
                        self.gradients.push(g);
                        self.gradients.len() - 1
                    });
                draw.paint = Paint::GlyphRun {
                    start,
                    end: self.masks.len(),
                    tint: flags.tint_color_glyphs(),
                    gradient,
                };
                bounds
            }
            DrawCmd::BackdropBlur {
                bounds,
                radius,
                opacity,
                corners,
                saturation,
            } => {
                if blur_radius(radius, setup.scale, setup.extent) == 0 || unit(opacity) == 0.0 {
                    return false;
                }
                if matches!(setup.backdrop, BackdropPolicy::Blur) {
                    blur = blur_radius(radius, setup.scale, setup.extent);
                }
                let bounds = snapped(bounds);
                draw.paint = Paint::BackdropBlur {
                    bounds,
                    corners,
                    radius,
                    opacity,
                    saturation,
                };
                draw_bounds(bounds, 0.0)
            }
            DrawCmd::CustomMaterial {
                bounds,
                material,
                opacity,
                payload,
                vertex_count,
            } => {
                let pixels = draw_bounds(bounds, 0.0);
                if !setup.material.is_some_and(|hook| hook.supports(material)) {
                    stats.unsupported_materials += usize::from(intersects(pixels));
                    return false;
                }
                if unit(opacity) == 0.0 {
                    return false;
                }
                let start = self.payloads.len();
                self.payloads
                    .extend_from_slice(setup.list.material_payload(payload).unwrap_or_default());
                draw.paint = Paint::CustomMaterial {
                    bounds,
                    material,
                    payload: (start, self.payloads.len()),
                    opacity,
                    vertex_count,
                };
                pixels
            }
            DrawCmd::RenderSlot { bounds, .. } => {
                stats.unsupported_slots += usize::from(intersects(draw_bounds(bounds, 0.0)));
                return false;
            }
            _ => {
                stats.unsupported_commands += 1;
                return false;
            }
        };
        if bounds.is_empty() {
            return false;
        }
        if blur != 0 {
            self.backdrops.push((bounds, blur));
        }
        if let Some(&layer) = self.layer_stack.last() {
            let layer = &mut self.layers[layer];
            layer.has_content = true;
            layer.bounds = layer.bounds.union(bounds.expand(blur, scope_pixels));
            if let Some(bounds) = logical_bounds {
                include_rect(
                    &mut layer.logical_bounds,
                    bounds.outset(Default::default(), blur as f32 / setup.scale),
                );
            }
            layer.seeded |= blur != 0 && layer.mode == BlendMode::SrcOver;
        }
        if intersects(bounds) {
            let needed = |clip: Option<usize>| {
                clip.is_some_and(|id| bounds.intersection(self.clips[id].inner_rect) != bounds)
            };
            draw.clip_needed = needed(draw.clip);
            if let Paint::Quad(id) = draw.paint {
                draw.ring_clip_needed = self.quads[id].has_ring() && needed(draw.ring_clip);
                if !draw.clip_needed {
                    self.quads[id].prepare_spans(
                        draw.space,
                        setup.scale,
                        bounds,
                        self.layer_stack.is_empty(),
                    );
                }
            }
            draw.bounds = bounds;
            stats.commands_drawn += 1;
            true
        } else {
            false
        }
    }

    // Use finalized layer bounds, which include child ink outside the declared
    // bounds. In particular a nested destination mask can cover its whole parent.
    fn compute_replay_regions(
        &mut self,
        dirty: &[PixelRect],
        extent: PixelRect,
        replay: &mut [PixelRect],
    ) {
        if self
            .layers
            .iter()
            .any(|l| l.visible && l.effect.is_spatial())
        {
            let stack = &mut self.canvas_stack;
            stack.clear();
            stack.push(extent);
            let mut cursor = 0;
            while let Some(op) = self.ops.get(cursor) {
                match *op {
                    Op::Begin(id) => {
                        let layer = &self.layers[id];
                        let parent = *stack.last().unwrap();
                        let source = layer.canvas_bounds(parent, stack.len() > 1);
                        if !layer.visible || source.is_empty() {
                            cursor = layer.end;
                            continue;
                        }
                        if layer.effect.is_spatial() {
                            self.spatial.push(SpatialInput {
                                output: source
                                    .intersection(parent)
                                    .intersection(layer.output_clip.1),
                                source: source.intersection(extent),
                            });
                        }
                        stack.push(source);
                    }
                    Op::End(_) => {
                        stack.pop();
                    }
                    Op::Draw(_) => {}
                }
                cursor += 1;
            }
        }
        for (out, &rect) in replay.iter_mut().zip(dirty) {
            *out = self.replay_region(rect, extent);
        }
    }

    pub fn replay_region(&self, dirty: PixelRect, extent: PixelRect) -> PixelRect {
        let mut base = dirty;
        while base != extent {
            // A backdrop only reads earlier paint. Sweep backwards once per
            // spatial closure step, restarting from the unblurred base so a
            // single blur never recursively samples its own output.
            let mut replay = base;
            for &(output, radius) in self.backdrops.iter().rev() {
                let hit = replay.intersection(output);
                if !hit.is_empty() {
                    replay = replay.union(hit.expand(radius, extent));
                }
            }
            let previous = base;
            for layer in &self.spatial {
                if !replay.intersection(layer.output).is_empty() {
                    // Keep the entire crop and its downsampling grid origin.
                    // Off-viewport input lives on the layer canvas itself.
                    base = base.union(layer.source);
                }
            }
            if base == previous {
                return replay;
            }
        }
        base
    }

    pub fn coverage(&self, mut index: Option<usize>, pixel: [i64; 2], point: [f32; 2]) -> f32 {
        let mut coverage = 1.0_f32;
        while let Some(id) = index {
            let clip = &self.clips[id];
            coverage = coverage.min(clip.coverage(pixel, point, &self.planes));
            if coverage == 0.0 {
                break;
            }
            index = clip.parent;
        }
        coverage
    }
}

fn rect_edges(rect: Rect) -> [[f32; 2]; 2] {
    [
        [rect.x, rect.y],
        [rect.x + rect.width, rect.y + rect.height],
    ]
}

fn rect_from_edges([[x, y], [right, bottom]]: [[f32; 2]; 2]) -> Rect {
    Rect::new(x, y, right - x, bottom - y)
}

fn include_rect(aggregate: &mut Option<Rect>, rect: Rect) {
    *aggregate = Some(
        aggregate
            .and_then(|prior| prior.bounding_union(rect))
            .unwrap_or(rect),
    );
}

fn validate_paint(list: &DrawList, command: &DrawCmd) -> Result<(), CpuRenderError> {
    match *command {
        DrawCmd::GlyphRun {
            gradient: Some(id), ..
        } if list.glyph_gradient(id).is_none() => {
            return Err(CpuRenderError::InvalidDrawList);
        }
        DrawCmd::SdfQuad {
            paint: Some(id), ..
        } => {
            let paint = list.quad_paint(id).ok_or(CpuRenderError::InvalidDrawList)?;
            if paint
                .decoration
                .is_some_and(|id| list.decoration(id).is_none())
                || list.quad_gradient(id).is_some_and(|index| {
                    list.paint_payloads()
                        .and_then(|rows| rows.gradient(index))
                        .is_none()
                })
            {
                return Err(CpuRenderError::InvalidDrawList);
            }
        }
        DrawCmd::Sprite {
            paint: Some(id), ..
        }
        | DrawCmd::ExternalTexture {
            paint: Some(id), ..
        } if list.texture_paint(id).is_none()
            || (matches!(command, DrawCmd::Sprite { .. })
                && list.texture_bg_image(id).is_some_and(|image| {
                    list.paint_payloads()
                        .and_then(|rows| rows.bg_image(image.index()))
                        .is_none()
                })) =>
        {
            return Err(CpuRenderError::InvalidDrawList);
        }
        _ => {}
    }
    Ok(())
}

impl Setup<'_> {
    fn pixel_origin(&self) -> [f32; 2] {
        if self.world {
            [0.0; 2]
        } else {
            self.list.pixel_origin()
        }
    }

    fn logical_extent(&self) -> Rect {
        Rect::new(
            0.0,
            0.0,
            self.extent.width() as f32 / self.scale,
            self.extent.height() as f32 / self.scale,
        )
    }

    fn intersects(&self, bounds: PixelRect) -> bool {
        !bounds.is_empty()
            && self
                .replay
                .iter()
                .any(|&region| !bounds.intersection(region).is_empty())
    }

    fn covers(&self, bounds: PixelRect) -> bool {
        self.replay
            .iter()
            .any(|&region| bounds.intersection(region) == bounds)
    }
}

pub(crate) fn blur_radius(radius: f32, scale: f32, extent: PixelRect) -> usize {
    if radius.is_finite() && radius > 0.0 {
        ((f64::from(radius) * f64::from(scale)).ceil() as usize)
            .min(extent.width().max(extent.height()))
    } else {
        0
    }
}
