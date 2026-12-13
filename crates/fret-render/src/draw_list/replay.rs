use std::collections::HashMap;
use std::fmt;

use super::*;

/// Failure to relocate a draw stream into another list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrawListReplayError {
    /// Text glyph IDs belong to a different font scope.
    FontScopeMismatch,
    /// A command references data missing from the source list.
    InvalidReference,
    /// The source has an unmatched clip, transform, or layer command.
    UnbalancedScopes,
    /// The destination cannot store or address the appended payload.
    Capacity,
}

impl fmt::Display for DrawListReplayError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::FontScopeMismatch => "draw lists use different font scopes",
            Self::InvalidReference => "draw command references missing frame data",
            Self::UnbalancedScopes => "draw list scopes are unbalanced",
            Self::Capacity => "draw list side table exhausted during replay",
        })
    }
}

impl std::error::Error for DrawListReplayError {}

use DrawListReplayError::{Capacity, FontScopeMismatch, InvalidReference, UnbalancedScopes};

#[derive(Debug, Clone, Default)]
pub(super) struct IndexedRemap {
    gradients: HashMap<GradientPayloadIndex, GradientPayloadIndex>,
    images: HashMap<BgImagePayloadIndex, BgImagePayloadIndex>,
}

impl DrawList {
    pub(super) fn replay(
        &mut self,
        source: &Self,
        transform: Option<([[f32; 4]; 4], SnapMode)>,
        map_slot: impl FnMut(u32) -> u32,
    ) -> Result<(), DrawListReplayError> {
        if source.font_scope != self.font_scope && !source.glyphs.is_empty() {
            return Err(FontScopeMismatch);
        }
        let revision_base = self.revision_base;
        let paint_cursor = self
            .themed_paint
            .as_ref()
            .map(|paint| (paint.active, paint.payloads.dynamic_cursor()));
        macro_rules! append {
            ($($column:ident),+ $(,)?) => {{
                $(let $column = self.$column.len();)+
                let result = self.replay_commands(source, transform, map_slot);
                if result.is_err() {
                    $(self.$column.truncate($column);)+
                    self.revision_base = revision_base;
                }
                result
            }};
        }
        let result = append!(
            commands,
            glyphs,
            glyph_modulations,
            icons,
            decorations,
            box_shadows,
            gradient_stops,
            color_matrices,
            quad_paint,
            texture_paint,
            clip_polygons,
            material_bytes,
            transforms,
        );
        if let Some(paint) = &mut self.themed_paint {
            paint.replay.gradients.clear();
            paint.replay.images.clear();
            if result.is_err() {
                let (active, cursor) = paint_cursor.unwrap_or_default();
                paint.active = active;
                paint.payloads.restore_dynamic_cursor(cursor);
            }
        }
        result
    }

