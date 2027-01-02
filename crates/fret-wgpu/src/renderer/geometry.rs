//! Extract drawable instances, bounds, and batching barriers from a draw list.

use std::sync::PoisonError;

use fret_render::{
    Color, DrawCmd, DrawList, FontSource, GlyphMaskMeta, GlyphRunSource, GradientPayloadIndex,
    Icon, PositionedGlyph, QuadPaintId, Rect, TextureId, UvRect,
};

use super::instances::{
    GlyphInstance, ImageInstance, MaterialInstance, QuadInstance, unit_opacity,
};
use super::layers::PixelRegion;
use super::snap::{
    glyph_distance, glyph_raster, pure_translation_xy, rect_has_fractional_physical_edges,
    screen_snap, shift_rect, snap_translated_rect, visible_projected_bounds,
};
use super::{
    BackdropDraw, BatchKey, Bounds, ClipState, Draw, DrawPipeline, FrameStats, Geometry,
    GpuAdmissionResource, HardwareScissor, IDENTITY, Matrix, PreparedOp, PreparedPass,
    PreparedTexture, RenderError, RenderSlotEntry, ResourceRevisions, WgpuUiRenderer, affine_xy,
    mul, pixel_area, quad_style, transformed_bounds,
};

pub(super) type GlyphCollection<'a> = (
    &'a mut Vec<GlyphPagePin>,
    Option<&'a mut super::admission::SandboxPass>,
    &'a mut GlyphInkCache,
    Option<&'a mut GlyphAtlas>,
);
use crate::TextureSamplerDesc;
use crate::atlas::{AtlasRasterSource, GlyphAtlas, GlyphInkCache, GlyphMissHandler, GlyphPagePin};

pub(super) fn quad_pipeline(
    effects: [f32; 4],
    gradient: Option<GradientPayloadIndex>,
) -> DrawPipeline {
    if gradient.is_some() {
        return DrawPipeline::GradientQuad;
    }
    // Use the flag from the same packing routine that sets it on plain quads.
    let simple = quad_style::plain_quad_style(1.0)[1].to_bits();
    if effects[1].to_bits() & simple != 0 {
        DrawPipeline::SimpleQuad
    } else {
        DrawPipeline::Quad
    }
}

pub(super) fn quad_gradient(
    list: &DrawList,
    paint: Option<QuadPaintId>,
) -> Result<Option<GradientPayloadIndex>, RenderError> {
    let gradient = paint.and_then(|id| list.quad_gradient(id));
    if let Some(index) = gradient
        && list
            .paint_payloads()
            .and_then(|rows| rows.gradient(index))
            .is_none()
    {
        return Err(RenderError::InvalidDrawPayload);
    }
    Ok(gradient)
}

fn opaque_quad_cover(
    key: BatchKey,
    fill: Color,
    opacity: f32,
    clip: ClipState,
    depthless: bool,
) -> bool {
    key.op == Draw(DrawPipeline::SimpleQuad)
        && depthless
        && clip.chain == 0
        && fill.a == 1.0
        && opacity == 1.0
        && [fill.r, fill.g, fill.b].into_iter().all(f32::is_finite)
}

fn non_planar_transform(matrix: Matrix) -> bool {
    // A shared camera projection cannot make disjoint regions of the z=0 plane overlap.
    [matrix[0][2], matrix[1][2], matrix[3][2]] != [0.0; 3]
}

enum GlyphSource<'a> {
    Text(&'a [PositionedGlyph], bool),
    Icon(&'a Icon, Rect),
}

fn resolve_glyph_run(
    list: &DrawList,
    source: GlyphRunSource,
) -> Result<GlyphSource<'_>, RenderError> {
    match source {
        GlyphRunSource::Text { start, count } | GlyphRunSource::PrivateText { start, count } => {
            let private = matches!(source, GlyphRunSource::PrivateText { .. });
            let start = start as usize;
            let end = start
                .checked_add(count as usize)
                .ok_or(RenderError::InvalidGlyphRange)?;
            list.glyphs()
                .get(start..end)
                .map(|glyphs| GlyphSource::Text(glyphs, private))
        }
        GlyphRunSource::Icon { index, bounds } => list
            .icons()
            .get(index as usize)
            .map(|icon| GlyphSource::Icon(icon, bounds)),
    }
    .ok_or(RenderError::InvalidGlyphRange)
}

// Restricted private text has one page. Delay only its batch keys until we
// know the run's scissor. Instance data and quota charges stay per glyph.
#[derive(Debug)]
pub(super) struct PrivateRun {
    key: BatchKey,
    bounds: Bounds,
    count: usize,
}

fn sandbox_pixels(bounds: Bounds, scale: f32) -> [i32; 4] {
    let scale = f64::from(scale);
    let [x, y] = bounds
        .min
        .map(|edge| (f64::from(edge) * scale).floor() as i32);
    let [right, bottom] = bounds
        .max
        .map(|edge| (f64::from(edge) * scale).ceil() as i32);
    [
        x,
        y,
        right.saturating_sub(x).max(0),
        bottom.saturating_sub(y).max(0),
    ]
}

// Prepare validated strictly increasing indices, all pointing at glyph runs.
// Consume the entry even if the run is later hidden or clipped.
fn next_run(runs: &mut &[super::GlyphRunPaint], command: usize) -> super::GlyphRunPaint {
    debug_assert!(runs.first().is_none_or(|run| run.command >= command));
    while let Some((run, rest)) = runs.split_first() {
        if run.command < command {
            *runs = rest;
            continue;
        }
        if run.command == command {
            *runs = rest;
            return *run;
        }
        break;
    }
    Default::default()
}

// For flat screen paint the batcher's sort key reduces to (overlap order, pipeline).
// If no earlier, higher pipeline overlaps a lower one, every overlap order is zero.
// Retain exact trace bounds but omit the spatial index in that case. Bound both
// scratch and comparisons, falling back to the normal tree on the first conflict.
#[derive(Debug, Default)]
pub(super) struct FlatOrder {
    pending: Vec<(DrawPipeline, Bounds, bool)>,
    highest: Option<DrawPipeline>,
    comparisons_left: usize,
}

impl FlatOrder {
    const MAX_ITEMS: usize = 1024;

    fn begin(&mut self, eligible: bool) {
        self.pending.clear();
        self.highest = eligible.then_some(DrawPipeline::SimpleQuad);
        self.comparisons_left = Self::MAX_ITEMS * 8;
    }

    fn defer(&mut self, key: BatchKey, bounds: Bounds) -> bool {
        let Draw(
            pipeline @ (DrawPipeline::SimpleQuad | DrawPipeline::Quad | DrawPipeline::Glyph(_)),
        ) = key.op
        else {
            return false;
        };
        // Only defer keys that flush can reconstruct losslessly.
        if self.pending.len() == Self::MAX_ITEMS
            || key
                != (BatchKey {
                    opaque_cover: key.opaque_cover,
                    ..BatchKey::new(key.op, 0)
                })
        {
            return false;
        }
        if Some(pipeline) < self.highest {
            let Some(left) = self.comparisons_left.checked_sub(self.pending.len()) else {
                return false;
            };
            self.comparisons_left = left;
            if self.pending.iter().any(|&(prior, rect, _)| {
                prior > pipeline
                    && rect.min[0] < bounds.max[0]
                    && rect.max[0] > bounds.min[0]
                    && rect.min[1] < bounds.max[1]
                    && rect.max[1] > bounds.min[1]
            }) {
                return false;
            }
        } else {
            self.highest = Some(pipeline);
        }
        self.pending.push((pipeline, bounds, key.opaque_cover));
        true
    }

