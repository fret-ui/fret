mod bins;
mod sdr;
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
use crate::quad::{Quad, QuadStyle, Spans};
use crate::span::Dither;
use crate::{BackdropPolicy, CpuFrameStats, CpuMaterialHook, CpuRenderError, CpuTexture};

pub(crate) struct Setup<'a> {
    pub list: &'a DrawList,
    pub world: bool,
    pub clear: Color,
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
    pub bins: bins::Bins,
    overdraw: sdr::Overdraw,
    preserve_dither: bool,
    pub independent_blurs: bool,
    pub masks: Vec<(PlacedMask, Color)>,
    pub layers: Vec<Layer>,
    pub quads: Vec<Quad>,
    pub quad_styles: Vec<QuadStyle>,
    spans: Vec<Spans>,
    pub sprites: Vec<PreparedSprite>,
    pub materials: Vec<PreparedMaterial>,
    pub gradients: Vec<crate::glyph::GlyphGradient>,
    pub payloads: Vec<u8>,
    clips: Vec<ResolvedClip>,
    planes: Vec<[f32; 4]>,
    transforms: Vec<Option<Space>>,
    clip_stack: Vec<(usize, Option<usize>)>,
    layer_stack: Vec<usize>,
    backdrops: Vec<(PixelRect, usize, f32)>,
    spatial: Vec<SpatialInput>,
    canvas_stack: Vec<PixelRect>,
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

#[derive(Debug, Clone, Copy)]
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
    Skipped,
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
    CustomMaterial(usize),
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PreparedMaterial {
    pub bounds: Rect,
    pub sample_rect: Rect,
    pub material: MaterialId,
    pub payload: (usize, usize),
    pub opacity: f32,
    pub inherited_opacity: f32,
    pub blur_radius: usize,
    pub has_blur: bool,
    pub vertex_count: u32,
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
    replay_hit: bool,
    pending_ink: PixelRect,
    missing_glyphs: usize,
    ink_sensitive: bool,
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
    fn includes_ink(&self) -> bool {
        self.ink_sensitive
            || self.effect.is_spatial()
            || self.mode.is_destination_mask()
            || self.mode.clears_without_source()
            || self.effect.color_matrix.is_some_and(|m| m.rows[3][4] > 0.0)
    }

    pub fn canvas_bounds(&self, parent: PixelRect, nested: bool) -> PixelRect {
        self.canvas_for_crop(parent, nested, self.bounds)
    }

    fn canvas_for_crop(&self, parent: PixelRect, nested: bool, crop: PixelRect) -> PixelRect {
        if self.output_clip.1.intersection(parent).is_empty() {
            return PixelRect::default();
        }
        if nested && self.mode.clears_without_source() {
            if self.effect.is_spatial() {
                crop.union(parent)
            } else {
                parent
            }
        } else {
            let overlap = crop.intersection(parent);
            if self.effect.is_spatial() && !overlap.is_empty() {
                crop
            } else {
                overlap
            }
        }
    }
}

impl Scene {
    pub fn dither(&self, root: bool) -> Dither {
        if !root {
            Dither::Off
        } else if self.preserve_dither {
            Dither::Blended
        } else {
            Dither::Output
        }
    }

    pub fn quad_spans(&self, id: usize) -> Option<Spans> {
        self.quads[id].spans.map(|i| self.spans[i as usize])
    }