    fn replay_commands(
        &mut self,
        source: &Self,
        transform: Option<([[f32; 4]; 4], SnapMode)>,
        mut map_slot: impl FnMut(u32) -> u32,
    ) -> Result<(), DrawListReplayError> {
        let glyph_base = u32::try_from(self.glyphs.len()).map_err(|_| Capacity)?;
        let icon_base = u32::try_from(self.icons.len()).map_err(|_| Capacity)?;
        if !source.glyph_modulations.is_empty() {
            self.glyph_modulations
                .resize(self.glyphs.len(), GlyphModulation::IDENTITY);
            self.glyph_modulations
                .extend_from_slice(&source.glyph_modulations);
        } else if !self.glyph_modulations.is_empty() {
            self.glyph_modulations.resize(
                self.glyphs.len() + source.glyphs.len(),
                GlyphModulation::IDENTITY,
            );
        }
        self.glyphs.extend_from_slice(&source.glyphs);
        self.icons.extend_from_slice(&source.icons);
        if let Some((matrix, snap)) = transform {
            let id = self.store_replayed_transform(TransformRecord { matrix, snap })?;
            self.push(DrawCmd::PushTransform(id));
        }
        let [mut clips, mut transforms, mut layers] = [0_usize; 3];
        for command in &source.commands {
            let mut command = command.clone();
            match &mut command {
                DrawCmd::SdfQuad {
                    paint: Some(id), ..
                } => {
                    let mut record = *source
                        .quad_paint
                        .get(id.0.get() as usize - 1)
                        .ok_or(InvalidReference)?;
                    if let Some(decoration) = record.paint.decoration {
                        let view = source.decoration(decoration).ok_or(InvalidReference)?;
                        record.paint.decoration = Some(self.push_decoration_view(view));
                    }
                    if let Some(index) = record.gradient {
                        record.gradient = Some(self.replay_gradient(source, index)?);
                    }
                    *id = QuadPaintId(push_side_record(&mut self.quad_paint, record));
                }
                DrawCmd::Sprite {
                    paint: Some(id), ..
                }
                | DrawCmd::ExternalTexture {
                    paint: Some(id), ..
                } => {
                    let mut record = *source
                        .texture_paint
                        .get(id.0.get() as usize - 1)
                        .ok_or(InvalidReference)?;
                    if let Some(image) = &mut record.bg_image {
                        image.index = self.replay_bg_image(source, image.index)?;
                    }
                    *id = TexturePaintId(push_side_record(&mut self.texture_paint, record));
                }
                DrawCmd::GlyphRun { source: glyphs, .. } => match glyphs {
                    GlyphRunSource::Text { start, count }
                    | GlyphRunSource::PrivateText { start, count } => {
                        let end = start.checked_add(*count).ok_or(InvalidReference)?;
                        if end as usize > source.glyphs.len() {
                            return Err(InvalidReference);
                        }
                        *start = start.checked_add(glyph_base).ok_or(Capacity)?;
                    }
                    GlyphRunSource::Icon { index, .. } => {
                        if *index as usize >= source.icons.len() {
                            return Err(InvalidReference);
                        }
                        *index = index.checked_add(icon_base).ok_or(Capacity)?;
                    }
                },
                DrawCmd::CustomMaterial { payload, .. } => {
                    let bytes = source.material_payload(*payload).ok_or(InvalidReference)?;
                    *payload = self.store_material_payload(bytes).map_err(|_| Capacity)?;
                }
                DrawCmd::PushClip(clip) => {
                    if let ClipShape::Polygon(id) = clip {
                        let polygon = source.clip_polygon(*id).ok_or(InvalidReference)?;
                        *id = ClipPolygonId(push_side_record(
                            &mut self.clip_polygons,
                            polygon.clone(),
                        ));
                    }
                    clips += 1;
                }
                DrawCmd::PushTransform(id) => {
                    let record = *source
                        .transforms
                        .get(id.0 as usize)
                        .ok_or(InvalidReference)?;
                    *id = self.store_replayed_transform(record)?;
                    transforms += 1;
                }
                DrawCmd::PushLayer { color_matrix, .. } => {
                    if let Some(id) = color_matrix {
                        let matrix = *source.color_matrix(*id).ok_or(InvalidReference)?;
                        *id = self.push_color_matrix(matrix);
                    }
                    layers += 1;
                }
                DrawCmd::PopClip => clips = clips.checked_sub(1).ok_or(UnbalancedScopes)?,
                DrawCmd::PopTransform => {
                    transforms = transforms.checked_sub(1).ok_or(UnbalancedScopes)?;
                }
                DrawCmd::PopLayer => layers = layers.checked_sub(1).ok_or(UnbalancedScopes)?,
                DrawCmd::RenderSlot { id, .. } => *id = map_slot(*id),
                DrawCmd::SdfQuad { paint: None, .. }
                | DrawCmd::Sprite { paint: None, .. }
                | DrawCmd::ExternalTexture { paint: None, .. }
                | DrawCmd::BackdropBlur { .. } => {}
            }
            self.push(command);
        }
        if [clips, transforms, layers] != [0; 3] {
            return Err(UnbalancedScopes);
        }
        if transform.is_some() {
            self.push(DrawCmd::PopTransform);
        }
        Ok(())
    }

    fn store_replayed_transform(
        &mut self,
        record: TransformRecord,
    ) -> Result<TransformId, DrawListReplayError> {
        let index = u32::try_from(self.transforms.len()).map_err(|_| Capacity)?;
        self.transforms.push(record);
        Ok(TransformId(index))
    }

    fn replay_gradient(
        &mut self,
        source: &Self,
        index: GradientPayloadIndex,
    ) -> Result<GradientPayloadIndex, DrawListReplayError> {
        let paint = self.themed_paint.get_or_insert_with(Box::default);
        if let Some(&mapped) = paint.replay.gradients.get(&index) {
            return Ok(mapped);
        }
        let row = source
            .paint_payloads()
            .and_then(|rows| rows.gradient(index))
            .ok_or(InvalidReference)?;
        let mapped = paint.payloads.push_dynamic_gradient(*row).ok_or(Capacity)?;
        paint.active = true;
        paint.replay.gradients.insert(index, mapped);
        Ok(mapped)
    }

    fn replay_bg_image(
        &mut self,
        source: &Self,
        index: BgImagePayloadIndex,
    ) -> Result<BgImagePayloadIndex, DrawListReplayError> {
        let paint = self.themed_paint.get_or_insert_with(Box::default);
        if let Some(&mapped) = paint.replay.images.get(&index) {
            return Ok(mapped);
        }
        let row = source
            .paint_payloads()
            .and_then(|rows| rows.bg_image(index))
            .ok_or(InvalidReference)?;
        let mapped = paint.payloads.push_dynamic_bg_image(*row).ok_or(Capacity)?;
        paint.active = true;
        paint.replay.images.insert(index, mapped);
        Ok(mapped)
    }
}