    fn flush(&mut self, batcher: &mut super::Batcher, independent: bool) {
        self.highest = None;
        for (pipeline, bounds, opaque_cover) in self.pending.drain(..) {
            let mut key = BatchKey::new(Draw(pipeline), 0);
            key.opaque_cover = opaque_cover;
            if independent {
                batcher.push_with_visible_bounds(key, Bounds::default(), bounds);
            } else {
                batcher.push(key, bounds);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct CachedCustomMaterial {
    id: fret_render::MaterialId,
    target: super::PassTargetKey,
    shader_clipped: bool,
    enforce_rect_scissor: bool,
    batchable: bool,
    padding: f32,
    backdrop: super::BackdropSampling,
}

impl WgpuUiRenderer {
    /// Without glyph storage, only measure clips and compositing attachments.
    /// Use the same transform, snapping, padding and layer rules in both modes.
    pub(super) fn walk_geometry<'a>(
        &mut self,
        geometry: &mut Geometry,
        list: &DrawList,
        pass: &mut PreparedPass,
        revisions: &mut ResourceRevisions,
        (fonts, on_glyph_miss, observer): (
            &dyn Fn(u32) -> Option<FontSource<'a>>,
            GlyphMissHandler,
            super::Observer<'_>,
        ),
        mut glyph_collection: Option<GlyphCollection<'_>>,
    ) -> Result<FrameStats, RenderError> {
        let measure = glyph_collection.is_none();
        #[cfg(test)]
        if !measure {
            self.collections += 1;
        }
        let (width, height) = pass.signature.logical_size;
        let scale = pass.signature.scale;
        let limits = pass.signature.admission;
        if !list.icons().is_empty()
            && let Some((_, sandbox, ink, shared)) = &mut glyph_collection
            && (sandbox.is_some() || shared.is_some())
        {
            let atlas = sandbox
                .as_ref()
                .map(|s| &s.public)
                .or(shared.as_deref())
                .expect("public icon atlas");
            atlas.begin_icon_frame(
                &self.device,
                &mut ink.icons,
                Some(AtlasRasterSource {
                    draw_list: pass.signature.draw_list,
                    logical_size: (width, height),
                    scale,
                    world_space: pass.signature.world_space,
                    pixel_extent: pass.pixel_extent,
                }),
            );
        }
        let mut stats = FrameStats::default();
        geometry.shading_extent = pass.pixel_extent;
        geometry.shaded_pixels = 0;
        geometry.batcher.begin();
        geometry.flat_order.begin(
            !measure
                && !pass.signature.world_space
                && pass.signature.sandbox.is_none()
                && !list.debug_labels_enabled()
                && list.summary().is_some_and(|summary| {
                    summary.has_public_text_runs()
                        && !summary.has_private_text_runs()
                        && !summary.has_layers_or_blurs()
                }),
        );
        geometry.private_run = None;
        if !measure && list.debug_labels_enabled() {
            let labels = geometry.labels.get_or_insert_with(Box::default);
            labels.layers.clear();
            labels.backdrops.clear();
            labels.items.clear();
        } else {
            geometry.labels = None;
        }
        geometry.instances.clear();
        geometry.gpu_clips.clear();
        geometry.clips.clear();
        geometry.clip_records.clear();
        geometry.polygon_planes.clear();
        geometry.transforms.clear();
        geometry.transforms.push(IDENTITY);
        geometry.transform_ids.clear();
        geometry.transform_stack.clear();
        geometry.layers.clear();
        geometry.backdrops.clear();
        geometry.render_slots.clear();
        geometry.sandbox_flux = pass.signature.sandbox.map(|_| 0);
        geometry.sandbox_scale = scale;
        geometry.sandbox_samples = pass.signature.target.sample_count();
        geometry.sandbox_exact_screen = !pass.signature.world_space
            && geometry.sandbox_samples == 1
            && [width, height].map(|edge| f64::from(edge) * f64::from(scale))
                == pass.pixel_extent.map(f64::from);
        let surface_bounds = Bounds::from_rect(Rect::new(0.0, 0.0, width, height));
        geometry.world_bounds = pass.signature.world_space.then_some(surface_bounds);
        let font_scope = list.font_scope();
        let mut world = IDENTITY;
        let mut interned_transform: Option<usize> = Some(0);
        let mut pure_translation: Option<[f32; 2]> = Some([0.0; 2]);
        let mut last_custom_material: Option<CachedCustomMaterial> = None;
        let surface_clip = ClipState::new(surface_bounds);
        let mut clip = surface_clip;
        let world_space = pass.signature.world_space;
        let mut host_clip = surface_clip;
        let depthless = pass.signature.target.depth_format().is_none();
        let screen_scale = (!world_space).then_some(scale);
        let scope_raster = |matrix| {
            let mut raster = glyph_raster(scale, matrix, world_space);
            raster = raster.with_offset(std::array::from_fn(|axis| {
                raster.offset()[axis] + list.pixel_origin()[axis]
            }));
            raster
        };
        let mut raster = scope_raster(IDENTITY);
        let mut distance = glyph_distance(IDENTITY, world_space);
        let mut snap_mode = fret_render::SnapMode::Pixel;
        let scope_snap = |matrix, mode| {
            screen_scale
                .filter(|_| mode == fret_render::SnapMode::Pixel)
                .and_then(|scale| screen_snap(scale, matrix, list.pixel_origin()))
        };
        let mut snap = scope_snap(IDENTITY, snap_mode);
        let root_raster = raster;
        let root_distance = distance;
        let root_snap = snap;
        let mut glyph_position = 0;
        let mut runs = pass.runs.as_deref().unwrap_or_default();
        for (cmd_index, cmd) in list.commands().iter().enumerate() {
            geometry.check_sandbox_flux(pass)?;
            let hidden = geometry.layers.is_hidden();
            // Hidden scopes still validate clip and transform nesting.
            if hidden
                && !matches!(
                    cmd,
                    DrawCmd::PushLayer { .. }
                        | DrawCmd::PopLayer
                        | DrawCmd::PushClip(_)
                        | DrawCmd::PopClip
                        | DrawCmd::PushTransform(_)
                        | DrawCmd::PopTransform
                        | DrawCmd::RenderSlot { .. }
                        | DrawCmd::GlyphRun { .. }
                )
            {
                continue;
            }
            if measure
                && geometry.layers.scope() == 0
                && matches!(
                    cmd,
                    DrawCmd::SdfQuad { .. }
                        | DrawCmd::GlyphRun { .. }
                        | DrawCmd::CustomMaterial { .. }
                )
            {
                continue;
            }
            let before = geometry.batcher.item_count();
            match *cmd {
                DrawCmd::SdfQuad {
                    mut bounds,
                    fill,
                    mut border_width,
                    paint,
                    opacity,
                } => {
                    if let Some(snap) = snap {
                        border_width = snap.border(border_width);
                    }
                    let (effective_transform, effective_matrix) = if let Some(t) = pure_translation
                    {
                        bounds = if snap.is_some() {
                            snap_translated_rect(bounds, t, scale, list.pixel_origin())
                        } else {
                            shift_rect(bounds, t)
                        };
                        (0, IDENTITY)
                    } else {
                        if let Some(snap) = snap {
                            bounds = snap.rect(bounds);
                        }
                        (
                            interned_transform.expect("non-translation transform is interned"),
                            world,
                        )
                    };
                    let projected = effective_transform != 0 || pass.signature.world_space;
                    let subpixel_edges = !projected
                        && snap.is_none()
                        && rect_has_fractional_physical_edges(bounds, scale, list.pixel_origin());
                    if !projected
                        && !subpixel_edges
                        && paint.is_none()
                        && border_width == Default::default()
                    {
                        if measure {
                            if let Some(visible) =
                                geometry.visible_rect_bounds(bounds, 0.0, clip, effective_transform)
                            {
                                geometry.include_layer_bounds(visible);
                            }
                            continue;
                        }
                        let effects = quad_style::plain_quad_style(opacity);
                        let mut key =
                            BatchKey::new(Draw(DrawPipeline::SimpleQuad), effective_transform);
                        key.opaque_cover =
                            opaque_quad_cover(key, fill, effects[2], clip, depthless);
                        stats.quad_instances +=
                            u32::from(geometry.push(key, bounds, clip, |_, clip| QuadInstance {
                                bounds,
                                fill: fill.to_array(),
                                effects,
                                meta: [clip, 0, 0, 0],
                            }));
                        continue;
                    }
                    let resolved = list
                        .resolve_cmd(cmd)
                        .ok_or(RenderError::InvalidDrawPayload)?;
                    let gradient = resolved.gradient.map(|(index, _)| index);
                    let paint = resolved.quad;
                    let decoration = if let Some(data) = resolved.decoration {
                        let ring_visible = data.ring_width > 0.0
                            && data.ring_color.a > 0.0
                            && geometry
                                .clipped_bounds(
                                    Bounds::from_rect(bounds),
                                    clip,
                                    effective_transform,
                                )
                                .is_some();
                        Some((data, ring_visible))
                    } else {
                        None
                    };
                    let style = quad_style::pack_quad_style(
                        paint.border_color,
                        border_width,
                        paint.corners,
                        opacity,
                        decoration,
                        quad_style::QuadRasterStyle {
                            snap,
                            projected,
                            subpixel_edges,
                            indexed_gradient: gradient.is_some(),
                            corner_smoothing: paint.corner_smoothing,
                            pattern: resolved.pattern,
                        },
                    );
                    let mut key = BatchKey::new(
                        Draw(quad_pipeline(style.effects, gradient)),
                        effective_transform,
                    );
                    key.opaque_cover =
                        opaque_quad_cover(key, fill, style.effects[2], clip, depthless);
                    let cull_clip = if style.has_ring() { host_clip } else { clip };
                    let matrix = effective_matrix;
                    let projective_pad = if affine_xy(matrix) { 0.0 } else { 1.5 / scale };
                    if let Some(visible) =
                        style
                            .padded_bounds(bounds, scale, &matrix)
                            .and_then(|visual| {
                                geometry.clipped_bounds_with_pad(
                                    visual,
                                    cull_clip,
                                    effective_transform,
                                    projective_pad,
                                )
                            })
                    {
                        if measure {
                            geometry.include_layer_bounds(visible);
                            continue;
                        }
                        let ordering = projected.then(|| {
                            // The camera or a shrunk viewport can widen the AA fringe. Bound
                            // the full expansion allowed by pad_projected_vertex in sdf_quad.wgsl.
                            let [pad_x, pad_y] = [bounds.width, bounds.height]
                                .map(|size| style.effects[3] + (size * 0.25).clamp(1.0, 32.0));
                            let padded = Bounds {
                                min: [bounds.x - pad_x, bounds.y - pad_y],
                                max: [
                                    bounds.x + bounds.width + pad_x,
                                    bounds.y + bounds.height + pad_y,
                                ],
                            };
                            geometry
                                .clipped_bounds(padded, cull_clip, effective_transform)
                                .unwrap_or(cull_clip.rect)
                        });
                        geometry.push_visible(key, clip, visible, ordering, |geometry, clip| {
                            let ring_clip = if style.has_ring() {
                                geometry.materialize_clip(host_clip.chain)
                            } else {
                                0
                            };
                            let contour = style
                                .contour
                                .as_ref()
                                .map_or(0, |record| geometry.instances.extra(record));
                            let decoration = style.decoration.as_ref().map_or(0, |record| {
                                geometry.instances.write_extra(|words| record.write(words))
                            });
                            QuadInstance {
                                bounds,
                                fill: QuadInstance::fill_word(fill, gradient),
                                effects: style.effects,
                                meta: [clip, contour, decoration, ring_clip],
                            }
                        });
                        stats.quad_instances += 1;
                    }
                }
                DrawCmd::BackdropBlur {
                    mut bounds,
                    corners,
                    radius,
                    opacity,
                    saturation,
                } => {
                    if !world_space && radius.is_finite() && radius > 0.0 && opacity > 0.0 {
                        let (effective_transform, effective_matrix) = if let Some(t) =
                            pure_translation
                        {
                            bounds = if snap.is_some() {
                                snap_translated_rect(bounds, t, scale, list.pixel_origin())
                            } else {
                                shift_rect(bounds, t)
                            };
                            (0, IDENTITY)
                        } else {
                            if let Some(snap) = snap {
                                bounds = snap.rect(bounds);
                            }
                            (
                                interned_transform.expect("non-translation transform is interned"),
                                world,
                            )
                        };
                        let clip = geometry.texture_clip(
                            clip,
                            fret_render::ClipBox::new(bounds, corners),
                            effective_matrix,
                            Some(effective_transform),
                            screen_scale,
                            limits.max_clip_paths,
                        )?;
                        if let Some(visible) = geometry.clipped_bounds(
                            Bounds::from_rect(bounds),
                            clip,
                            effective_transform,
                        ) {
                            let physical_radius = f64::from(radius) * f64::from(scale);
                            GpuAdmissionResource::BlurRadius
                                .check(physical_radius.ceil() as u64, limits.max_blur_radius)?;
                            let mut draw = BackdropDraw::new(visible, radius, scale, saturation);
                            draw.scope = geometry.layers.scope();
                            let key = BatchKey::new(
                                PreparedOp::Backdrop(geometry.backdrops.len() as u32),
                                effective_transform,
                            );
                            if let Some(labels) = &mut geometry.labels
                                && let Some(label) = list.debug_label(cmd_index as u32)
                            {
                                labels
                                    .backdrops
                                    .record(geometry.backdrops.len() as u32, label);
                            }
                            geometry.backdrops.push(draw);
                            geometry.layers.include_backdrop(draw.sample_bounds);
                            if measure {
                                geometry.include_layer_bounds(visible);
                                continue;
                            }
                            geometry.push_visible(key, clip, visible, None, |_, clip| {
                                ImageInstance::new(
                                    bounds,
                                    Color::WHITE.modulate_alpha(opacity.min(1.0)),
                                    UvRect::FULL,
                                    clip,
                                    1,
                                )
                            });
                        }
                    }
                }
                DrawCmd::Sprite {
                    mut bounds,
                    texture,
                    uv,
                    tint,
                    paint: _,
                }
                | DrawCmd::ExternalTexture {
                    mut bounds,
                    texture,
                    uv,
                    tint,
                    paint: _,
                } => {
                    let (effective_transform, effective_matrix) = if let Some(t) = pure_translation
                    {
                        bounds = if snap.is_some() {
                            snap_translated_rect(bounds, t, scale, list.pixel_origin())
                        } else {
                            shift_rect(bounds, t)
                        };
                        (0, IDENTITY)
                    } else {
                        if let Some(snap) = snap {
                            bounds = snap.rect(bounds);
                        }
                        (
                            interned_transform.expect("non-translation transform is interned"),
                            world,
                        )
                    };
                    let sprite = matches!(cmd, DrawCmd::Sprite { .. });
                    let resolved = list
                        .resolve_cmd(cmd)
                        .ok_or(RenderError::InvalidDrawPayload)?;
                    let paint = resolved.texture;
                    let clip = geometry.texture_clip(
                        clip,
                        fret_render::ClipBox::new(bounds, paint.corners)
                            .with_corner_smoothing(paint.corner_smoothing),
                        effective_matrix,
                        Some(effective_transform),
                        screen_scale,
                        limits.max_clip_paths,
                    )?;
                    let pad =
                        geometry.texture_aa_padding(paint.corners, effective_matrix, screen_scale);
                    if measure {
                        if geometry.layers.scope() != 0
                            && let Some(visible) =
                                geometry.visible_rect_bounds(bounds, pad, clip, effective_transform)
                        {
                            geometry.include_layer_bounds(visible);
                        }
                        continue;
                    }
                    let background = resolved.background.map(|(image, _)| image);
                    let mut flags = if glyph_collection.as_ref().is_some_and(|c| c.3.is_some()) {
                        *geometry
                            .texture_flags
                            .get(&texture)
                            .ok_or(RenderError::MissingTexture(texture))?
                    } else {
                        self.texture_flags(texture, revisions)?
                    };
                    if sprite && background.is_none() {
                        flags |= (resolved.fit as u32) << 3;
                    }
                    if paint.sampling == fret_render::TextureSampling::Nearest {
                        flags |= ImageInstance::NEAREST;
                    }
                    let pipeline = if background.is_some() {
                        Draw(DrawPipeline::BgImage(texture.0))
                    } else if sprite {
                        Draw(DrawPipeline::Sprite(texture.0))
                    } else {
                        Draw(DrawPipeline::External(texture.0))
                    };
                    if pad != 0.0 {
                        flags |= ImageInstance::EXPAND_AFFINE_EDGE;
                    }
                    let pushed = geometry.push_with_pad(
                        BatchKey::new(pipeline, effective_transform),
                        (bounds, pad),
                        clip,
                        |geometry, clip| {
                            let image = ImageInstance::new(bounds, tint, uv, clip, flags);
                            if let Some(background) = background {
                                image.with_bg_image(background)
                            } else if sprite {
                                image.with_sprite_paint(paint, &mut geometry.instances)
                            } else {
                                image
                            }
                        },
                    );
                    if sprite {
                        stats.sprite_instances += u32::from(pushed);
                    } else {
                        stats.external_textures += u32::from(pushed);
                    }
                }
                DrawCmd::GlyphRun {
                    source,
                    color,
                    offset,
                    stroke_width,
                    flags,
                    gradient,
                } => {
                    let Some((pins, sandbox, ink, shared)) = glyph_collection.as_mut() else {
                        // Glyph overhang can reach the entire clip. Never consult
                        // font data or the atlas before admission succeeds.
                        if !hidden
                            && !clip.rect.is_empty()
                            && unit_opacity(color.a) != 0.0
                            && !matches!(resolve_glyph_run(list, source)?, GlyphSource::Text([], _))
                        {
                            geometry.include_layer_bounds(clip.rect);
                        }
                        continue;
                    };
                    let _glyph = super::prepare_span(observer, crate::PrepareStage::Glyph);
                    let raw_source = source;
                    let source = resolve_glyph_run(list, source)?;
                    let run = next_run(&mut runs, cmd_index);
                    let paint = run.paint;
                    let mut mode = run
                        .mode
                        .unwrap_or_else(|| flags.render_mode_or(pass.signature.text_mode));
                    let radius = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
                    let stroke_width = radius(stroke_width);
                    let shadow = radius(paint.shadow_blur_px);
                    let glow = radius(paint.glow_px);
                    if (shadow > 0.0 || glow > 0.0) && mode == fret_render::TextRenderMode::Auto {
                        mode = fret_render::TextRenderMode::Mtsdf;
                    }
                    let private = matches!(source, GlyphSource::Text(_, true));
                    let payload = if !private && paint.material_id.is_some() {
                        Some(
                            paint
                                .material_payload_slots(list)
                                .ok_or(RenderError::InvalidDrawPayload)?,
                        )
                    } else {
                        None
                    };
                    let gradient = paint
                        .gradient
                        .or(gradient)
                        .map(|id| {
                            list.glyph_gradient(id)
                                .ok_or(RenderError::InvalidDrawPayload)
                        })
                        .transpose()?;
                    let run_start = glyph_position;
                    if let GlyphSource::Text(glyphs, _) = source {
                        glyph_position += glyphs.len();
                    }
                    if hidden
                        || clip.rect.is_empty()
                        || unit_opacity(color.a) == 0.0
                        || matches!(source, GlyphSource::Text([], _))
                    {
                        continue;
                    }
                    pass.consulted_atlas = true;
                    pass.has_private_text |= private;
                    let base_color = color.to_array();
                    let (effective_transform, fold_offset) = if let Some(t) = pure_translation {
                        (0, Some(t))
                    } else {
                        (
                            interned_transform.expect("non-translation transform is interned"),
                            None,
                        )
                    };
                    let gradient = gradient
                        .map(|(gradient, bounds)| {
                            (
                                gradient,
                                fold_offset.map_or(bounds, |t| shift_rect(bounds, t)),
                            )
                        })
                        .filter(|(gradient, bounds)| {
                            !gradient.stops().is_empty()
                                && bounds.width > 0.0
                                && bounds.height > 0.0
                                && [bounds.x, bounds.y, bounds.width, bounds.height]
                                    .into_iter()
                                    .all(f32::is_finite)
                        });
                    let sampling = match mode {
                        fret_render::TextRenderMode::PixelCrisp { world_aa, .. }
                            if matches!(source, GlyphSource::Text(..)) =>
                        {
                            if world_space && world_aa {
                                GlyphMaskMeta::SAMPLING_PIXEL_BOX_AA
                            } else {
                                GlyphMaskMeta::SAMPLING_NEAREST
                            }
                        }
                        _ => 0,
                    };
                    let aux = super::instances::GlyphAux {
                        gradient,
                        stroke: stroke_width * 0.5,
                        shadow,
                        glow,
                        payload,
                        count: match source {
                            GlyphSource::Text(g, _) => g.len() as u32,
                            _ => 1,
                        },
                    };
                    let mut records = super::instances::GlyphRunRecords::default();
                    let mut emit = |geometry: &mut Geometry,
                                    tile: Option<crate::atlas::Tile>,
                                    clipped: Option<Bounds>,
                                    glyph_color: [f32; 4],
                                    glyph_index: u32,
                                    shift: Option<[f32; 2]>,
                                    stats: &mut FrameStats| {
                        if let (Some(tile), Some(clipped)) = (tile, clipped) {
                            use fret_render::glyph::GlyphMaskKind;
                            let mask = if flags.tint_color_glyphs()
                                && tile.mask.kind() == GlyphMaskKind::ColorBitmap
                            {
                                GlyphMaskMeta::new(GlyphMaskKind::ColorTintMask, 0, false)
                            } else {
                                tile.mask
                            };
                            let pipeline = if private {
                                Draw(DrawPipeline::PrivateGlyph(tile.page))
                            } else if let Some(id) = paint.material_id {
                                Draw(DrawPipeline::MaterialGlyph(tile.page, id.0))
                            } else {
                                Draw(DrawPipeline::Glyph(tile.page))
                            };
                            let bounds = shift.map_or(tile.bounds, |t| shift_rect(tile.bounds, t));
                            geometry.push_visible(
                                BatchKey::new(pipeline, effective_transform),
                                clip,
                                clipped,
                                None,
                                |geometry, glyph_clip| {
                                    let mask = mask
                                        .with_sampling_flags(sampling)
                                        .with_array_layer(tile.array_layer as u8);
                                    let (handle, flags) = aux.encode(
                                        &mut geometry.instances,
                                        mask,
                                        glyph_clip,
                                        glyph_index,
                                        &mut records,
                                    );
                                    GlyphInstance {
                                        bounds,
                                        color: glyph_color,
                                        meta: [handle, tile.texels[0], tile.texels[1], flags],
                                    }
                                },
                            );
                            stats.glyph_instances += u32::from(!private);
                        }
                    };
                    match source {
                        GlyphSource::Text(glyphs, private) => {
                            let eviction_limit = pass
                                .signature
                                .admission
                                .glyph_evictions(pass.signature.sandbox);
                            let (public_atlas, private_atlas, restricted) =
                                if let Some(sandbox) = sandbox {
                                    (Some(&mut sandbox.public), &mut sandbox.private, true)
                                } else {
                                    (shared.as_deref_mut(), &mut self.private_atlas, false)
                                };
                            let atlas = if private {
                                let atlas = private_atlas
                                    .get_or_insert_with(|| {
                                        let linear =
                                            &self.samplers[&TextureSamplerDesc::LINEAR].sampler;
                                        let mut atlas = GlyphAtlas::new(
                                            &self.textures_layout,
                                            &self.sdf_layout,
                                            linear,
                                        )
                                        .into_private();
                                        atlas.set_budget(pass.signature.private_glyph_budget);
                                        if restricted {
                                            atlas.max_new_glyphs = 16;
                                        }
                                        atlas.begin_frame();
                                        Box::new(atlas)
                                    })
                                    .as_mut();
                                atlas.max_evictions =
                                    super::prepare::private_eviction_limit(pass.signature);
                                atlas
                            } else {
                                let public_atlas = public_atlas.expect("public glyph atlas");
                                public_atlas.max_evictions =
                                    public_atlas.max_evictions.min(eviction_limit);
                                public_atlas
                            };
                            atlas.mode = pass.signature.mode;
                            atlas.text_mode = mode;
                            let tile_paint = crate::atlas::GlyphTilePaint {
                                stroke_width,
                                soft_radius: shadow.max(glow),
                                spread: paint.distance_spread_texels,
                            };
                            let modulations = list.glyph_modulations(raw_source);
                            let modulate_fill = stroke_width == 0.0 && !flags.tint_color_glyphs();
                            let ink = if private {
                                &mut ink.private
                            } else {
                                &mut ink.public
                            };
                            // Only translations have a directly invertible clip in local pen space.
                            ink.clip =
                                fold_offset.map(|[x, y]| shift_rect(clip.rect.as_rect(), [-x, -y]));
                            ink.note_run(glyphs.len());
                            for (index, &glyph) in glyphs.iter().enumerate() {
                                let mut glyph_color = modulations
                                    .and_then(|slice| slice.get(index))
                                    .map_or(color, |sample| sample.apply(color, modulate_fill));
                                let alpha = unit_opacity(glyph_color.a);
                                if alpha == 0.0 {
                                    continue;
                                }
                                glyph_color.a = alpha;
                                geometry.check_sandbox_flux(pass)?;
                                let glyph = fret_render::PositionedGlyph {
                                    x: glyph.x + offset[0],
                                    y: glyph.y + offset[1],
                                    ..glyph
                                };
                                let mut clipped = None;
                                ink.position = Some(run_start + index);
                                let tile = atlas.tile_with_miss(
                                    &self.device,
                                    (font_scope, glyph, tile_paint),
                                    (raster, distance, snap_mode),
                                    (fonts, on_glyph_miss),
                                    (pins, ink),
                                    |bounds| {
                                        let bounds =
                                            fold_offset.map_or(bounds, |t| shift_rect(bounds, t));
                                        clipped = geometry.clipped_bounds(
                                            Bounds::from_rect(bounds),
                                            clip,
                                            effective_transform,
                                        );
                                        clipped.is_some()
                                    },
                                )?;
                                emit(
                                    geometry,
                                    tile,
                                    clipped,
                                    glyph_color.to_array(),
                                    index as u32,
                                    fold_offset,
                                    &mut stats,
                                );
                            }
                            if private && restricted {
                                geometry.finish_private_run();
                            }
                        }
                        GlyphSource::Icon(icon, bounds) => {
                            let fitted = icon.fit_rect(bounds);
                            let icon_bounds = if let Some(t) = fold_offset {
                                if snap.is_some() {
                                    let placed =
                                        snap_translated_rect(fitted, t, scale, list.pixel_origin());
                                    (placed, placed, [scale; 2])
                                } else {
                                    let placed = shift_rect(fitted, t);
                                    (placed, placed, [raster.scale() * raster.zoom(); 2])
                                }
                            } else {
                                raster.icon_bounds(fitted, snap)
                            };
                            let mut clipped = None;
                            let eviction_limit = pass
                                .signature
                                .admission
                                .glyph_evictions(pass.signature.sandbox);
                            let atlas = match sandbox {
                                Some(sandbox) => &mut sandbox.public,
                                None => shared.as_deref_mut().expect("public icon atlas"),
                            };
                            atlas.max_evictions = atlas.max_evictions.min(eviction_limit);
                            let tile = atlas.icon_tile(
                                &self.device,
                                icon,
                                icon_bounds,
                                (pins, &mut ink.icons),
                                |bounds| {
                                    clipped = geometry.clipped_bounds(
                                        Bounds::from_rect(bounds),
                                        clip,
                                        effective_transform,
                                    );
                                    clipped.is_some()
                                },
                            )?;
                            // Folded icons were placed directly in surface coordinates above.
                            emit(geometry, tile, clipped, base_color, 0, None, &mut stats);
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
                    if pass.signature.sandbox.is_some() {
                        return Err(RenderError::SandboxHostDraw);
                    }
                    let target = self.batch_target(
                        pass.signature.target,
                        pass.signature.layer_target,
                        geometry.layers.scope(),
                    )?;
                    let cached = if let Some(cached) = last_custom_material
                        && cached.id == material
                        && cached.target == target
                    {
                        cached
                    } else {
                        let registered = self
                            .materials
                            .get(&(material, target))
                            .filter(|m| m.distance_pipeline.is_none())
                            .ok_or(RenderError::MissingMaterial(material))?;
                        if !measure {
                            revisions.record_material(material, target, registered);
                        }
                        let groups = registered
                            .extra_groups
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner);
                        if let Some(missing) = registered
                            .extra_layouts
                            .iter()
                            .zip(groups.iter())
                            .position(|(layout, group)| layout.is_some() && group.is_none())
                        {
                            return Err(RenderError::MissingMaterialBindGroup(
                                material,
                                missing as u32 + registered.first_user_group(),
                            ));
                        }
                        if registered.backdrop.is_active() && pass.signature.world_space {
                            return Err(RenderError::UnsupportedDrawCommand);
                        }
                        if !registered.shader_clipped && pass.signature.world_space {
                            return Err(RenderError::WorldMaterialRequiresShaderClip(material));
                        }
                        let cached = CachedCustomMaterial {
                            id: material,
                            target,
                            shader_clipped: registered.shader_clipped,
                            enforce_rect_scissor: registered.enforce_rect_scissor,
                            batchable: registered.batchable,
                            padding: registered.padding,
                            backdrop: registered.backdrop,
                        };
                        last_custom_material = Some(cached);
                        cached
                    };
                    if vertex_count == 0 {
                        continue;
                    }
                    let scissor = if cached.shader_clipped {
                        if cached.enforce_rect_scissor
                            && geometry.world_bounds.is_none()
                            && clip.shaped_chain == 0
                            && clip.chain != 0
                        {
                            let Some(scissor) = HardwareScissor::logical(clip.rect) else {
                                continue;
                            };
                            Some(scissor)
                        } else {
                            None
                        }
                    } else {
                        if clip.shaped_chain != 0 {
                            return Err(RenderError::ShapedMaterialRequiresShaderClip(material));
                        }
                        let Some(scissor) = HardwareScissor::logical(clip.rect) else {
                            continue;
                        };
                        Some(scissor)
                    };
                    let data = list
                        .material_payload(payload)
                        .ok_or(RenderError::InvalidDrawPayload)?;
                    let transform =
                        *interned_transform.get_or_insert_with(|| geometry.intern_transform(world));
                    if bounds.width <= 0.0
                        || bounds.height <= 0.0
                        || ![bounds.x, bounds.y, bounds.width, bounds.height]
                            .into_iter()
                            .all(f32::is_finite)
                    {
                        continue;
                    }
                    let padded_bounds = if cached.padding > 0.0 {
                        Rect::new(
                            bounds.x - cached.padding,
                            bounds.y - cached.padding,
                            bounds.width + 2.0 * cached.padding,
                            bounds.height + 2.0 * cached.padding,
                        )
                    } else {
                        bounds
                    };
                    let Some(visible) =
                        geometry.visible_rect_bounds(padded_bounds, 0.0, clip, transform)
                    else {
                        continue;
                    };
                    let op = if cached.backdrop.is_active() {
                        if let super::BackdropSampling::Blurred { radius, .. } = cached.backdrop
                            && radius > 0.0
                        {
                            let physical_radius = f64::from(radius) * f64::from(scale);
                            GpuAdmissionResource::BlurRadius
                                .check(physical_radius.ceil() as u64, limits.max_blur_radius)?;
                        }
                        let backdrop_id = geometry.backdrops.len() as u32;
                        let mut draw = BackdropDraw::for_material(visible, cached.backdrop, scale);
                        draw.scope = geometry.layers.scope();
                        if let Some(labels) = &mut geometry.labels
                            && let Some(label) = list.debug_label(cmd_index as u32)
                        {
                            labels.backdrops.record(backdrop_id, label);
                        }
                        geometry.backdrops.push(draw);
                        geometry.layers.include_backdrop(draw.sample_bounds);
                        Draw(DrawPipeline::BackdropCustom(material.0, backdrop_id))
                    } else {
                        Draw(DrawPipeline::Custom(material.0))
                    };
                    if measure {
                        geometry.include_layer_bounds(visible);
                        continue;
                    }
                    let mut bytes = [0; 64];
                    bytes[..data.len()].copy_from_slice(data);
                    let key = BatchKey {
                        scissor,
                        vertex_count,
                        barrier: vertex_count != 4
                            || !cached.batchable
                            || cached.backdrop.is_active(),
                        ..BatchKey::new(op, transform)
                    };
                    let ordering = key.scissor.map(|_| {
                        transformed_bounds(
                            Bounds::from_rect(padded_bounds),
                            geometry.transforms[key.transform],
                        )
                        .filter(|bounds| {
                            !bounds.is_empty() && bounds.as_array().into_iter().all(f32::is_finite)
                        })
                        .unwrap_or(Bounds::UNBOUNDED)
                    });
                    geometry.push_visible(key, clip, visible, ordering, |_, clip| {
                        MaterialInstance {
                            bounds,
                            payload: bytemuck::cast(bytes),
                            clip,
                            payload_len: data.len() as u32,
                            opacity: unit_opacity(opacity),
                            reserved: cached.padding.to_bits(),
                        }
                    });
                    stats.custom_materials += 1;
                }
                DrawCmd::PushClip(shape) => {
                    geometry.clips.push((clip, host_clip));
                    if !hidden {
                        let contour = list
                            .resolve_clip(shape, snap)
                            .ok_or(RenderError::InvalidDrawPayload)?;
                        // Hard clips often start from the same parent for paint and rings.
                        let shared_parent = contour.hard && clip == host_clip;
                        clip = geometry.clip_shape(
                            clip,
                            contour,
                            world,
                            interned_transform,
                            screen_scale,
                            limits.max_clip_paths,
                        )?;
                        if shared_parent {
                            host_clip = clip;
                        } else if contour.hard {
                            host_clip = geometry.clip_shape(
                                host_clip,
                                contour,
                                world,
                                interned_transform,
                                screen_scale,
                                limits.max_clip_paths,
                            )?;
                        }
                    }
                    stats.clip_changes += 1;
                }
                DrawCmd::PopClip => {
                    if geometry
                        .layers
                        .depths()
                        .is_some_and(|depths| geometry.clips.len() == depths[0])
                    {
                        return Err(RenderError::UnbalancedDrawList);
                    }
                    (clip, host_clip) = geometry
                        .clips
                        .pop()
                        .ok_or(RenderError::UnbalancedDrawList)?;
                    stats.clip_changes += 1;
                }
                DrawCmd::PushTransform(id) => {
                    let local = list.transform(id).ok_or(RenderError::InvalidDrawPayload)?;
                    let mode = list
                        .transform_snap(id)
                        .ok_or(RenderError::InvalidDrawPayload)?;
                    geometry
                        .transform_stack
                        .push((world, interned_transform, snap_mode));
                    if !hidden {
                        if *local != IDENTITY {
                            world = mul(world, *local);
                            pure_translation = pure_translation_xy(world);
                            interned_transform = if world == IDENTITY {
                                Some(0)
                            } else if pure_translation.is_some() {
                                None
                            } else {
                                Some(geometry.intern_transform(world))
                            };
                        }
                        snap_mode = snap_mode.inherit(mode);
                        raster = scope_raster(world);
                        distance = glyph_distance(world, world_space);
                        snap = scope_snap(world, snap_mode);
                    }
                }
                DrawCmd::PopTransform => {
                    if geometry
                        .layers
                        .depths()
                        .is_some_and(|depths| geometry.transform_stack.len() == depths[1])
                    {
                        return Err(RenderError::UnbalancedDrawList);
                    }
                    (world, interned_transform, snap_mode) = geometry
                        .transform_stack
                        .pop()
                        .ok_or(RenderError::UnbalancedDrawList)?;
                    if !hidden
                        && interned_transform == Some(0)
                        && snap_mode == fret_render::SnapMode::Pixel
                    {
                        pure_translation = Some([0.0; 2]);
                        raster = root_raster;
                        distance = root_distance;
                        snap = root_snap;
                    } else if !hidden {
                        pure_translation = pure_translation_xy(world);
                        raster = scope_raster(world);
                        distance = glyph_distance(world, world_space);
                        snap = scope_snap(world, snap_mode);
                    }
                }
                DrawCmd::PushLayer {
                    opacity,
                    blend_mode,
                    bounds,
                    effect,
                } => {
                    let effect = effect
                        .map(|id| {
                            list.layer_effect(id)
                                .copied()
                                .ok_or(RenderError::InvalidDrawPayload)
                        })
                        .transpose()?;
                    let transform = if geometry.layers.is_hidden() {
                        0
                    } else {
                        *interned_transform.get_or_insert_with(|| geometry.intern_transform(world))
                    };
                    geometry.push_layer(
                        opacity,
                        blend_mode,
                        bounds,
                        (clip, surface_clip),
                        transform,
                        effect,
                    );
                    if !geometry.layers.is_hidden()
                        && let Some(labels) = &mut geometry.labels
                        && let Some(label) = list.debug_label(cmd_index as u32)
                    {
                        labels
                            .layers
                            .record((geometry.layers.count() - 1) as u32, label);
                    }
                    if let Some(source_clip) = geometry.defer_layer_clip((clip, host_clip)) {
                        let path_depth = clip.path_depth;
                        clip = source_clip.with_path_depth(path_depth);
                        host_clip = source_clip;
                    }
                    GpuAdmissionResource::NestingDepth
                        .check(u64::from(geometry.layers.depth()), limits.max_nesting_depth)?;
                }
                DrawCmd::PopLayer => {
                    if let Some(saved) = geometry.pop_layer()? {
                        (clip, host_clip) = saved;
                    }
                }
                DrawCmd::RenderSlot { id, bounds } => {
                    if pass.signature.sandbox.is_some() {
                        return Err(RenderError::SandboxHostDraw);
                    }
                    if measure {
                        if geometry.layers.depths().is_some() {
                            return Err(RenderError::RenderSlotInIsolatedLayer);
                        }
                        continue;
                    }
                    let transform =
                        *interned_transform.get_or_insert_with(|| geometry.intern_transform(world));
                    geometry.push_render_slot(id, bounds, clip, transform)?;
                }
                _ => return Err(RenderError::UnsupportedDrawCommand),
            }
            // Deferred composites can precede the item emitted by this command.
            // Keep annotations out of BatchKey and follow the final permutation.
            if let Some(labels) = &mut geometry.labels
                && matches!(
                    cmd,
                    DrawCmd::CustomMaterial { .. }
                        | DrawCmd::ExternalTexture { .. }
                        | DrawCmd::RenderSlot { .. }
                )
                && geometry.batcher.item_count() > before
                && let Some(label) = list.debug_label(cmd_index as u32)
            {
                labels
                    .items
                    .record((geometry.batcher.item_count() - 1) as u32, label);
            }
        }
        if !geometry.clips.is_empty()
            || !geometry.transform_stack.is_empty()
            || geometry.layers.depths().is_some()
        {
            return Err(RenderError::UnbalancedDrawList);
        }
        geometry.flat_order.flush(&mut geometry.batcher, true);
        geometry.finalize_layers(scale, pass.pixel_extent, pass.max_texture_dimension)?;
        stats.set_draw_coverage(pass.pixel_extent, geometry.shaded_pixels);
        Ok(stats)
    }

    pub(super) fn texture_flags(
        &self,
        id: TextureId,
        revisions: &mut ResourceRevisions,
    ) -> Result<u32, RenderError> {
        let slot = self
            .textures
            .get(&id)
            .ok_or(RenderError::MissingTexture(id))?;
        revisions.textures.entry(id).or_insert(PreparedTexture {
            geometry_revision: slot.geometry_revision,
            content_revision: slot.content_revision(),
            binding: None,
        });
        Ok(slot.flags)
    }
}

impl Geometry {
    fn include_layer_bounds(&mut self, visible: Bounds) {
        if self.layers.scope() != 0 {
            self.emit_pending_layer_composites();
            self.layers.include(visible);
        }
    }

    fn finish_private_run(&mut self) {
        if let Some(PrivateRun {
            mut key,
            bounds,
            count,
        }) = self.private_run.take()
        {
            key.scissor = Some(HardwareScissor::Pixels(sandbox_pixels(
                bounds,
                self.sandbox_scale,
            )));
            for _ in 0..count {
                self.batcher.push(key, bounds);
            }
        }
    }

    fn check_sandbox_flux(&self, pass: &PreparedPass) -> Result<(), RenderError> {
        if let (Some(flux), Some(quota)) = (self.sandbox_flux, pass.signature.sandbox) {
            GpuAdmissionResource::SandboxPixelFlux.check(flux, quota.max_pixel_flux)?;
        }
        Ok(())
    }

    fn push_render_slot(
        &mut self,
        id: u32,
        bounds: Rect,
        clip: ClipState,
        transform: usize,
    ) -> Result<(), RenderError> {
        if self.layers.depths().is_some() {
            return Err(RenderError::RenderSlotInIsolatedLayer);
        }
        let Some(visible) = self.clipped_bounds(Bounds::from_rect(bounds), clip, transform) else {
            return Ok(());
        };
        let index = self.render_slots.len() as u32;
        self.render_slots.push(RenderSlotEntry {
            id,
            bounds,
            visible,
            clip_rect: clip.rect,
        });
        self.flat_order.flush(&mut self.batcher, false);
        self.batcher.push(
            BatchKey::new(PreparedOp::RenderSlot(index), transform),
            visible,
        );
        self.instances.push_marker();
        Ok(())
    }

    fn intern_transform(&mut self, world: Matrix) -> usize {
        if world == IDENTITY {
            return 0;
        }
        let bits = bytemuck::cast::<_, [u32; 16]>(world).map(|bits| {
            if bits == (-0.0_f32).to_bits() {
                0
            } else {
                bits
            }
        });
        *self.transform_ids.entry(bits).or_insert_with(|| {
            let id = self.transforms.len();
            self.transforms.push(world);
            id
        })
    }

    #[inline]
    pub(super) fn clipped_bounds(
        &self,
        local: Bounds,
        clip: ClipState,
        transform: usize,
    ) -> Option<Bounds> {
        self.clipped_bounds_with_pad(local, clip, transform, 0.0)
    }

    #[inline]
    fn clipped_bounds_with_pad(
        &self,
        local: Bounds,
        clip: ClipState,
        transform: usize,
        pad: f32,
    ) -> Option<Bounds> {
        let clip = clip.rect;
        if local.is_empty() || clip.is_empty() {
            return None;
        }
        let mut mapped = if transform == 0 {
            if pad == 0.0
                && clip.min[0] <= local.min[0]
                && clip.min[1] <= local.min[1]
                && local.max[0] <= clip.max[0]
                && local.max[1] <= clip.max[1]
            {
                return Some(local);
            }
            local
        } else {
            let matrix = self.transforms[transform];
            if affine_xy(matrix) {
                transformed_bounds(local, matrix)?
            } else {
                visible_projected_bounds(local, matrix, clip)?
            }
        };
        let degenerate_world = self.world_bounds.is_some() && mapped.is_empty();
        if mapped.is_empty() && !degenerate_world {
            return None;
        }
        if pad != 0.0 {
            mapped.min = mapped.min.map(|edge| edge - pad);
            mapped.max = mapped.max.map(|edge| edge + pad);
        }
        if degenerate_world {
            // A line in surface XY can have area after the camera projects its depth.
            let visible = Bounds {
                min: std::array::from_fn(|axis| mapped.min[axis].max(clip.min[axis])),
                max: std::array::from_fn(|axis| mapped.max[axis].min(clip.max[axis])),
            };
            return (mapped.as_array().into_iter().all(f32::is_finite)
                && (0..2).all(|axis| visible.min[axis] <= visible.max[axis]))
            .then_some(visible);
        }
        let visible = mapped.intersection(clip);
        (!visible.is_empty()).then_some(visible)
    }

    #[inline]
    fn push<T: bytemuck::Pod>(
        &mut self,
        key: BatchKey,
        bounds: Rect,
        clip: ClipState,
        make: impl FnOnce(&mut Self, u32) -> T,
    ) -> bool {
        self.push_with_pad(key, (bounds, 0.0), clip, make)
    }

    #[inline]
    fn visible_rect_bounds(
        &self,
        bounds: Rect,
        pad: f32,
        clip: ClipState,
        transform: usize,
    ) -> Option<Bounds> {
        if bounds.width <= 0.0
            || bounds.height <= 0.0
            || ![bounds.x, bounds.y, bounds.width, bounds.height]
                .into_iter()
                .all(f32::is_finite)
        {
            return None;
        }
        self.clipped_bounds_with_pad(Bounds::from_rect(bounds), clip, transform, pad)
    }

    #[inline]
    fn push_with_pad<T: bytemuck::Pod>(
        &mut self,
        key: BatchKey,
        (bounds, pad): (Rect, f32),
        clip: ClipState,
        make: impl FnOnce(&mut Self, u32) -> T,
    ) -> bool {
        let Some(visible) = self.visible_rect_bounds(bounds, pad, clip, key.transform) else {
            return false;
        };
        let local = Bounds::from_rect(bounds);
        let ordering = key.scissor.map(|_| {
            // A hardware scissor stays in attachment pixels when a caller changes projection.
            // Use the unscissored geometry for overlap, and the clipped bound for layer sizing.
            transformed_bounds(local, self.transforms[key.transform])
                .filter(|bounds| {
                    !bounds.is_empty() && bounds.as_array().into_iter().all(f32::is_finite)
                })
                .unwrap_or(Bounds::UNBOUNDED)
        });
        self.push_visible(key, clip, visible, ordering, make);
        true
    }

    #[inline]
    fn push_visible<T: bytemuck::Pod>(
        &mut self,
        mut key: BatchKey,
        clip: ClipState,
        visible: Bounds,
        ordering: Option<Bounds>,
        make: impl FnOnce(&mut Self, u32) -> T,
    ) {
        if !matches!(
            key.op,
            PreparedOp::Backdrop(_) | Draw(DrawPipeline::PrivateGlyph(_))
        ) && let Some(pixels) =
            PixelRegion::crop(visible, self.sandbox_scale, self.shading_extent)
        {
            self.shaded_pixels = self.shaded_pixels.saturating_add(pixel_area(pixels.size));
        }
        if let Some(flux) = &mut self.sandbox_flux {
            let bounds = self.world_bounds.unwrap_or(visible);
            let [x, y, width, height] = sandbox_pixels(bounds, self.sandbox_scale);
            // The restricted root pass enforces the prepared projection and viewport.
            // Unpadded identity image and glyph vertices are already inside
            // the outward-rounded rectangle (and clipped by the root viewport).
            // Keep charging the same flux, including for the unclipped fast path.
            let exact_rect = self.sandbox_exact_screen
                && self.layers.scope() == 0
                && key.transform == 0
                && clip.chain == 0
                && matches!(
                    key.op,
                    Draw(DrawPipeline::Glyph(_))
                        | Draw(DrawPipeline::PrivateGlyph(_))
                        | Draw(DrawPipeline::Sprite(_))
                        | Draw(DrawPipeline::External(_))
                        | Draw(DrawPipeline::BgImage(_))
                );
            if self.world_bounds.is_none() && !exact_rect {
                key.scissor = Some(HardwareScissor::Pixels([x, y, width, height]));
            }
            *flux = flux.saturating_add(
                (width as u64 * height as u64).saturating_mul(u64::from(self.sandbox_samples)),
            );
        }
        let scope = self.layers.scope();
        if scope != 0 {
            self.emit_pending_layer_composites();
            key.scope = scope;
            self.layers.include(visible);
        }
        key.non_planar_transform =
            key.transform != 0 && non_planar_transform(self.transforms[key.transform]);
        // Keep paint order when surface XY cannot describe overlap in the camera projection.
        let ordering = if self.world_bounds.is_some() && ordering.unwrap_or(visible).is_empty() {
            Some(clip.rect)
        } else {
            ordering
        };
        let private_scissor =
            matches!(key.op, Draw(DrawPipeline::PrivateGlyph(_))) && key.scissor.is_some();
        if private_scissor {
            key.scissor = None;
            let run = self.private_run.get_or_insert(PrivateRun {
                key,
                bounds: visible,
                count: 0,
            });
            debug_assert_eq!(run.key, key);
            run.bounds = run.bounds.union(visible);
            run.count += 1;
        } else if self.flat_order.highest.is_none()
            || ordering.is_some()
            || !self.flat_order.defer(key, visible)
        {
            if self.flat_order.highest.is_some() {
                self.flat_order.flush(&mut self.batcher, false);
            }
            self.batcher
                .push_with_visible_bounds(key, ordering.unwrap_or(visible), visible);
        }
        let clip = if private_scissor
            || matches!(
                key.op,
                Draw(DrawPipeline::Custom(_) | DrawPipeline::BackdropCustom(..))
            ) {
            self.materialize_clip(clip.chain)
        } else {
            self.materialize_clip_for_bounds(clip, ordering.unwrap_or(visible))
        };
        let instance = make(self, clip);
        self.instances.push(&instance);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_order_matches_the_tree_across_overlap_and_budget_fallbacks() {
        use DrawPipeline::{Glyph, Quad, SimpleQuad};
        let mut geometry = Geometry::default();
        let mut reference = super::super::Batcher::default();
        for (count, overlap) in [(40, false), (40, true), (200, false), (40, false)] {
            reference.begin();
            geometry.batcher.begin();
            geometry.flat_order.begin(true);
            geometry.instances.clear();
            let mut push = |pipeline, x, width| {
                let rect = Bounds::from_rect(Rect::new(x, 0., width, 10.));
                let mut key = BatchKey::new(Draw(pipeline), 0);
                key.opaque_cover = pipeline == SimpleQuad;
                reference.push(key, rect);
                geometry.push_visible(
                    key,
                    ClipState::new(Bounds::UNBOUNDED),
                    rect,
                    None,
                    |_, _| [0_u32; 4],
                );
            };
            push(SimpleQuad, 0., 5000.);
            for i in 0..count {
                let x = i as f32 * 20.;
                push(Glyph(0), x, 10.);
                push(Quad, x + if overlap && i == 20 { 9. } else { 10. }, 10.);
            }
            assert_eq!(
                geometry.flat_order.highest.is_some(),
                !overlap && count == 40
            );
            geometry.flat_order.flush(&mut geometry.batcher, true);
            geometry.batcher.finish();
            reference.finish();
            assert_eq!(geometry.batcher.permutation, reference.permutation);
            assert!(geometry.batcher.trace().eq(reference.trace()));
            let batches = |b: &super::super::Batcher| {
                b.batches
                    .iter()
                    .map(|batch| (batch.key, batch.start, batch.end))
                    .collect::<Vec<_>>()
            };
            assert_eq!(batches(&geometry.batcher), batches(&reference));
        }
    }

    #[test]
    fn flat_order_rejects_keys_it_cannot_reconstruct() {
        let mut order = FlatOrder::default();
        order.begin(true);
        let bounds = Bounds::from_rect(Rect::new(0., 0., 8., 8.));
        let key = BatchKey::new(Draw(DrawPipeline::SimpleQuad), 0);
        assert!(order.defer(
            BatchKey {
                opaque_cover: true,
                ..key
            },
            bounds
        ));
        for other in [
            BatchKey {
                transform: 1,
                ..key
            },
            BatchKey { scope: 1, ..key },
            BatchKey {
                barrier: true,
                ..key
            },
            BatchKey {
                scissor: HardwareScissor::logical(bounds),
                ..key
            },
            BatchKey {
                vertex_count: 6,
                ..key
            },
            BatchKey {
                non_planar_transform: true,
                ..key
            },
        ] {
            assert!(!order.defer(other, bounds));
        }
        assert_eq!(order.pending, [(DrawPipeline::SimpleQuad, bounds, true)]);
    }

    #[test]
    fn glyph_run_cursor_matches_binary_search_for_sparse_dense_and_empty_overrides() {
        use super::super::GlyphRunPaint;
        for step in [None, Some(1), Some(7)] {
            let table: Vec<_> = (0..64)
                .filter(|i| step.is_some_and(|step| i % step == 0))
                .map(|command| GlyphRunPaint {
                    command,
                    mode: Some(fret_render::TextRenderMode::Coverage),
                    ..Default::default()
                })
                .collect();
            let mut cursor = table.as_slice();
            for command in 0..70 {
                let expected = table
                    .binary_search_by_key(&command, |r| r.command)
                    .map(|i| table[i])
                    .unwrap_or_default();
                assert_eq!(next_run(&mut cursor, command), expected);
            }
            assert!(cursor.is_empty());
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn whole_prepare_hit_keeps_a_recently_used_page_ahead_of_a_colder_page() {
        use fret_render::UiSurface;

        let (adapter, device, queue) = super::super::noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let target = super::super::PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
        renderer
            .pipelines
            .insert(target, super::super::PipelineSet::default());

        renderer.set_glyph_atlas_budget(crate::GlyphAtlasBudget {
            max_pages: 2,
            max_bytes: 2 * 32 * 32,
            ..Default::default()
        });
        renderer.atlas.lock().max_page_extent = 32;
        let surface = UiSurface::Offscreen {
            width: 64.0,
            height: 64.0,
            scale_factor: 1.0,
        };
        let list = || {
            let icon = Icon::new([fret_render::IconPath::new(
                "M0 0H24V24H0Z",
                fret_render::IconStyle::Fill,
            )]);
            let mut list = DrawList::new();
            list.push_icon(&icon, Rect::new(0.0, 0.0, 30.0, 30.0), Color::WHITE);
            list
        };
        let hot = list();
        let cold = list();
        let incoming = list();
        let mut hot_pass = renderer.create_pass_state();
        let mut cold_pass = renderer.create_pass_state();
        let prepare = |renderer: &mut WgpuUiRenderer, state: &mut crate::UiPassState, list| {
            renderer
                .prepare(state, &queue, list, target, surface)
                .unwrap()
        };
        assert_eq!(
            prepare(&mut renderer, &mut hot_pass, &hot).atlas_rasterizations,
            1
        );
        assert_eq!(
            prepare(&mut renderer, &mut cold_pass, &cold).atlas_rasterizations,
            1
        );
        assert_eq!(
            prepare(&mut renderer, &mut hot_pass, &hot).instance_upload_bytes,
            0
        );
        assert_eq!(
            hot_pass.prepare_reuse_outcome(),
            Some(super::super::PrepareReuseOutcome::Hit)
        );
        hot_pass.clear_glyph_pins();
        cold_pass.clear_glyph_pins();

        let mut probe = renderer.create_pass_state();
        assert_eq!(
            prepare(&mut renderer, &mut probe, &incoming).glyph_evictions,
            1
        );
        assert_eq!(
            prepare(&mut renderer, &mut probe, &hot).atlas_rasterizations,
            0
        );
        assert_eq!(
            prepare(&mut renderer, &mut probe, &cold).atlas_rasterizations,
            1
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn simple_and_decorated_quads_sort_together_and_keep_overlap_order() {
        use fret_render::{Corners, QuadPaint, UiSurface};

        let (adapter, device, queue) = super::super::noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut state = renderer.create_pass_state();
        let target = super::super::PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
        renderer
            .pipelines
            .insert(target, super::super::PipelineSet::default());
        let surface = UiSurface::Offscreen {
            width: 128.0,
            height: 128.0,
            scale_factor: 1.0,
        };
        let mut list = DrawList::new();
        for (x, paint) in [
            (0.0, QuadPaint::default()),
            (
                16.0,
                QuadPaint::default().with(|paint| paint.corners = Corners::all(4.0)),
            ),
            (20.0, QuadPaint::default()),
            (
                40.0,
                QuadPaint::default().with(|paint| paint.border_color = Color::WHITE),
            ),
        ] {
            list.push_quad(
                Rect::new(x, 0.0, 8.0, 8.0),
                Color::WHITE,
                Default::default(),
                0.5,
                paint,
            );
        }
        let stats = renderer
            .prepare(&mut state, &queue, &list, target, surface)
            .unwrap();

        assert_eq!((stats.quad_instances, stats.draw_calls), (4, 3));
        assert_eq!(state.geometry.batcher.permutation, [0, 3, 1, 2]);
        assert_eq!(
            state
                .geometry
                .batcher
                .batches
                .iter()
                .map(|batch| batch.key.op)
                .collect::<Vec<_>>(),
            [
                Draw(DrawPipeline::SimpleQuad),
                Draw(DrawPipeline::Quad),
                Draw(DrawPipeline::SimpleQuad)
            ]
        );
    }

    use bytemuck::Zeroable;

    #[test]
    fn scissored_materials_use_unclipped_overlap_and_keep_clipped_trace_bounds() {
        let mut geometry = Geometry::default();
        geometry.transforms.push(IDENTITY);
        let viewport = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, 64.0, 64.0)));
        let quad = BatchKey::new(Draw(DrawPipeline::SimpleQuad), 0);
        let unrelated = Rect::new(48.0, 0.0, 8.0, 8.0);
        assert!(geometry.push(quad, unrelated, viewport, |_, _| QuadInstance::zeroed()));

        let clips = [
            Rect::new(32.0, 0.0, 8.0, 8.0),
            Rect::new(32.0, 0.0, 16.0, 8.0),
        ];
        for clip in clips {
            let clip = ClipState::new(Bounds::from_rect(clip));
            let key = BatchKey {
                scissor: HardwareScissor::logical(clip.rect),
                ..BatchKey::new(Draw(DrawPipeline::Custom(0)), 0)
            };
            let bounds = Rect::new(0.0, 0.0, 48.0, 8.0);
            assert!(geometry.push(key, bounds, clip, |_, _| MaterialInstance::zeroed()));
        }

        // A replay translated 32 pixels right exposes both materials behind the final quad.
        let foreground = Rect::new(0.0, 0.0, 8.0, 8.0);
        assert!(geometry.push(quad, foreground, viewport, |_, _| QuadInstance::zeroed()));
        geometry.batcher.finish();

        assert_eq!(geometry.batcher.permutation, [0, 1, 2, 3]);
        assert_eq!(
            geometry
                .batcher
                .trace()
                .map(|entry| entry.bounds)
                .collect::<Vec<_>>(),
            [clips[0], clips[1], foreground]
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn coplanar_world_quads_batch_across_local_transforms() {
        use fret_render::UiSurface;

        let (adapter, device, queue) = super::super::noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let target = super::super::PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
        renderer
            .pipelines
            .insert(target, super::super::PipelineSet::default());
        let mut state = renderer.create_pass_state();
        let surface = UiSurface::WorldSpace3D {
            width: 128.0,
            height: 128.0,
            pixels_per_unit: 1.0,
            raster_scale: 1.0,
            model_matrix: IDENTITY,
        };
        let mut shift = IDENTITY;
        shift[3][0] = 64.0;
        let commands = |transform| {
            let mut list = DrawList::new();
            for y in [8.0, 24.0] {
                for transform in [IDENTITY, transform] {
                    list.push_transform(transform);
                    list.push_quad(
                        Rect::new(8.0, y, 8.0, 8.0),
                        Color::WHITE,
                        Default::default(),
                        0.5,
                        Default::default(),
                    );
                    list.push(DrawCmd::PopTransform);
                }
            }
            list
        };

        // Pure XY translation on z=0 folds into identity transform 0 -> single draw call.
        let stats = renderer
            .prepare(&mut state, &queue, &commands(shift), target, surface)
            .unwrap();
        assert_eq!((stats.quad_instances, stats.draw_calls), (4, 1));
        assert_eq!(state.geometry.transforms.len(), 1);
        assert_eq!(state.geometry.batcher.permutation, [0, 1, 2, 3]);

        // Coplanar non-translation transform stays distinct and reorders across identity draws.
        shift[0][0] = 2.0;
        let stats = renderer
            .prepare(&mut state, &queue, &commands(shift), target, surface)
            .unwrap();
        assert_eq!((stats.quad_instances, stats.draw_calls), (4, 2));
        assert_eq!(state.geometry.batcher.permutation, [0, 2, 1, 3]);

        // Non-zero Z translation never folds and acts as a non-planar barrier.
        let mut depth_shift = IDENTITY;
        depth_shift[3][0] = 64.0;
        depth_shift[3][2] = 1.0;
        let stats = renderer
            .prepare(&mut state, &queue, &commands(depth_shift), target, surface)
            .unwrap();
        assert_eq!((stats.quad_instances, stats.draw_calls), (4, 4));
        assert_eq!(state.geometry.transforms.len(), 2);
        assert_eq!(state.geometry.batcher.permutation, [0, 1, 2, 3]);
    }

    #[test]
    fn w2a_slot_splits_nonoverlapping_reorder_segments_without_an_instance() {
        let mut geometry = Geometry::default();
        geometry.transforms.push(IDENTITY);
        let extent = Bounds::from_rect(Rect::new(0.0, 0.0, 128.0, 128.0));
        let clip = ClipState::new(extent);
        let quad = BatchKey::new(Draw(DrawPipeline::Quad), 0);
        let sprite = BatchKey::new(Draw(DrawPipeline::Sprite(4)), 0);
        let first = Rect::new(0.0, 0.0, 16.0, 16.0);
        let slot = Rect::new(32.0, 0.0, 16.0, 16.0);
        let last = Rect::new(64.0, 0.0, 16.0, 16.0);
        assert!(geometry.push(quad, first, clip, |_, _| QuadInstance::zeroed()));
        assert!(geometry.push(sprite, first, clip, |_, _| ImageInstance::zeroed()));
        geometry.push_render_slot(9, slot, clip, 0).unwrap();
        assert!(geometry.push(quad, last, clip, |_, _| QuadInstance::zeroed()));
        geometry.batcher.finish();

        let batches = &geometry.batcher.batches;
        let pipelines: Vec<_> = batches.iter().map(|batch| batch.key.op).collect();
        assert_eq!(
            pipelines,
            [
                Draw(DrawPipeline::Quad),
                Draw(DrawPipeline::Sprite(4)),
                PreparedOp::RenderSlot(0),
                Draw(DrawPipeline::Quad)
            ]
        );
        assert_eq!(geometry.render_slots[0].id, 9);
        assert_eq!(geometry.instances.pack(batches), 3 * 64);
        assert_eq!(geometry.instances.range(3, 1), 2..3);
        assert!(geometry.gpu_clips.is_empty());
    }

    #[test]
    fn w2a_fully_behind_slot_never_enqueues_a_callback() {
        let mut geometry = Geometry::default();
        let mut perspective = IDENTITY;
        perspective[0][3] = -0.01;
        geometry.transforms.extend([IDENTITY, perspective]);
        let surface = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, 128.0, 128.0)));
        geometry
            .push_render_slot(1, Rect::new(101.0, 5.0, 20.0, 16.0), surface, 1)
            .unwrap();
        assert!(geometry.render_slots.is_empty());
        geometry
            .push_render_slot(2, Rect::new(5.0, 5.0, 110.0, 16.0), surface, 1)
            .unwrap();
        assert_eq!(geometry.render_slots.len(), 1);
        assert_eq!(geometry.render_slots[0].id, 2);
    }

    #[test]
    fn w2a_bounds_keep_quads_crossing_the_surface_near_plane() {
        let mut geometry = Geometry::default();
        let mut perspective = IDENTITY;
        perspective[0][3] = -0.01;
        geometry.transforms.extend([IDENTITY, perspective]);
        let local = Bounds::from_rect(Rect::new(5.0, 5.0, 110.0, 16.0));
        let surface = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, 128.0, 128.0)));
        let crossing = geometry.clipped_bounds(local, surface, 1).unwrap();
        assert!(crossing.min[0] > local.min[0] && crossing.min[1] > local.min[1]);
        assert_eq!(crossing.max, surface.rect.max);
        let front = Bounds::from_rect(Rect::new(5.0, 5.0, 20.0, 16.0));
        let mapped = geometry.clipped_bounds(front, surface, 1).unwrap();
        assert!(mapped.min[0] > front.min[0] && mapped.max[0] > front.max[0]);
        let behind = Bounds::from_rect(Rect::new(101.0, 5.0, 20.0, 16.0));
        assert_eq!(geometry.clipped_bounds(behind, surface, 1), None);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn scrolled_40_rows_fold_into_two_draw_calls_with_zero_overlap_or_transform_breaks() {
        use fret_render::{BatchBreakReason, ClipShape, GlyphKey, UiSurface, font_resolver};
        use skrifa::MetadataProvider;

        let (adapter, device, queue) = super::super::noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let target = super::super::PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
        renderer
            .pipelines
            .insert(target, super::super::PipelineSet::default());
        let mut state = renderer.create_pass_state();
        let surface = UiSurface::Offscreen {
            width: 400.0,
            height: 960.0,
            scale_factor: 1.0,
        };
        let font = ttf_noto_sans::REGULAR;
        let charmap = skrifa::FontRef::from_index(font, 0).unwrap().charmap();
        let source = FontSource::new(font, 0, &[], false, None);
        let glyph_a = charmap.map('A').unwrap().to_u32() as u16;
        let mut list = DrawList::new();
        list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
            0.0, 0.0, 400.0, 960.0,
        ))));
        let mut scroll = IDENTITY;
        scroll[3][1] = -24_000_000.0;
        list.push_transform(scroll);
        for row in 0..40 {
            let y = 24_000_000.0 + row as f32 * 24.0;
            list.push_quad(
                Rect::new(0.0, y, 400.0, 24.0),
                Color::from_linear(0.1, 0.2, 0.3, 1.0),
                Default::default(),
                1.0,
                Default::default(),
            );
            let glyphs = [0, 1, 2, 3].map(|col| PositionedGlyph {
                key: GlyphKey {
                    font_id: 0,
                    glyph_id: glyph_a,
                    size_px_q4: 14 * 16,
                },
                x: 12.0 + col as f32 * 10.0,
                y: y + 17.0,
            });
            list.push_glyph_run(&glyphs, Color::WHITE);
        }
        list.push(DrawCmd::PopTransform);
        list.push(DrawCmd::PopClip);

