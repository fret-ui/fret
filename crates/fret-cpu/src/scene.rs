use std::ops::Range;

use fret_render::{
    Affine2d, BlendMode, ClipShape, Color, DrawCmd, DrawList, FontResolver, GlyphRunSource,
    LayerEffect, PixelSnap, Rect, TextureId,
};
use rustc_hash::FxHashMap;

use crate::geometry::{PixelRect, Space, affine};
use crate::glyph::{CpuGlyphCache, GlyphReplay, PlacedMask};
use crate::pixel::unit;
use crate::quad::{Quad, clip_coverage};
use crate::{BackdropPolicy, CpuFrameStats, CpuMaterialHook, CpuRenderError, CpuTexture};

pub(crate) struct Setup<'a> {
    pub list: &'a DrawList,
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
    clips: Vec<Clip>,
    transforms: Vec<Option<Space>>,
    clip_stack: Vec<(usize, Option<usize>)>,
    layer_stack: Vec<usize>,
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
    pub masks: Range<usize>,
    pub ring_visible: bool,
}

#[derive(Debug)]
pub(crate) struct Layer {
    pub bounds: PixelRect,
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

#[derive(Debug)]
struct Clip {
    shape: ClipShape,
    space: Option<Space>,
    snap: Option<PixelSnap>,
    parent: Option<usize>,
    surface_bounds: Rect,
    bounds: PixelRect,
}

impl Scene {
    pub fn prepare(
        &mut self,
        setup: &Setup<'_>,
        (glyphs, private_glyphs): (&mut CpuGlyphCache, &mut Option<Box<CpuGlyphCache>>),
    ) -> Result<CpuFrameStats, CpuRenderError> {
        self.ops.clear();
        self.masks.clear();
        self.layers.clear();
        self.clips.clear();
        self.transforms.clear();
        self.clip_stack.clear();
        self.layer_stack.clear();
        self.transforms.push(Space::new(
            Affine2d::IDENTITY,
            setup.scale,
            fret_render::SnapMode::Pixel,
        ));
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
            let clip_bounds = clip.map_or(setup.extent, |id| self.clips[id].bounds);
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
                    let snap =
                        space.and_then(|s| s.pixel_snap(setup.scale, setup.list.pixel_origin()));
                    let contour = setup
                        .list
                        .resolve_clip(shape, snap)
                        .ok_or(CpuRenderError::InvalidDrawList)?;
                    let make_clip = |parent: Option<usize>| {
                        let parent_surface =
                            parent.map_or(surface, |id| self.clips[id].surface_bounds);
                        let parent_pixels = parent.map_or(setup.extent, |id| self.clips[id].bounds);
                        let surface_bounds = space
                            .filter(|_| !contour.is_empty())
                            .and_then(|space| {
                                if contour.axes == [false; 2] {
                                    return Some(parent_surface);
                                }
                                let mut bounds = contour.coarse_bounds(space.world);
                                if !contour.hard
                                    && (contour.polygon().is_some()
                                        || contour.radii != [0.0; 4]
                                        || snap.is_none())
                                {
                                    // Shaped clips include their AA fringe in the coarse bounds.
                                    bounds = bounds.outset(Default::default(), setup.scale.recip());
                                }
                                parent_surface.intersection(bounds)
                            })
                            .unwrap_or_default();
                        let bounds =
                            PixelRect::cover(surface_bounds, parent_pixels, setup.scale, 0.0);
                        Clip {
                            shape,
                            space,
                            snap,
                            parent,
                            surface_bounds,
                            bounds,
                        }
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
                    let bounds = space.map_or(PixelRect::default(), |space| {
                        let extent = if deferred_clip {
                            setup.extent
                        } else {
                            clip_bounds
                        };
                        space.bounds(bounds, extent, setup.scale, 0.0)
                    });
                    self.ops.push(Op::Begin(self.layers.len()));
                    self.layer_stack.push(self.layers.len());
                    self.layers.push(Layer {
                        bounds,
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
                        layer.bounds = layer.bounds.expand(
                            blur_radius(layer.effect.outer_outset(), setup.scale, setup.extent),
                            setup.extent,
                        );
                    }
                    let clip_bounds = layer.clip.map_or(setup.extent, |id| self.clips[id].bounds);
                    let (bounds, seeded) = (layer.bounds.intersection(clip_bounds), layer.seeded);
                    if layer.visible
                        && !layer.mode.is_destination_mask()
                        && !layer.mode.clears_without_source()
                        && let Some(&parent) = self.layer_stack.last()
                    {
                        let parent = &mut self.layers[parent];
                        parent.bounds = parent.bounds.union(bounds);
                        parent.has_content = true;
                        parent.seeded |= seeded && parent.mode == BlendMode::SrcOver;
                    }
                }
                DrawCmd::CustomMaterial {
                    vertex_count: 0, ..
                } => {}
                _ if visible => {
                    if let Some(space) = space {
                        self.draw(
                            setup,
                            (glyphs, private_glyphs),
                            &mut stats,
                            Draw {
                                command: index,
                                space,
                                clip,
                                ring_clip,
                                bounds: clip_bounds,
                                masks: 0..0,
                                ring_visible: false,
                            },
                        );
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
        Ok(stats)
    }

    fn draw(
        &mut self,
        setup: &Setup<'_>,
        (glyphs, private_glyphs): (&mut CpuGlyphCache, &mut Option<Box<CpuGlyphCache>>),
        stats: &mut CpuFrameStats,
        mut draw: Draw,
    ) {
        let command = &setup.list.commands()[draw.command];
        let snap = draw
            .space
            .pixel_snap(setup.scale, setup.list.pixel_origin());
        let draw_bounds = |rect, pad| draw.space.bounds(rect, draw.bounds, setup.scale, pad);
        let snapped = |rect| snap.map_or(rect, |snap| snap.rect(rect));
        let mut blur = 0;
        let bounds = match *command {
            DrawCmd::SdfQuad { .. } => {
                let ring_visible = |caster| {
                    let clip = draw.clip.map_or_else(
                        || setup.logical_extent(),
                        |id| self.clips[id].surface_bounds,
                    );
                    clip.intersection(draw.space.world.bounds(caster)).is_some()
                };
                let Some(quad) = Quad::new(
                    setup.list,
                    command,
                    snap,
                    draw.space.derivative,
                    ring_visible,
                ) else {
                    return;
                };
                draw.ring_visible = quad.has_ring();
                draw.space.bounds(
                    quad.bounds(),
                    if draw.ring_visible {
                        draw.ring_clip
                            .map_or(setup.extent, |id| self.clips[id].bounds)
                    } else {
                        draw.bounds
                    },
                    setup.scale,
                    quad.aa_padding(),
                )
            }
            DrawCmd::Sprite {
                bounds,
                texture,
                paint,
                ..
            }
            | DrawCmd::ExternalTexture {
                bounds,
                texture,
                paint,
                ..
            } => {
                let corners = paint
                    .and_then(|id| setup.list.texture_paint(id))
                    .map_or_else(Default::default, |paint| paint.corners);
                let pad = if draw.space.antialias_texture_edges(corners) {
                    1.0
                } else {
                    0.0
                };
                let bounds = draw_bounds(snapped(bounds), pad);
                if !setup.textures.contains_key(&texture) {
                    stats.missing_textures += usize::from(setup.intersects(bounds));
                    return;
                }
                bounds
            }
            DrawCmd::GlyphRun {
                source,
                color,
                offset,
                stroke_width,
                tint_color_glyphs,
                gradient,
            } => {
                if draw.bounds.is_empty() || unit(color.a) == 0.0 {
                    return;
                }
                let mut bounds = PixelRect::default();
                let start = self.masks.len();
                let mut include = |mask: PlacedMask, color| {
                    let pixels = draw_bounds(mask.bounds, 0.0);
                    bounds = bounds.union(pixels);
                    if setup.intersects(pixels) {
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
                            return;
                        };
                        let layer = self.layer_stack.last().map(|&id| &self.layers[id]);
                        let needed = |pixels: PixelRect| {
                            !pixels.is_empty()
                                && (setup.intersects(pixels)
                                    || layer.is_some_and(|layer| {
                                        // Offscreen ink can activate a layer or extend its footprint.
                                        (!layer.has_content && !layer.mode.clears_without_source())
                                            || pixels.intersection(layer.bounds) != pixels
                                    }))
                        };
                        if !needed(draw.bounds) {
                            return;
                        }
                        let clip_fully_replayed = setup.covers(draw.bounds);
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
                        let cache = if matches!(source, GlyphRunSource::PrivateText { .. }) {
                            private_glyphs
                                .get_or_insert_with(|| Box::new(CpuGlyphCache::new(256 * 1024)))
                        } else {
                            glyphs
                        };
                        let modulation = setup.list.glyph_modulations(source).unwrap_or_default();
                        for (index, &glyph) in glyph_run.iter().enumerate() {
                            let color = modulation.get(index).map_or(color, |sample| {
                                sample.apply(color, stroke_width == 0.0 && !tint_color_glyphs)
                            });
                            if unit(color.a) == 0.0 {
                                continue;
                            }
                            match cache.glyph_for_replay(
                                setup.list.font_scope(),
                                glyph,
                                (offset, stroke_width, gradient.is_some()),
                                (
                                    draw.space.world,
                                    setup.scale,
                                    draw.space.snap,
                                    setup.list.pixel_origin(),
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
                                setup.list.pixel_origin(),
                            ) {
                                include(mask, color);
                            }
                        } else {
                            stats.unsupported_commands += 1;
                        }
                    }
                }
                draw.masks = start..self.masks.len();
                bounds
            }
            DrawCmd::BackdropBlur {
                bounds,
                radius,
                opacity,
                ..
            } => {
                if blur_radius(radius, setup.scale, setup.extent) == 0 || unit(opacity) == 0.0 {
                    return;
                }
                if matches!(setup.backdrop, BackdropPolicy::Blur) {
                    blur = blur_radius(radius, setup.scale, setup.extent);
                }
                draw_bounds(snapped(bounds), 0.0)
            }
            DrawCmd::CustomMaterial {
                bounds,
                material,
                opacity,
                ..
            } => {
                let bounds = draw_bounds(bounds, 0.0);
                if !setup.material.is_some_and(|hook| hook.supports(material)) {
                    stats.unsupported_materials += usize::from(setup.intersects(bounds));
                    return;
                }
                if unit(opacity) == 0.0 {
                    return;
                }
                bounds
            }
            DrawCmd::RenderSlot { bounds, .. } => {
                stats.unsupported_slots += usize::from(setup.intersects(draw_bounds(bounds, 0.0)));
                return;
            }
            _ => {
                stats.unsupported_commands += 1;
                return;
            }
        };
        if bounds.is_empty() {
            return;
        }
        if let Some(&layer) = self.layer_stack.last() {
            let layer = &mut self.layers[layer];
            layer.has_content = true;
            layer.bounds = layer.bounds.union(bounds.expand(blur, setup.extent));
            layer.seeded |= blur != 0 && layer.mode == BlendMode::SrcOver;
        }
        if setup.intersects(bounds) {
            draw.bounds = bounds;
            stats.commands_drawn += 1;
            self.ops.push(Op::Draw(draw));
        }
    }

    pub fn coverage(
        &self,
        list: &DrawList,
        mut index: Option<usize>,
        pixel: [usize; 2],
        point: [f32; 2],
    ) -> f32 {
        let mut coverage = 1.0_f32;
        while let Some(id) = index {
            let clip = &self.clips[id];
            if !clip.bounds.contains(pixel[0], pixel[1]) {
                return 0.0;
            }
            if let Some(space) = clip.space
                && let Some(contour) = list.resolve_clip(clip.shape, clip.snap)
            {
                coverage = coverage.min(clip_coverage(
                    contour,
                    space.inverse.point(point),
                    space.derivative,
                ));
            }
            if coverage == 0.0 {
                break;
            }
            index = clip.parent;
        }
        coverage
    }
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
                        .and_then(|rows| rows.bg_image(image.index))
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
        ((f64::from(radius) * f64::from(scale)).ceil() as usize).min(extent.x1.max(extent.y1))
    } else {
        0
    }
}

pub(crate) fn replay_halo(
    list: &DrawList,
    scale: f32,
    extent: PixelRect,
    backdrop: BackdropPolicy,
) -> usize {
    // A pixel can sample through more than one earlier blur. Use the sum of the
    // kernel radii so any dirty tile matches a complete paint-order replay.
    list.commands().iter().fold(0_usize, |total, command| {
        if matches!(*command, DrawCmd::PushLayer { effect: Some(id), opacity, .. }
            if unit(opacity) > 0.0 && list.layer_effect(id).is_some_and(LayerEffect::is_spatial))
        {
            // Preserve the layer crop and the origin of its downsampling grid during replay.
            return extent.x1.max(extent.y1);
        }
        if let DrawCmd::BackdropBlur {
            radius, opacity, ..
        } = *command
            && backdrop == BackdropPolicy::Blur
            && unit(opacity) > 0.0
        {
            total
                .saturating_add(blur_radius(radius, scale, extent))
                .min(extent.x1.max(extent.y1))
        } else {
            total
        }
    })
}