    pub fn prepare(
        &mut self,
        setup: &Setup<'_>,
        replay: &mut [PixelRect],
        (glyphs, private_glyphs): (&mut CpuGlyphCache, &mut Option<Box<CpuGlyphCache>>),
    ) -> Result<CpuFrameStats, CpuRenderError> {
        self.overdraw.reset(setup)?;
        self.ops.clear();
        self.backdrops.clear();
        self.spatial.clear();
        self.masks.clear();
        self.layers.clear();
        self.clips.clear();
        self.planes.clear();
        self.quads.clear();
        self.quad_styles.clear();
        self.spans.clear();
        self.sprites.clear();
        self.materials.clear();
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
        // Keep root draws, glyphs and diagnostic counts pending until the
        // replay includes the required backdrop reads and spatial crops.
        let effects = setup.list.summary().is_none_or(|s| s.has_layers_or_blurs());
        self.preserve_dither = effects && setup.list.commands().iter().any(|cmd| {
            matches!(cmd, DrawCmd::PushLayer { blend_mode, .. } if *blend_mode != BlendMode::SrcOver)
        });
        let may_need_staging =
            effects || (setup.material.is_some() && setup.backdrop == BackdropPolicy::Blur);
        let staged = setup.replay != [setup.extent]
            && may_need_staging
            && setup.list.commands().iter().any(|command| match *command {
                DrawCmd::BackdropBlur {
                    radius, opacity, ..
                } => {
                    !setup.world
                        && setup.backdrop == BackdropPolicy::Blur
                        && blur_radius(radius, setup.scale, setup.extent) != 0
                        && unit(opacity) > 0.0
                }
                DrawCmd::CustomMaterial {
                    material,
                    opacity,
                    vertex_count,
                    ..
                } => {
                    vertex_count != 0
                        && setup.backdrop == BackdropPolicy::Blur
                        && unit(opacity) > 0.0
                        && setup.material.is_some_and(|hook| {
                            hook.supports(material)
                                && blur_radius(
                                    hook.backdrop_blur_radius(material),
                                    setup.scale,
                                    setup.extent,
                                ) != 0
                        })
                }
                DrawCmd::PushLayer {
                    effect: Some(id),
                    opacity,
                    blend_mode,
                    ..
                } => {
                    (unit(opacity) > 0.0 || blend_mode.clears_without_source())
                        && setup
                            .list
                            .layer_effect(id)
                            .is_some_and(LayerEffect::is_spatial)
                }
                _ => false,
            });
        let surface = setup.logical_extent();
        let mut stats = CpuFrameStats::default();
        let mut measure_ink = false;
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
                    if active && effect.is_spatial() {
                        // Check the signed source span before f32 crop arithmetic can
                        // absorb the viewport at extreme shadow translations.
                        source_pixels.checked_canvas_area()?;
                    }
                    self.ops.push(Op::Begin(self.layers.len()));
                    self.layer_stack.push(self.layers.len());
                    self.layers.push(Layer {
                        bounds,
                        logical_bounds,
                        source_clip,
                        source_pixels,
                        output_clip: (logical_clip, clip_bounds),
                        spatial_input: spatial_input || effect.is_spatial(),
                        replay_hit: false,
                        pending_ink: PixelRect::default(),
                        missing_glyphs: 0,
                        ink_sensitive: parent.is_some_and(|id| self.layers[id].includes_ink()),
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
                    self.layers[id].end = self.ops.len();
                    self.finish_layer(id, setup.scale);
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
                        let is_backdrop_material = matches!(
                            *command,
                            DrawCmd::CustomMaterial {
                                material,
                                opacity,
                                vertex_count,
                                ..
                            } if vertex_count != 0
                                && setup.backdrop == BackdropPolicy::Blur
                                && unit(opacity) > 0.0
                                && setup.material.is_some_and(|hook| {
                                    hook.supports(material)
                                        && blur_radius(
                                            hook.backdrop_blur_radius(material),
                                            setup.scale,
                                            setup.extent,
                                        ) != 0
                                })
                        );
                        let defer = staged
                            && !matches!(command, DrawCmd::BackdropBlur { .. })
                            && !is_backdrop_material
                            && (parent.is_none()
                                || matches!(
                                    command,
                                    DrawCmd::GlyphRun { .. } | DrawCmd::RenderSlot { .. }
                                ));
                        if defer
                            && spatial_input
                            && matches!(command, DrawCmd::GlyphRun { .. })
                            && let Some(id) = parent
                        {
                            let layer = &mut self.layers[id];
                            layer.pending_ink = layer.pending_ink.union(clip_bounds);
                            measure_ink = true;
                        }
                        if defer
                            || self.prepare_draw(
                                setup,
                                (glyphs, private_glyphs),
                                &mut stats,
                                (scope_clip, scope_pixels, spatial_input),
                                &mut draw,
                                staged,
                            )?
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
        if measure_ink {
            // A glyph may extend past the layer's sizing hint. Use the output
            // clip as an upper bound until the actual filter crop is known.
            self.compute_replay_regions(setup.replay, setup.extent, replay)?;
            let mut ops = std::mem::take(&mut self.ops);
            let result = self.measure_spatial_ink(
                &Setup { replay, ..*setup },
                &mut ops,
                (glyphs, private_glyphs),
            );
            self.ops = ops;
            result?;
        }
        self.compute_replay_regions(setup.replay, setup.extent, replay)?;
        if staged {
            let mut ops = std::mem::take(&mut self.ops);
            let result = self.resolve_draws(
                &Setup { replay, ..*setup },
                &mut ops,
                (glyphs, private_glyphs),
                &mut stats,
            );
            self.ops = ops;
            result?;
        }
        // Straight-alpha output can amplify a half-UNORM error arbitrarily
        // near zero. Only enter fixed point when every pixel stays opaque.
        if setup.clear.a != 1.0 && !self.opaque_first_command(setup.extent) {
            self.overdraw.exclude(setup.extent);
        }
        // Layer canvases and resolves require float, including ink outside
        // the layer sizing hint. Do not change unrelated presentation rows.
        for layer in &self.layers {
            if layer.visible {
                self.overdraw
                    .exclude(layer.bounds.intersection(setup.extent));
            }
        }
        self.independent_blurs = self.backdrops.len() <= 32
            && self
                .backdrops
                .iter()
                .enumerate()
                .all(|(i, &(output, radius, _))| {
                    let sample = output.expand(radius, setup.extent);
                    self.backdrops[..i]
                        .iter()
                        .all(|&(prior, _, _)| sample.intersection(prior).is_empty())
                });
        for &(output, radius, saturation) in &self.backdrops {
            self.overdraw.check_blur(
                output.intersection(setup.extent),
                output.expand(radius, setup.extent),
                saturation,
                self.independent_blurs,
            );
        }
        self.bins.build(setup.extent, &self.ops, &self.layers)?;
        Ok(stats)
    }

    fn opaque_first_command(&self, extent: PixelRect) -> bool {
        let Some(Op::Draw(Draw {
            command: 0,
            paint: Paint::Quad(id),
            ..
        })) = self.ops.first()
        else {
            return false;
        };
        matches!(self.quad_spans(*id), Some(Spans::SolidAxisRect { rect, fill })
            if rect == extent && fill.color[3] == 1.0)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn sdr(&self, bounds: PixelRect) -> bool {
        self.overdraw.eligible(bounds)
    }

    pub fn strip_rows(&self) -> usize {
        self.bins.rows
    }
    pub fn spatial(&self) -> bool {
        !self.spatial.is_empty()
    }
    pub fn has_backdrops(&self) -> bool {
        !self.backdrops.is_empty()
    }
    pub fn has_materials(&self) -> bool {
        !self.materials.is_empty()
    }
    pub fn draws(&self, bounds: PixelRect) -> impl Iterator<Item = &Draw> + Clone {
        self.roots(bounds).map(|id| {
            let Op::Draw(draw) = &self.ops[id] else {
                unreachable!()
            };
            draw
        })
    }

    fn measure_spatial_ink(
        &mut self,
        setup: &Setup<'_>,
        ops: &mut [Op],
        (glyphs, private_glyphs): (&mut CpuGlyphCache, &mut Option<Box<CpuGlyphCache>>),
    ) -> Result<(), CpuRenderError> {
        for op in ops {
            let parent = self.layer_stack.last().copied();
            match op {
                Op::Begin(id) => {
                    let layer = &self.layers[*id];
                    self.layers[*id].replay_hit = match parent.map(|p| &self.layers[p]) {
                        Some(p) if p.spatial_input => p.replay_hit,
                        _ if parent.is_some() && layer.mode.clears_without_source() => {
                            setup.intersects(layer.output_clip.1)
                        }
                        _ => setup.intersects(
                            layer
                                .bounds
                                .union(layer.pending_ink)
                                .intersection(layer.output_clip.1),
                        ),
                    };
                    self.layer_stack.push(*id);
                }
                Op::End(id) => {
                    self.layer_stack.pop();
                    self.layers[*id].pending_ink = PixelRect::default();
                    self.finish_layer(*id, setup.scale);
                }
                Op::Draw(draw)
                    if matches!(draw.paint, Paint::Pending)
                        && matches!(
                            setup.list.commands()[draw.command],
                            DrawCmd::GlyphRun { .. }
                        ) =>
                {
                    let Some(id) = parent.filter(|&id| self.layers[id].spatial_input) else {
                        continue;
                    };
                    let layer = &self.layers[id];
                    let mut local = CpuFrameStats::default();
                    if !layer.replay_hit
                        || !self.prepare_draw(
                            setup,
                            (glyphs, private_glyphs),
                            &mut local,
                            (layer.source_clip, layer.source_pixels, true),
                            draw,
                            false,
                        )?
                    {
                        draw.bounds = PixelRect::default();
                        draw.paint = Paint::Skipped;
                    }
                    self.layers[id].missing_glyphs += local.missing_glyphs;
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn resolve_draws(
        &mut self,
        setup: &Setup<'_>,
        ops: &mut Vec<Op>,
        (glyphs, private_glyphs): (&mut CpuGlyphCache, &mut Option<Box<CpuGlyphCache>>),
        stats: &mut CpuFrameStats,
    ) -> Result<(), CpuRenderError> {
        stats.commands_drawn = 0;
        let mut cursor = 0;
        for i in 0..ops.len() {
            let parent = self.layer_stack.last().copied();
            match &mut ops[i] {
                Op::Begin(id) => {
                    let layer = &self.layers[*id];
                    let hit = if let Some(ancestor) =
                        parent.map(|p| &self.layers[p]).filter(|p| p.spatial_input)
                    {
                        ancestor.replay_hit
                            && !layer.output_clip.1.intersection(ancestor.bounds).is_empty()
                    } else {
                        setup.intersects(layer.bounds.intersection(layer.output_clip.1))
                            || (parent.is_some()
                                && layer.mode.clears_without_source()
                                && setup.intersects(layer.output_clip.1))
                    };
                    if hit {
                        stats.missing_glyphs += layer.missing_glyphs;
                    }
                    self.layers[*id].replay_hit = hit;
                    self.layer_stack.push(*id);
                }
                Op::End(id) => {
                    self.layer_stack.pop();
                    self.finish_layer(*id, setup.scale);
                    self.layers[*id].end = cursor + 1;
                }
                Op::Draw(draw) => {
                    let layer = parent.map(|id| &self.layers[id]);
                    let spatial = layer.is_some_and(|l| l.spatial_input);
                    let hit = if spatial {
                        layer.is_some_and(|l| l.replay_hit)
                    } else {
                        setup.intersects(draw.bounds)
                    };
                    match draw.paint {
                        Paint::Pending => {
                            // A root ring may bypass the soft clip. Only the
                            // resolved quad knows its actual clipping scope.
                            if !hit
                                && layer.is_some_and(|l| {
                                    spatial
                                        || !l.includes_ink()
                                        || !setup.intersects(l.output_clip.1)
                                })
                            {
                                continue;
                            }
                            let scope = layer
                                .map_or((setup.logical_extent(), setup.extent, false), |l| {
                                    (l.source_clip, l.source_pixels, spatial)
                                });
                            if !self.prepare_draw(
                                setup,
                                (glyphs, private_glyphs),
                                stats,
                                scope,
                                draw,
                                false,
                            )? {
                                continue;
                            }
                        }
                        Paint::Skipped => {
                            if hit && !draw.bounds.is_empty() {
                                if matches!(
                                    setup.list.commands()[draw.command],
                                    DrawCmd::CustomMaterial { .. }
                                ) {
                                    stats.unsupported_materials += 1;
                                } else {
                                    stats.missing_textures += 1;
                                }
                            }
                            continue;
                        }
                        _ if hit => stats.commands_drawn += 1,
                        _ => continue,
                    }
                }
            }
            ops.swap(cursor, i);
            cursor += 1;
        }
        ops.truncate(cursor);
        Ok(())
    }

    fn finish_layer(&mut self, id: usize, scale: f32) {
        let layer = &mut self.layers[id];

        let alpha_bias = layer.opacity > 0.0
            && layer
                .effect
                .color_matrix
                .is_some_and(|matrix| matrix.rows[3][4] > 0.0);
        layer.visible =
            layer.active && (layer.has_content || layer.mode.clears_without_source() || alpha_bias);
        let mut logical_bounds = layer.logical_bounds;
        if layer.effect.is_spatial() {
            let outset = layer.effect.outer_outset();
            layer.bounds = layer
                .logical_bounds
                .and_then(|bounds| layer_pixel_bounds(rect_edges(bounds), outset, scale))
                .map_or_else(PixelRect::default, PixelRect::from_edges)
                .intersection(layer.source_pixels);
            logical_bounds = layer.logical_bounds.map(|bounds| {
                let [min, max] = rect_edges(bounds);
                rect_from_edges([min.map(|v| v - outset), max.map(|v| v + outset)])
            });
        }
        let (clip, clip_bounds) = layer.output_clip;
        let (bounds, seeded) = (layer.bounds.intersection(clip_bounds), layer.seeded);
        let logical_bounds = logical_bounds.and_then(|bounds| bounds.intersection(clip));
        if !layer.pending_ink.is_empty() {
            let pad = (layer.effect.outer_outset() * scale).ceil() as usize;
            layer.pending_ink = layer
                .pending_ink
                .expand(pad.min(u32::MAX as usize), layer.source_pixels)
                .union(layer.bounds);
        }
        let Some(&parent) = self.layer_stack.last() else {
            return;
        };
        let pending = layer.pending_ink.intersection(clip_bounds);
        let contributes = layer.visible
            && !layer.mode.is_destination_mask()
            && !layer.mode.clears_without_source();
        let parent = &mut self.layers[parent];
        parent.pending_ink = parent.pending_ink.union(pending);
        if contributes {
            parent.bounds = parent.bounds.union(bounds);
            if let Some(bounds) = logical_bounds {
                include_rect(&mut parent.logical_bounds, bounds);
            }
            parent.has_content = true;
            parent.seeded |= seeded && parent.mode == BlendMode::SrcOver;
        }
    }

    fn prepare_draw(
        &mut self,
        setup: &Setup<'_>,
        (glyphs, private_glyphs): (&mut CpuGlyphCache, &mut Option<Box<CpuGlyphCache>>),
        stats: &mut CpuFrameStats,
        (scope_clip, scope_pixels, spatial_input): (Rect, PixelRect, bool),
        draw: &mut Draw,
        staging: bool,
    ) -> Result<bool, CpuRenderError> {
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
        let intersects = |bounds: PixelRect| staging || spatial_input || setup.intersects(bounds);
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
                let style_count = self.quad_styles.len();
                if style_count > u32::MAX as usize {
                    return Err(CpuRenderError::AllocationLimit);
                }
                self.quad_styles
                    .try_reserve(1)
                    .map_err(|_| CpuRenderError::AllocationLimit)?;
                let Some(quad) = Quad::new(
                    setup.list,
                    command,
                    snap,
                    draw.space.derivative,
                    ring_visible,
                    &mut self.quad_styles,
                ) else {
                    return Ok(false);
                };
                let (clip, pixels) = if quad.has_ring(&self.quad_styles) {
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
                    self.quads
                        .try_reserve(1)
                        .map_err(|_| CpuRenderError::AllocationLimit)?;
                    self.quads.push(quad);
                } else {
                    self.quad_styles.truncate(style_count);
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
                    if staging {
                        draw.bounds = bounds;
                        draw.paint = Paint::Skipped;
                        return Ok(!bounds.is_empty());
                    }
                    stats.missing_textures += usize::from(intersects(bounds));
                    return Ok(false);
                }
                let Some(resolved) = setup.list.resolve_cmd(command) else {
                    return Ok(false);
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
                    return Ok(false);
                }
                let root = self.layer_stack.is_empty();
                let range = root.then(|| self.overdraw.classify(setup, command));
                // Side-by-side glyphs in a shaped line share coarse Overdraw columns
                // without overlapping pixels; only genuine 3+ pixel overlaps within one
                // run increment depth beyond the run's bounding layers.
                let mut run_union = PixelRect::default();
                let mut deep_overlap = PixelRect::default();
                let mut track = |pixels: PixelRect| {
                    if let Some(range) = range {
                        let clipped = pixels.intersection(setup.extent);
                        if clipped.is_empty() {
                            return;
                        }
                        let overlap = clipped.intersection(run_union);
                        if !overlap.is_empty() {
                            let triple = overlap.intersection(deep_overlap);
                            if !triple.is_empty() {
                                self.overdraw.include(triple, range);
                            }
                            deep_overlap = deep_overlap.union(overlap);
                        }
                        run_union = run_union.union(clipped);
                    }
                };
                let mut bounds = PixelRect::default();
                let start = self.masks.len();
                let mut include = |mask: PlacedMask, color| {
                    let pixels = draw_bounds(mask.bounds, 0.0);
                    bounds = bounds.union(pixels);
                    if intersects(pixels) {
                        self.masks.push((mask, color));
                    }
                    pixels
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
                            return Ok(false);
                        };
                        let layer = self.layer_stack.last().map(|&id| &self.layers[id]);
                        let needed = |pixels: PixelRect| {
                            !pixels.is_empty()
                                && (intersects(pixels)
                                    || layer.is_some_and(|layer| {
                                        // Offscreen ink can activate a layer or extend its footprint.
                                        layer.includes_ink()
                                            && ((!layer.has_content
                                                && !layer.mode.clears_without_source())
                                                || pixels.intersection(layer.bounds) != pixels)
                                    }))
                        };
                        if !needed(draw.bounds) {
                            return Ok(false);
                        }
                        let clip_fully_replayed = spatial_input || setup.covers(draw.bounds);
                        // Preserve the ink probe when damage culls a glyph before
                        // mask placement. Count each glyph only once, even if a
                        // cache miss tries multiple representations or probes.
                        let probed = std::cell::Cell::new(PixelRect::default());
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
                                    probed.set(inside_clip);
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
                        let mut missing = 0;
                        let modulation = setup.list.glyph_modulations(source).unwrap_or_default();
                        for (index, &glyph) in glyph_run.iter().enumerate() {
                            let color = modulation.get(index).map_or(color, |sample| {
                                sample
                                    .apply(color, stroke_width == 0.0 && !flags.tint_color_glyphs())
                            });
                            if unit(color.a) == 0.0 {
                                continue;
                            }
                            probed.set(PixelRect::default());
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
                                Ok(Some(mask)) => track(include(mask, color)),
                                Ok(None) => track(probed.get()),
                                Err(_) => missing += 1,
                            }
                        }
                        // A failed lookup has no ink of its own. Attribute it to
                        // the run or its layer only when replay reaches them.
                        if missing != 0
                            && (intersects(bounds) || layer.is_none_or(|l| intersects(l.bounds)))
                        {
                            stats.missing_glyphs += missing;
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
                                track(include(mask, color));
                            }
                        } else {
                            stats.unsupported_commands += 1;
                        }
                    }
                }
                if let Some(range) = range {
                    if !run_union.is_empty() {
                        self.overdraw.include(run_union, range);
                    }
                    if !deep_overlap.is_empty() {
                        self.overdraw.include(deep_overlap, range);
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
                    return Ok(false);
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
                let Some(hook) = setup.material.filter(|hook| hook.supports(material)) else {
                    let pixels = draw_bounds(bounds, 0.0);
                    if staging {
                        draw.bounds = pixels;
                        draw.paint = Paint::Skipped;
                        return Ok(!pixels.is_empty());
                    }
                    stats.unsupported_materials += usize::from(intersects(pixels));
                    return Ok(false);
                };
                let opacity = unit(opacity);
                if opacity == 0.0 {
                    return Ok(false);
                }
                let padding = sanitize_non_negative(hook.padding(material));
                let sample_rect = if padding > 0.0 && bounds.width > 0.0 && bounds.height > 0.0 {
                    bounds.outset(Default::default(), padding)
                } else {
                    bounds
                };
                let pixels = draw_bounds(sample_rect, 0.0);
                if pixels.is_empty() {
                    return Ok(false);
                }
                let requested_blur = blur_radius(
                    hook.backdrop_blur_radius(material),
                    setup.scale,
                    setup.extent,
                );
                let has_blur = requested_blur != 0;
                if has_blur && matches!(setup.backdrop, BackdropPolicy::Blur) {
                    blur = requested_blur;
                }
                let inherited_opacity = unit(
                    self.layer_stack
                        .iter()
                        .fold(opacity, |acc, &id| acc * self.layers[id].opacity),
                );
                let start = self.payloads.len();
                self.payloads
                    .extend_from_slice(setup.list.material_payload(payload).unwrap_or_default());
                self.materials
                    .try_reserve(1)
                    .map_err(|_| CpuRenderError::AllocationLimit)?;
                let id = self.materials.len();
                self.materials.push(PreparedMaterial {
                    bounds,
                    sample_rect,
                    material,
                    payload: (start, self.payloads.len()),
                    opacity,
                    inherited_opacity,
                    blur_radius: blur,
                    has_blur,
                    vertex_count,
                });
                draw.paint = Paint::CustomMaterial(id);
                pixels
            }
            DrawCmd::RenderSlot { bounds, .. } => {
                stats.unsupported_slots += usize::from(intersects(draw_bounds(bounds, 0.0)));
                return Ok(false);
            }
            _ => {
                stats.unsupported_commands += 1;
                return Ok(false);
            }
        };
        if bounds.is_empty() {
            return Ok(false);
        }
        // Classify geometry before damage culling, on the absolute strip grid.
        if self.layer_stack.is_empty() && !matches!(draw.paint, Paint::GlyphRun { .. }) {
            self.overdraw.include(
                bounds.intersection(setup.extent),
                self.overdraw.classify(setup, command),
            );
        }
        if blur != 0 {
            let saturation = match draw.paint {
                Paint::BackdropBlur { saturation, .. } => Some(saturation),
                Paint::CustomMaterial(_) => Some(1.0),
                _ => None,
            };
            if let Some(saturation) = saturation {
                self.backdrops.push((bounds, blur, saturation));
            }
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
            layer.seeded |= (blur != 0 || matches!(draw.paint, Paint::CustomMaterial(_)))
                && layer.mode == BlendMode::SrcOver;
        }
        if intersects(bounds) {
            let needed = |clip: Option<usize>| {
                clip.is_some_and(|id| bounds.intersection(self.clips[id].inner_rect) != bounds)
            };
            draw.clip_needed = needed(draw.clip);
            if let Paint::Quad(id) = draw.paint {
                draw.ring_clip_needed =
                    self.quads[id].has_ring(&self.quad_styles) && needed(draw.ring_clip);
                if !draw.clip_needed
                    && let Some(spans) = self.quads[id].prepare_spans(
                        &self.quad_styles,
                        draw.space,
                        setup.scale,
                        bounds,
                        self.dither(self.layer_stack.is_empty()),
                    )
                {
                    self.spans
                        .try_reserve(1)
                        .map_err(|_| CpuRenderError::AllocationLimit)?;
                    self.quads[id].spans = Some(
                        u32::try_from(self.spans.len())
                            .map_err(|_| CpuRenderError::AllocationLimit)?,
                    );
                    self.spans.push(spans);
                }
            }
            draw.bounds = bounds;
            stats.commands_drawn += 1;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    // Use finalized layer bounds, which include child ink outside the declared
    // bounds. In particular a nested destination mask can cover its whole parent.
    fn compute_replay_regions(
        &mut self,
        dirty: &[PixelRect],
        extent: PixelRect,
        replay: &mut [PixelRect],
    ) -> Result<(), CpuRenderError> {
        self.spatial.clear();
        if self
            .layers
            .iter()
            .any(|l| (l.visible || !l.pending_ink.is_empty()) && l.effect.is_spatial())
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
                        let source = layer.canvas_for_crop(
                            parent,
                            stack.len() > 1,
                            layer.bounds.union(layer.pending_ink),
                        );
                        if (!layer.visible && layer.pending_ink.is_empty()) || source.is_empty() {
                            cursor = layer.end;
                            continue;
                        }
                        if layer.effect.is_spatial() {
                            source.checked_canvas_area()?;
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
        Ok(())
    }

    pub fn merge_end(&self, strip: PixelRect, replay: PixelRect) -> i64 {
        // A large blur may cover many rows beyond the first input halo.
        // Reconstruct its output together, leaving smaller kernels tiled.
        self.backdrops
            .iter()
            .fold(replay.y1, |end, &(output, radius, _)| {
                if radius > self.strip_rows() / 2 && !output.intersection(strip).is_empty() {
                    end.max(output.y1)
                } else {
                    end
                }
            })
    }

    pub fn replay_region(&self, dirty: PixelRect, extent: PixelRect) -> PixelRect {
        let mut base = dirty;
        // A reverse-ordered chain can grow by a single crop per sweep.
        // Bound each damage tile to eight linear sweeps, then replay everything.
        for _ in 0..8 {
            if base == extent {
                return extent;
            }
            // A backdrop only reads earlier paint. Sweep backwards once per
            // spatial closure step, restarting from the unblurred base so a
            // single blur never recursively samples its own output.
            let mut replay = base;
            for &(output, radius, _) in self.backdrops.iter().rev() {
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
        extent
    }

    pub fn coverage(
        &self,
        mut index: Option<usize>,
        pixel: [i64; 2],
        point: [f32; 2],
        crisp: bool,
    ) -> f32 {
        let mut coverage = 1.0_f32;
        while let Some(id) = index {
            let clip = &self.clips[id];
            coverage = coverage.min(clip.coverage(pixel, point, &self.planes, crisp));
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

fn sanitize_non_negative(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}