        let stats = renderer
            .prepare_with_resolver(
                &mut state,
                &queue,
                &list,
                target,
                surface,
                &font_resolver(|_| Some(source)),
            )
            .unwrap();
        assert_eq!(stats.quad_instances, 40);
        assert_eq!(stats.glyph_instances, 160);
        assert!(stats.draw_calls <= 2, "draw_calls={}", stats.draw_calls);
        assert_eq!(stats.draw_calls, 2);
        assert_eq!(stats.batch_breaks.count(BatchBreakReason::OverlapOrder), 0);
        assert_eq!(
            stats.batch_breaks.count(BatchBreakReason::TransformChange),
            0
        );
        assert_eq!(state.geometry.transforms.len(), 1);
        assert_eq!(
            state
                .geometry
                .batcher
                .batches
                .iter()
                .map(|b| b.key.op)
                .collect::<Vec<_>>(),
            [Draw(DrawPipeline::SimpleQuad), Draw(DrawPipeline::Glyph(0))]
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn translated_128_glyph_runs_fold_into_one_draw_call_and_preserve_snap_mode() {
        use fret_render::{
            BatchBreakReason, ClipShape, GlyphKey, SnapMode, UiSurface, font_resolver,
        };
        use skrifa::MetadataProvider;

        let (adapter, device, queue) = super::super::noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let target = super::super::PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
        renderer
            .pipelines
            .insert(target, super::super::PipelineSet::default());
        let mut state = renderer.create_pass_state();
        let surface = UiSurface::Offscreen {
            width: 1280.0,
            height: 720.0,
            scale_factor: 1.0,
        };
        let font = ttf_noto_sans::REGULAR;
        let charmap = skrifa::FontRef::from_index(font, 0).unwrap().charmap();
        let source = FontSource::new(font, 0, &[], false, None);
        let glyph_id = charmap.map('9').unwrap().to_u32() as u16;
        let glyph = PositionedGlyph {
            key: GlyphKey {
                font_id: 0,
                glyph_id,
                size_px_q4: 16 * 16,
            },
            x: 4.0,
            y: 18.0,
        };

        // Prime the resting glyph mask at identity, then reuse the same DrawList/FontScope.
        let mut list = DrawList::new();
        list.push_glyph_run(&[glyph], Color::WHITE);
        let seeded = renderer
            .prepare_with_resolver(
                &mut state,
                &queue,
                &list,
                target,
                surface,
                &font_resolver(|_| Some(source)),
            )
            .unwrap();
        assert_eq!(seeded.atlas_rasterizations, 1);

        // Emit 128 fractional SnapMode::Preserve translated + clipped glyph runs (Hud120Hz shape).
        list.clear();
        for i in 0..128 {
            let mut tx = IDENTITY;
            tx[3][0] = (i % 16) as f32 * 75.0 + 0.37;
            tx[3][1] = (i / 16) as f32 * 40.0 + 0.61;
            list.push_transform_with_snap(tx, SnapMode::Preserve);
            list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
                0.0, 0.0, 70.0, 24.0,
            ))));
            list.push_glyph_run(&[glyph], Color::WHITE);
            list.push(DrawCmd::PopClip);
            list.push(DrawCmd::PopTransform);
        }
        let stats = renderer
            .prepare_with_resolver(
                &mut state,
                &queue,
                &list,
                target,
                surface,
                &font_resolver(|_| Some(source)),
            )
            .unwrap();
        assert_eq!(stats.glyph_instances, 128);
        assert_eq!(stats.draw_calls, 1);
        assert_eq!(
            stats.batch_breaks.count(BatchBreakReason::TransformChange),
            0
        );
        assert_eq!(state.geometry.transforms.len(), 1);
        // Preserved translation reuses the resting local subpixel bin with zero new rasters.
        assert_eq!(stats.atlas_rasterizations, 0);
        assert_eq!(
            state.geometry.batcher.batches[0].key.op,
            Draw(DrawPipeline::Glyph(0))
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pure_quad_and_text_compiles_only_used_pipelines_and_record_creates_zero() {
        use fret_render::{GlyphKey, UiSurface, font_resolver};
        use skrifa::MetadataProvider;

        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            return;
        };
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        assert!(renderer.shaders.shaders.iter().all(|s| s.get().is_none()));

        let format = wgpu::TextureFormat::Rgba8Unorm;
        let target = super::super::PassTargetKey::new(format);
        let mut state = renderer.create_pass_state();
        let surface = UiSurface::Offscreen {
            width: 128.0,
            height: 64.0,
            scale_factor: 1.0,
        };
        let font = ttf_noto_sans::REGULAR;
        let charmap = skrifa::FontRef::from_index(font, 0).unwrap().charmap();
        let source = FontSource::new(font, 0, &[], false, None);
        let glyph = PositionedGlyph {
            key: GlyphKey {
                font_id: 0,
                glyph_id: charmap.map('F').unwrap().to_u32() as u16,
                size_px_q4: 16 * 16,
            },
            x: 8.0,
            y: 24.0,
        };
        // Start each case with a cold renderer on the same device. A rounded and a
        // shadowed instance may even merge into the same ordered draw batch.
        let count = || device.get_internal_counters().hal.render_pipelines.read();
        for (rounded, shadow, extra_glyph) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            use fret_render::{BoxShadow, Corners, QuadDecorationView, QuadPaint};
            let mut cold = WgpuUiRenderer::new(&device, &adapter).unwrap();
            let mut pass = cold.create_pass_state();
            let mut scene = DrawList::new();
            let bounds = Rect::new(4., 4., 40., 32.);
            scene.push_quad(
                bounds,
                Color::WHITE,
                Default::default(),
                1.,
                Default::default(),
            );
            if rounded {
                scene.push_quad(
                    bounds,
                    Color::WHITE,
                    Default::default(),
                    1.,
                    QuadPaint::default().with(|q| q.corners = Corners::all(4.)),
                );
                scene.push_glyph_run(&[glyph], Color::WHITE);
            }
            if shadow {
                let shadows = [BoxShadow::default().with_blur(3.).with_color(Color::BLACK)];
                let id = scene.push_decoration_view(
                    QuadDecorationView::default().with(|d| d.shadows = &shadows),
                );
                scene.push_quad(
                    bounds,
                    Color::WHITE,
                    Default::default(),
                    1.,
                    QuadPaint::default().with(|q| q.decoration = Some(id)),
                );
            }
            let mut runs = Vec::new();
            if extra_glyph {
                let mut run = crate::GlyphRunPaint {
                    command: scene.commands().len(),
                    ..Default::default()
                };
                run.paint.shadow_blur_px = 1.;
                runs.push(run);
                scene.push_glyph_run(&[glyph], Color::BLACK);
            }
            let before = count();
            cold.prepare_with(
                &mut pass,
                &queue,
                &scene,
                target,
                surface,
                crate::PrepareConfig::new()
                    .with_fonts(&font_resolver(|_| Some(source)))
                    .with_text_render_mode(fret_render::TextRenderMode::Coverage)
                    .with_glyph_runs(runs),
            )
            .unwrap();
            assert_eq!(count() - before, if rounded { 3 } else { 1 });
            let set = &cold.pipelines[&target];
            assert!(set.simple_quad.get().is_some());
            assert_eq!(set.rounded_quad.get().is_some(), rounded && !shadow);
            assert_eq!(set.shadow_quad.get().is_some(), shadow);
            assert!(set.quad.get().is_none());
            assert_eq!(set.simple_glyph.get().is_some(), rounded && !extra_glyph);
            assert_eq!(set.glyph.get().is_some(), extra_glyph);
        }
        let mut list = DrawList::new();
        // Overlapping Glyph -> SimpleQuad -> Glyph also verifies glyph bind-group dedup.
        list.push_glyph_run(&[glyph], Color::WHITE);
        list.push_quad(
            Rect::new(4.0, 4.0, 40.0, 32.0),
            Color::from_linear(0.2, 0.3, 0.4, 0.5),
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push_glyph_run(&[glyph], Color::WHITE);

        let mut run = crate::GlyphRunPaint::default();
        run.paint.material_id = Some(renderer.register_glyph_material("managed", crate::GlyphMaterialDesc::new(target,
            "fn fret_glyph_material(input: GlyphMaterialInput) -> vec4f { return input.color * input.coverage; }"
        )).unwrap());
        let mut managed = DrawList::new();
        managed.push_glyph_run(&[glyph], Color::WHITE);
        for mode in [
            fret_render::TextRenderMode::Coverage,
            fret_render::TextRenderMode::Mtsdf,
        ] {
            renderer
                .prepare_with(
                    &mut state,
                    &queue,
                    &managed,
                    target,
                    surface,
                    crate::PrepareConfig::new()
                        .with_fonts(&font_resolver(|_| Some(source)))
                        .with_text_render_mode(mode)
                        .with_glyph_runs([run]),
                )
                .unwrap();
            let pipelines = &renderer.pipelines[&target];
            assert!(
                pipelines.glyph.get().is_none()
                    && pipelines.simple_glyph.get().is_none()
                    && pipelines.distance_glyph.get().is_none()
            );
        }
        let before_prepare = device.get_internal_counters().hal.render_pipelines.read();
        renderer
            .prepare_with_resolver(
                &mut state,
                &queue,
                &list,
                target,
                surface,
                &font_resolver(|_| Some(source)),
            )
            .unwrap();
        let after_prepare = device.get_internal_counters().hal.render_pipelines.read();
        assert_eq!(after_prepare - before_prepare, 2);

        let set = &renderer.pipelines[&target];
        assert!(set.simple_quad.get().is_some());
        assert!(set.simple_glyph.get().is_some());
        assert!(set.glyph.get().is_none());
        assert!(set.quad.get().is_none());
        assert!(set.sprite.get().is_none());
        assert!(set.external.get().is_none());
        assert!(set.distance_glyph.get().is_none());
        assert!(set.paint.iter().all(|slot| slot.get().is_none()));
        assert!(
            renderer.shaders.shaders[super::super::BuiltinShaders::QUAD]
                .get()
                .is_some()
        );
        assert!(
            renderer.shaders.shaders[super::super::BuiltinShaders::SIMPLE_GLYPH]
                .get()
                .is_some()
        );
        assert!(
            renderer.shaders.shaders[super::super::BuiltinShaders::SPRITE]
                .get()
                .is_none()
        );
        assert!(
            renderer.shaders.shaders[super::super::BuiltinShaders::EXTERNAL]
                .get()
                .is_none()
        );

        let output = device
            .create_texture(&wgpu::TextureDescriptor {
                label: None,
                size: wgpu::Extent3d {
                    width: 128,
                    height: 64,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
                texture_binding_view_dimension: None,
            })
            .create_view(&Default::default());
        let mut encoder = device.create_command_encoder(&Default::default());
        let record_stats = {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &output,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            let mut ui = super::super::UiRenderPass::new(&mut pass, [128, 64]);
            renderer.render_screen(&state, &mut ui).unwrap();
            ui.stats()
        };
        let after_record = device.get_internal_counters().hal.render_pipelines.read();
        assert_eq!(
            after_record, after_prepare,
            "record must create 0 pipelines"
        );
        // Two glyph draws separated by a SimpleQuad reuse group 1 via set_texture dedup.
        assert_eq!(record_stats.draw_calls, 3);
        assert_eq!(record_stats.bind_group_updates[1], 1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn custom_material_and_render_slot_never_fold_pure_translations() {
        use fret_render::UiSurface;

        let (adapter, device, queue) = super::super::noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let target = super::super::PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
        renderer
            .pipelines
            .insert(target, super::super::PipelineSet::default());
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: None,
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    "{}\n@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {{ return fret_quad_vertex(v, i, 0.0); }}\n@fragment fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {{ return vec4<f32>(1.0); }}",
                    fret_render::QUAD_SHADER_PRELUDE
                )
                .into(),
            ),
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(renderer.material_layout())],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: None,
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                ..Default::default()
            },
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                compilation_options: Default::default(),
                targets: &[Some(target.color_format().into())],
            }),
            multiview_mask: None,
            cache: None,
        });
        let material = renderer.register_material(
            "@test/no-fold",
            super::super::MaterialDesc::new(target, pipeline)
                .with_shader_clipping(true)
                .with_batching(true),
        );
        let mut state = renderer.create_pass_state();
        let surface = UiSurface::Offscreen {
            width: 128.0,
            height: 128.0,
            scale_factor: 1.0,
        };
        let mut tx = IDENTITY;
        tx[3][0] = 16.0;
        tx[3][1] = 8.0;
        let mut list = DrawList::new();
        list.push_transform(tx);
        list.push_material(Rect::new(4.0, 4.0, 20.0, 20.0), material, &[], 1.0, 4);
        list.push(DrawCmd::RenderSlot {
            id: 42,
            bounds: Rect::new(40.0, 4.0, 20.0, 20.0),
        });
        list.push(DrawCmd::PopTransform);

        let stats = renderer
            .prepare(&mut state, &queue, &list, target, surface)
            .unwrap();
        assert_eq!(stats.custom_materials, 1);
        assert_eq!(state.geometry.transforms.len(), 2);
        assert_eq!(state.geometry.transforms[1], tx);
        assert_eq!(state.geometry.batcher.batches[0].key.transform, 1);
        assert_eq!(state.geometry.batcher.batches[1].key.transform, 1);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn non_translation_and_scroll_ordering_keep_conservative_pad_for_shrunk_viewports() {
        use fret_render::{BatchBreakReason, ClipShape, Corners, QuadPaint, UiSurface};

        let (adapter, device, queue) = super::super::noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let target = super::super::PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
        renderer
            .pipelines
            .insert(target, super::super::PipelineSet::default());
        let mut state = renderer.create_pass_state();
        let surface = UiSurface::Offscreen {
            width: 512.0,
            height: 512.0,
            scale_factor: 1.0,
        };
        // Non-translation 2D affine quad (24px tall -> WGSL projected_max_pad = 6px) separated
        // by 4px from an identity sibling: conservative ordering bounds MUST overlap so replaying
        // into a shrunk 64x64 viewport cannot mis-order overlap or elide clips prematurely.
        let mut scaled = IDENTITY;
        scaled[0][0] = 1.25;
        let rounded = QuadPaint::default().with(|p| p.corners = Corners::all(4.0));
        let mut list = DrawList::new();
        list.push_transform(scaled);
        list.push_quad(
            Rect::new(0.0, 10.0, 100.0, 24.0),
            Color::WHITE,
            Default::default(),
            1.0,
            rounded,
        );
        list.push(DrawCmd::PopTransform);
        list.push_quad(
            Rect::new(0.0, 38.0, 125.0, 24.0),
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        list.push_transform(scaled);
        list.push_quad(
            Rect::new(0.0, 66.0, 100.0, 24.0),
            Color::WHITE,
            Default::default(),
            1.0,
            rounded,
        );
        list.push(DrawCmd::PopTransform);

        let stats = renderer
            .prepare(&mut state, &queue, &list, target, surface)
            .unwrap();
        assert_eq!(stats.quad_instances, 3);
        assert!(
            stats.batch_breaks.count(BatchBreakReason::OverlapOrder) >= 1,
            "conservative ordering must preserve overlap order for shrunk-viewport replay"
        );
        assert_eq!(state.geometry.batcher.permutation, [0, 1, 2]);

        // Scroll-aware moving quad path must apply the same conservative projected_max_pad.
        let mut scroll_list = DrawList::new();
        scroll_list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
            0.0, 0.0, 512.0, 512.0,
        ))));
        // Moving scroll quad (command 1 = PushTransform) with 48px height -> projected_max_pad = 12px.
        scroll_list.push_transform(IDENTITY);
        scroll_list.push_quad(
            Rect::new(0.0, 20.0, 100.0, 48.0),
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        scroll_list.push(DrawCmd::PopTransform);
        // Static quad 4px beyond the overscan region (y = 68 + 258 + 4 = 330) — still within the
        // 12px conservative pad, so paint order [moving, static] is preserved.
        scroll_list.push_quad(
            Rect::new(0.0, 330.0, 100.0, 24.0),
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
        scroll_list.push(DrawCmd::PopClip);
        let scroll_stats = renderer
            .prepare_with(
                &mut state,
                &queue,
                &scroll_list,
                target,
                surface,
                crate::PrepareConfig::new().with_scroll_offsets(&[(1, [0.0, 0.0])]),
            )
            .unwrap();
        assert_eq!(scroll_stats.quad_instances, 2);
        assert_eq!(state.geometry.batcher.permutation, [0, 1]);
        assert_eq!(
            scroll_stats
                .batch_breaks
                .count(BatchBreakReason::OverlapOrder),
            1
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn large_coordinate_1px_pure_translation_survives_snapping_across_fractional_dpi() {
        use fret_render::UiSurface;

        let (adapter, device, queue) = super::super::noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let target = super::super::PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
        renderer
            .pipelines
            .insert(target, super::super::PipelineSet::default());
        let mut state = renderer.create_pass_state();

        for scale in [1.25_f32, 1.5, 1.75] {
            let surface = UiSurface::Offscreen {
                width: 128.0,
                height: 128.0,
                scale_factor: scale,
            };
            let mut list = DrawList::new();
            let mut scroll = IDENTITY;
            scroll[3][1] = -24_000_000.0;
            list.push_transform(scroll);
            list.push_quad(
                Rect::new(4.0, 24_000_000.0, 100.0, 1.0),
                Color::WHITE,
                Default::default(),
                1.0,
                Default::default(),
            );
            list.push(DrawCmd::PopTransform);

            let stats = renderer
                .prepare(&mut state, &queue, &list, target, surface)
                .unwrap();
            assert_eq!(stats.quad_instances, 1, "1px quad dropped at scale={scale}");
            assert_eq!(stats.draw_calls, 1, "scale={scale}");
            assert_eq!(state.geometry.transforms.len(), 1, "scale={scale}");
        }
    }
}
