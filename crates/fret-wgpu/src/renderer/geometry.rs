//! Extract drawable instances, bounds, and batching barriers from a draw list.

use std::sync::PoisonError;

use fret_render::{
    Color, DrawCmd, DrawList, FontSource, GlyphRunSource, GradientPayloadIndex, Icon,
    PositionedGlyph, QuadPaintId, Rect, TextureId, UvRect,
};

use super::instances::{
    GlyphInstance, ImageInstance, MaterialInstance, QuadInstance, unit_opacity,
};
use super::layers::PixelRegion;
use super::snap::{
    glyph_distance, glyph_raster, material_scissor, screen_snap, visible_projected_bounds,
};
use super::{
    BackdropDraw, BatchKey, Bounds, ClipState, FrameStats, Geometry, GpuAdmissionResource,
    IDENTITY, LayerState, Matrix, Pipeline, PreparedPass, PreparedTexture, RenderError,
    RenderSlotEntry, ResourceRevisions, WgpuUiRenderer, affine_xy, mul, pixel_area, quad_style,
    transformed_bounds,
};

pub(super) type GlyphCollection<'a> = (
    &'a mut Vec<GlyphPagePin>,
    Option<&'a mut super::admission::SandboxPass>,
    &'a mut GlyphInkCache,
);
use crate::TextureSamplerDesc;
use crate::atlas::{AtlasRasterSource, GlyphAtlas, GlyphAtlasBudget, GlyphInkCache, GlyphPagePin};

pub(super) fn quad_pipeline(effects: [f32; 4], gradient: Option<GradientPayloadIndex>) -> Pipeline {
    if gradient.is_some() {
        return Pipeline::GradientQuad;
    }
    // Use the flag from the same packing routine that sets it on plain quads.
    let simple = quad_style::plain_quad_style(1.0)[1].to_bits();
    if effects[1].to_bits() & simple != 0 {
        Pipeline::SimpleQuad
    } else {
        Pipeline::Quad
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
    key.pipeline == Pipeline::SimpleQuad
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

impl WgpuUiRenderer {
    pub(super) fn collect<'a>(
        &mut self,
        geometry: &mut Geometry,
        list: &DrawList,
        (pass, previous_layers): (&mut PreparedPass, Option<&LayerState>),
        revisions: &mut ResourceRevisions,
        fonts: &impl Fn(u32) -> Option<FontSource<'a>>,
        mut glyph_collection: Option<GlyphCollection<'_>>,
    ) -> Result<FrameStats, RenderError> {
        let (width, height) = pass.signature.logical_size;
        let scale = pass.signature.scale;
        let limits = pass.signature.admission;
        if !list.icons().is_empty()
            && let Some((_, sandbox, ink)) = &mut glyph_collection
        {
            let atlas = sandbox
                .as_ref()
                .map_or(&self.atlas, |sandbox| &sandbox.public);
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
        if list.debug_labels_enabled() {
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
        let mut transform = 0;
        let surface_clip = ClipState::new(surface_bounds);
        let mut clip = surface_clip;
        let world_space = pass.signature.world_space;
        let mut host_clip = surface_clip;
        let depthless = pass.signature.target.depth_format().is_none();
        let screen_scale = (!world_space).then_some(scale);
        let scope_raster = |matrix| {
            let mut raster = glyph_raster(scale, matrix, world_space);
            raster.offset =
                std::array::from_fn(|axis| raster.offset[axis] + list.pixel_origin()[axis]);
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
        let mut glyph_position = 0;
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
                        bounds = snap.rect(bounds);
                        border_width = snap.border(border_width);
                    }
                    let projected = transform != 0 || pass.signature.world_space;
                    if !projected && paint.is_none() && border_width == Default::default() {
                        let effects = quad_style::plain_quad_style(opacity);
                        let mut key = BatchKey::quad(Pipeline::SimpleQuad, transform);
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
                                .clipped_bounds(Bounds::from_rect(bounds), clip, transform)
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
                            indexed_gradient: gradient.is_some(),
                            corner_smoothing: paint.corner_smoothing,
                            pattern: resolved.pattern,
                        },
                    );
                    let mut key = BatchKey::quad(quad_pipeline(style.effects, gradient), transform);
                    key.opaque_cover =
                        opaque_quad_cover(key, fill, style.effects[2], clip, depthless);
                    let cull_clip = if style.has_ring() { host_clip } else { clip };
                    let matrix = geometry.transforms[transform];
                    let projective_pad = if affine_xy(matrix) { 0.0 } else { 1.5 / scale };
                    if let Some(visible) =
                        style
                            .padded_bounds(bounds, scale, &matrix)
                            .and_then(|visual| {
                                geometry.clipped_bounds_with_pad(
                                    visual,
                                    cull_clip,
                                    transform,
                                    projective_pad,
                                )
                            })
                    {
                        let ordering = projected.then(|| {
                            // The camera can widen the AA fringe. Bound the full expansion
                            // allowed by pad_projected_vertex in sdf_quad.wgsl.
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
                                .clipped_bounds(padded, cull_clip, transform)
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
                        if let Some(snap) = snap {
                            bounds = snap.rect(bounds);
                        }
                        let clip = geometry.texture_clip(
                            clip,
                            fret_render::ClipBox::new(bounds, corners),
                            transform,
                            screen_scale,
                            limits.max_clip_paths,
                        )?;
                        if let Some(visible) =
                            geometry.clipped_bounds(Bounds::from_rect(bounds), clip, transform)
                        {
                            let physical_radius = f64::from(radius) * f64::from(scale);
                            GpuAdmissionResource::BlurRadius
                                .check(physical_radius.ceil() as u64, limits.max_blur_radius)?;
                            let mut draw = BackdropDraw::new(visible, radius, scale, saturation);
                            draw.scope = geometry.layers.scope();
                            let key = BatchKey::quad(
                                Pipeline::Backdrop(geometry.backdrops.len() as u32),
                                transform,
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
                    if let Some(snap) = snap {
                        bounds = snap.rect(bounds);
                    }
                    let sprite = matches!(cmd, DrawCmd::Sprite { .. });
                    let resolved = list
                        .resolve_cmd(cmd)
                        .ok_or(RenderError::InvalidDrawPayload)?;
                    let background = resolved.background.map(|(image, _)| image);
                    let mut flags = self.texture_flags(texture, revisions)?;
                    if sprite && background.is_none() {
                        flags |= (resolved.fit as u32) << 3;
                    }
                    let paint = resolved.texture;
                    flags |=
                        u32::from(paint.sampling == fret_render::TextureSampling::Nearest) << 11;
                    let clip = geometry.texture_clip(
                        clip,
                        fret_render::ClipBox::new(bounds, paint.corners)
                            .with_corner_smoothing(paint.corner_smoothing),
                        transform,
                        screen_scale,
                        limits.max_clip_paths,
                    )?;
                    let pipeline = if background.is_some() {
                        Pipeline::BgImage(texture.0)
                    } else if sprite {
                        Pipeline::Sprite(texture.0)
                    } else {
                        Pipeline::External(texture.0)
                    };
                    let pad = geometry.texture_aa_padding(paint.corners, transform, screen_scale);
                    if pad != 0.0 {
                        flags |= ImageInstance::EXPAND_AFFINE_EDGE;
                    }
                    let pushed = geometry.push_with_pad(
                        BatchKey::quad(pipeline, transform),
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
                    tint_color_glyphs,
                    gradient,
                } => {
                    let raw_source = source;
                    let source = resolve_glyph_run(list, source)?;
                    let gradient = gradient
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
                    let Some((pins, sandbox, ink)) = glyph_collection.as_mut() else {
                        // A glyph might overhang its pen. Its visible bounds cannot
                        // exceed the current clip, regardless of the font resolver.
                        if geometry.layers.scope() != 0 {
                            geometry.emit_pending_layer_composites();
                            geometry.layers.include(clip.rect);
                        }
                        continue;
                    };
                    pass.consulted_atlas = true;
                    let private = matches!(source, GlyphSource::Text(_, true));
                    let base_color = color.to_array();
                    let gradient = gradient.filter(|(gradient, bounds)| {
                        !gradient.stops().is_empty()
                            && bounds.width > 0.0
                            && bounds.height > 0.0
                            && [bounds.x, bounds.y, bounds.width, bounds.height]
                                .into_iter()
                                .all(f32::is_finite)
                    });
                    let mut gradient_handles = [None; 2];
                    let clipped_bounds = |geometry: &Geometry, bounds| {
                        geometry.clipped_bounds(Bounds::from_rect(bounds), clip, transform)
                    };
                    let mut emit = |geometry: &mut Geometry,
                                    tile: Option<crate::atlas::Tile>,
                                    clipped: Option<Bounds>,
                                    glyph_color: [f32; 4]| {
                        if let (Some(tile), Some(clipped)) = (tile, clipped) {
                            use fret_render::glyph::{GlyphMaskKind, GlyphMaskMeta};
                            let mask = if tint_color_glyphs
                                && tile.mask.kind() == GlyphMaskKind::ColorBitmap
                            {
                                GlyphMaskMeta::new(GlyphMaskKind::ColorTintMask, 0, false)
                            } else {
                                tile.mask
                            };
                            let pipeline = if private {
                                Pipeline::PrivateGlyph(tile.page)
                            } else {
                                Pipeline::Glyph(tile.page)
                            };
                            geometry.push_visible(
                                BatchKey::quad(pipeline, transform),
                                clip,
                                clipped,
                                None,
                                |geometry, glyph_clip| {
                                    let mut flags = mask.bits() | (tile.array_layer << 16);
                                    let mut handle = glyph_clip;
                                    if let Some((gradient, bounds)) = gradient
                                        && mask.kind() != GlyphMaskKind::ColorBitmap
                                    {
                                        // A run has at most one clip chain and an unclipped fast path.
                                        let index = usize::from(glyph_clip != 0);
                                        handle =
                                            *gradient_handles[index].get_or_insert_with(|| {
                                                geometry.instances.write_extra(|words| {
                                                    let header = words.len();
                                                    words.push([glyph_clip, 0, 0, 0]);
                                                    words.push(bytemuck::cast(bounds));
                                                    words[header][1] =
                                                        quad_style::write_gradient(words, gradient);
                                                })
                                            });
                                        flags |= GlyphInstance::GRADIENT_FLAG;
                                    }
                                    GlyphInstance {
                                        bounds: tile.bounds,
                                        color: glyph_color,
                                        meta: [handle, tile.texels[0], tile.texels[1], flags],
                                    }
                                },
                            );
                            stats.glyph_instances += 1;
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
                                    (&mut sandbox.public, &mut sandbox.private, true)
                                } else {
                                    (&mut self.atlas, &mut self.private_atlas, false)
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
                                        );
                                        atlas.set_budget(GlyphAtlasBudget {
                                            max_pages: if restricted { 1 } else { 4 },
                                            max_bytes: if restricted {
                                                256 * 1024
                                            } else {
                                                4 * 1024 * 1024
                                            },
                                        });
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
                                public_atlas.max_evictions = eviction_limit;
                                public_atlas
                            };
                            let modulations = list.glyph_modulations(raw_source);
                            let modulate_fill = stroke_width == 0.0 && !tint_color_glyphs;
                            let ink = if private {
                                &mut ink.private
                            } else {
                                &mut ink.public
                            };
                            ink.note_run(glyphs.len());
                            for (index, &glyph) in glyphs.iter().enumerate() {
                                let glyph_color = modulations
                                    .and_then(|slice| slice.get(index))
                                    .map_or(color, |sample| sample.apply(color, modulate_fill));
                                if unit_opacity(glyph_color.a) == 0.0 {
                                    continue;
                                }
                                geometry.check_sandbox_flux(pass)?;
                                let glyph = fret_render::PositionedGlyph {
                                    x: glyph.x + offset[0],
                                    y: glyph.y + offset[1],
                                    ..glyph
                                };
                                let mut clipped = None;
                                ink.position = Some(run_start + index);
                                let tile = atlas.tile(
                                    &self.device,
                                    (font_scope, glyph, stroke_width),
                                    (raster, distance, snap_mode),
                                    fonts,
                                    (pins, ink),
                                    |bounds| {
                                        clipped = clipped_bounds(geometry, bounds);
                                        clipped.is_some()
                                    },
                                )?;
                                emit(geometry, tile, clipped, glyph_color.to_array());
                            }
                        }
                        GlyphSource::Icon(icon, bounds) => {
                            let icon_bounds = raster.icon_bounds(icon.fit_rect(bounds), snap);
                            let mut clipped = None;
                            let eviction_limit = pass
                                .signature
                                .admission
                                .glyph_evictions(pass.signature.sandbox);
                            let atlas = match sandbox {
                                Some(sandbox) => &mut sandbox.public,
                                None => &mut self.atlas,
                            };
                            atlas.max_evictions = eviction_limit;
                            let tile = atlas.icon_tile(
                                &self.device,
                                icon,
                                icon_bounds,
                                (pins, &mut ink.icons),
                                |bounds| {
                                    clipped = clipped_bounds(geometry, bounds);
                                    clipped.is_some()
                                },
                            )?;
                            emit(geometry, tile, clipped, base_color);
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
                    let target =
                        self.batch_target(pass.signature.target, geometry.layers.scope())?;
                    let registered = self
                        .materials
                        .get(&(material, target))
                        .ok_or(RenderError::MissingMaterial(material))?;
                    revisions
                        .materials
                        .insert((material, target, registered.revision));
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
                            missing as u32 + 1,
                        ));
                    }
                    if !registered.shader_clipped && pass.signature.world_space {
                        return Err(RenderError::WorldMaterialRequiresShaderClip(material));
                    }
                    if vertex_count == 0 {
                        continue;
                    }
                    let root_extent = (geometry.layers.scope() == 0).then_some(pass.pixel_extent);
                    let scissor = if registered.shader_clipped {
                        if registered.enforce_rect_scissor
                            && geometry.world_bounds.is_none()
                            && clip.shaped_chain == 0
                            && clip.chain != 0
                        {
                            let Some(scissor) = material_scissor(clip.rect, scale, root_extent)
                            else {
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
                        let Some(scissor) = material_scissor(clip.rect, scale, root_extent) else {
                            continue;
                        };
                        Some(scissor)
                    };
                    let data = list
                        .material_payload(payload)
                        .ok_or(RenderError::InvalidDrawPayload)?;
                    let mut bytes = [0; 64];
                    bytes[..data.len()].copy_from_slice(data);
                    let key = BatchKey {
                        scissor,
                        vertex_count,
                        barrier: vertex_count != 4 || !registered.batchable,
                        ..BatchKey::quad(Pipeline::Custom(material.0), transform)
                    };
                    stats.custom_materials +=
                        u32::from(
                            geometry.push(key, bounds, clip, |_, clip| MaterialInstance {
                                bounds,
                                payload: bytemuck::cast(bytes),
                                clip,
                                payload_len: data.len() as u32,
                                opacity: unit_opacity(opacity),
                                reserved: 0,
                            }),
                        );
                }
                DrawCmd::PushClip(shape) => {
                    geometry.clips.push((clip, host_clip));
                    if !hidden {
                        let contour = list
                            .resolve_clip(shape, snap)
                            .ok_or(RenderError::InvalidDrawPayload)?;
                        clip = geometry.clip_shape(
                            clip,
                            contour,
                            transform,
                            screen_scale,
                            limits.max_clip_paths,
                        )?;
                        if contour.hard {
                            host_clip = geometry.clip_shape(
                                host_clip,
                                contour,
                                transform,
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
                    geometry.transform_stack.push((transform, snap_mode));
                    if !hidden {
                        let world = if *local == IDENTITY {
                            geometry.transforms[transform]
                        } else {
                            let world = mul(geometry.transforms[transform], *local);
                            transform = geometry.intern_transform(world);
                            world
                        };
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
                    (transform, snap_mode) = geometry
                        .transform_stack
                        .pop()
                        .ok_or(RenderError::UnbalancedDrawList)?;
                    if !hidden {
                        let world = geometry.transforms[transform];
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
        geometry.finalize_layers(
            scale,
            pass.pixel_extent,
            pass.max_texture_dimension,
            previous_layers,
        )?;
        stats.set_draw_coverage(pass.pixel_extent, geometry.shaded_pixels);
        Ok(stats)
    }

    fn texture_flags(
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
        self.batcher.push(
            BatchKey::quad(Pipeline::RenderSlot(index), transform),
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
            if clip.min[0] <= local.min[0]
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
    fn push_with_pad<T: bytemuck::Pod>(
        &mut self,
        key: BatchKey,
        (bounds, pad): (Rect, f32),
        clip: ClipState,
        make: impl FnOnce(&mut Self, u32) -> T,
    ) -> bool {
        if bounds.width <= 0.0
            || bounds.height <= 0.0
            || ![bounds.x, bounds.y, bounds.width, bounds.height]
                .into_iter()
                .all(f32::is_finite)
        {
            return false;
        }
        let local = Bounds::from_rect(bounds);
        let Some(visible) = self.clipped_bounds_with_pad(local, clip, key.transform, pad) else {
            return false;
        };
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
        if !matches!(key.pipeline, Pipeline::Backdrop(_))
            && let Some(pixels) =
                PixelRegion::crop(visible, self.sandbox_scale, self.shading_extent)
        {
            self.shaded_pixels = self.shaded_pixels.saturating_add(pixel_area(pixels.size));
        }
        if let Some(flux) = &mut self.sandbox_flux {
            let bounds = self.world_bounds.unwrap_or(visible);
            let scale = f64::from(self.sandbox_scale);
            let [x, y] = bounds
                .min
                .map(|edge| (f64::from(edge) * scale).floor() as i32);
            let [right, bottom] = bounds
                .max
                .map(|edge| (f64::from(edge) * scale).ceil() as i32);
            let [width, height] = [
                right.saturating_sub(x).max(0),
                bottom.saturating_sub(y).max(0),
            ];
            // The restricted root pass enforces the prepared projection and viewport.
            // Unpadded identity image and glyph vertices are already inside
            // the outward-rounded rectangle (and clipped by the root viewport).
            // Keep charging the same flux, including for the unclipped fast path.
            let exact_rect = self.sandbox_exact_screen
                && self.layers.scope() == 0
                && key.transform == 0
                && clip.chain == 0
                && matches!(
                    key.pipeline,
                    Pipeline::Glyph(_)
                        | Pipeline::PrivateGlyph(_)
                        | Pipeline::Sprite(_)
                        | Pipeline::External(_)
                        | Pipeline::BgImage(_)
                );
            if self.world_bounds.is_none() && !exact_rect {
                key.scissor = Some([x, y, width, height]);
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
        if let Some(ordering) = ordering {
            self.batcher
                .push_with_visible_bounds(key, ordering, visible);
        } else {
            self.batcher.push(key, visible);
        }
        let clip = if matches!(key.pipeline, Pipeline::Custom(_)) {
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

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn whole_prepare_hit_keeps_a_recently_used_page_ahead_of_a_colder_page() {
        use fret_render::UiSurface;

        let (adapter, device, queue) = super::super::noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let target = super::super::PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
        renderer
            .pipelines
            .insert(target, renderer.shaders.pipelines(&device, target));
        renderer.atlas.max_page_extent = 32;
        renderer.set_glyph_atlas_budget(GlyphAtlasBudget {
            max_pages: 2,
            max_bytes: 2 * 32 * 32,
        });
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
            .insert(target, renderer.shaders.pipelines(&device, target));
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
                .map(|batch| batch.key.pipeline)
                .collect::<Vec<_>>(),
            [Pipeline::SimpleQuad, Pipeline::Quad, Pipeline::SimpleQuad]
        );
    }

    use bytemuck::Zeroable;

    #[test]
    fn scissored_materials_use_unclipped_overlap_and_keep_clipped_trace_bounds() {
        let mut geometry = Geometry::default();
        geometry.transforms.push(IDENTITY);
        let viewport = ClipState::new(Bounds::from_rect(Rect::new(0.0, 0.0, 64.0, 64.0)));
        let quad = BatchKey::quad(Pipeline::SimpleQuad, 0);
        let unrelated = Rect::new(48.0, 0.0, 8.0, 8.0);
        assert!(geometry.push(quad, unrelated, viewport, |_, _| QuadInstance::zeroed()));

        let clips = [
            Rect::new(32.0, 0.0, 8.0, 8.0),
            Rect::new(32.0, 0.0, 16.0, 8.0),
        ];
        for clip in clips {
            let clip = ClipState::new(Bounds::from_rect(clip));
            let key = BatchKey {
                scissor: material_scissor(clip.rect, 1.0, Some([64; 2])),
                ..BatchKey::quad(Pipeline::Custom(0), 0)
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
            .insert(target, renderer.shaders.pipelines(&device, target));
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

        let stats = renderer
            .prepare(&mut state, &queue, &commands(shift), target, surface)
            .unwrap();
        assert_eq!((stats.quad_instances, stats.draw_calls), (4, 2));
        assert_eq!(state.geometry.batcher.permutation, [0, 2, 1, 3]);

        shift[3][2] = 1.0;
        let stats = renderer
            .prepare(&mut state, &queue, &commands(shift), target, surface)
            .unwrap();
        assert_eq!((stats.quad_instances, stats.draw_calls), (4, 4));
        assert_eq!(state.geometry.batcher.permutation, [0, 1, 2, 3]);
    }

    #[test]
    fn w2a_slot_splits_nonoverlapping_reorder_segments_without_an_instance() {
        let mut geometry = Geometry::default();
        geometry.transforms.push(IDENTITY);
        let extent = Bounds::from_rect(Rect::new(0.0, 0.0, 128.0, 128.0));
        let clip = ClipState::new(extent);
        let quad = BatchKey::quad(Pipeline::Quad, 0);
        let sprite = BatchKey::quad(Pipeline::Sprite(4), 0);
        let first = Rect::new(0.0, 0.0, 16.0, 16.0);
        let slot = Rect::new(32.0, 0.0, 16.0, 16.0);
        let last = Rect::new(64.0, 0.0, 16.0, 16.0);
        assert!(geometry.push(quad, first, clip, |_, _| QuadInstance::zeroed()));
        assert!(geometry.push(sprite, first, clip, |_, _| ImageInstance::zeroed()));
        geometry.push_render_slot(9, slot, clip, 0).unwrap();
        assert!(geometry.push(quad, last, clip, |_, _| QuadInstance::zeroed()));
        geometry.batcher.finish();

        let batches = &geometry.batcher.batches;
        let pipelines: Vec<_> = batches.iter().map(|batch| batch.key.pipeline).collect();
        assert_eq!(
            pipelines,
            [
                Pipeline::Quad,
                Pipeline::Sprite(4),
                Pipeline::RenderSlot(0),
                Pipeline::Quad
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
}
