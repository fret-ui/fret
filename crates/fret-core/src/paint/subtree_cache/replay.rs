use super::super::{PaintContext, PaintDamage, PaintKey};
use std::ops::Range;

use fret_render::{
    BgImagePayloadIndex, ClipShape, DrawCmd, DrawList, GlyphModulation, GlyphRunSource,
    GpuBgImagePayload, GpuGradientPayload, GradientPayloadIndex, PaintPayloadBuffer,
};
use rustc_hash::FxHashMap;

use super::{InheritedPaint, PaintNode, SubtreeMissReason};
use crate::{NodeId, UiTree};

const MAX_RECYCLED_ENTRIES: usize = 16;

#[derive(Debug, Default)]
pub(in super::super) struct RichCache {
    pub(super) reused_nodes: usize,
    pub(super) sizes: FxHashMap<NodeId, usize>,
    entries: FxHashMap<NodeId, Entry>,
    recycled: Vec<Entry>,
    bindings: Vec<ThemeBinding>,
    resolved: Vec<ThemeBinding>,
}

#[derive(Debug, Default)]
struct Entry {
    stamp: Option<Stamp>,
    tracking_damage: bool,
    list: DrawList,
    marks: Vec<(usize, PaintKey)>,
    bindings: Vec<ThemeBinding>,
}

impl Entry {
    fn clear(&mut self) {
        self.stamp = None;
        self.list.clear();
        self.marks.clear();
        self.bindings.clear();
    }
}

#[derive(Debug, Clone, Copy)]
pub(in super::super) struct Stamp {
    pub(in super::super) revision: u64,
    pub(in super::super) inherited: InheritedPaint,
}

type Slots = (Option<GradientPayloadIndex>, Option<BgImagePayloadIndex>);

#[derive(Debug, Clone, Copy)]
struct ThemeBinding {
    command: usize,
    node: NodeId,
    slots: Slots,
}

#[derive(Debug)]
pub(in super::super) struct Capture {
    pub(in super::super) end: usize,
    pub(in super::super) scope_depth: usize,
    node: NodeId,
    command: usize,
    glyph: usize,
    mark: Option<usize>,
    admitted: bool,
    reason: SubtreeMissReason,
    stamp: Stamp,
}

impl Capture {
    pub(in super::super) fn disable(&mut self) {
        self.admitted = false;
    }
}

impl RichCache {
    /// Order changes invalidate content, not the storage associated with surviving roots.
    pub(super) fn invalidate(&mut self) {
        for entry in self.entries.values_mut() {
            entry.stamp = None;
        }
    }

    pub(super) fn recycle_invalid(&mut self) {
        for (_, entry) in self.entries.extract_if(|_, entry| entry.stamp.is_none()) {
            recycle(&mut self.recycled, entry);
        }
    }

    pub(in super::super) fn try_replay(
        &mut self,
        tree: &UiTree,
        node: PaintNode,
        parent: PaintContext,
        initial: SubtreeMissReason,
        out: &mut DrawList,
        damage: Option<&mut PaintDamage>,
    ) -> Result<(), SubtreeMissReason> {
        let entry = self.entries.get(&node.id).ok_or(initial)?;
        let previous = entry.stamp.ok_or(initial)?;
        if entry.tracking_damage != damage.is_some() {
            return Err(SubtreeMissReason::FirstExtraction);
        }
        let inherited =
            InheritedPaint::new(tree, node, parent).ok_or(SubtreeMissReason::UnsupportedFeature)?;
        if inherited != previous.inherited {
            return Err(SubtreeMissReason::DirtyLayout);
        }
        if tree.subtree_paint_revision(node.id) != previous.revision {
            return Err(SubtreeMissReason::DirtyPaint);
        }
        self.resolved.clear();
        for &binding in &entry.bindings {
            let slots = tree.resolve_themed_background(
                binding.node,
                tree.themed_background(binding.node),
                out,
            );
            if !same_rows(&entry.list, binding.slots, out, slots) {
                return Err(SubtreeMissReason::DirtyPaint);
            }
            self.resolved.push(ThemeBinding { slots, ..binding });
        }
        let command = out.commands().len();
        let copied = Replay::new(&entry.list, 0..entry.list.glyphs().len(), out).commands(
            entry.list.commands(),
            &self.resolved,
            out,
        );
        debug_assert!(
            copied,
            "a resident paint slice must contain only admitted commands"
        );
        if let Some(damage) = damage {
            for &(end, key) in &entry.marks {
                damage.mark_at(key, command + end);
            }
        }
        self.reused_nodes += self
            .sizes
            .get(&node.id)
            .copied()
            .unwrap_or(1)
            .saturating_sub(1);
        Ok(())
    }

    pub(in super::super) fn discard(&mut self, node: NodeId) {
        if let Some(entry) = self.entries.remove(&node) {
            recycle(&mut self.recycled, entry);
        }
    }

    pub(in super::super) fn capture(
        &mut self,
        node: PaintNode,
        scope_depth: usize,
        out: &DrawList,
        damage: Option<&PaintDamage>,
        reason: SubtreeMissReason,
        stamp: Stamp,
    ) -> Capture {
        self.bindings.clear();
        Capture {
            node: node.id,
            end: node.end,
            scope_depth,
            command: out.commands().len(),
            glyph: out.glyphs().len(),
            mark: damage.map(PaintDamage::mark_count),
            admitted: true,
            reason,
            stamp,
        }
    }

    pub(in super::super) fn bind_theme(&mut self, node: NodeId, command: usize, slots: Slots) {
        self.bindings.push(ThemeBinding {
            node,
            command,
            slots,
        });
    }

    pub(in super::super) fn finish(
        &mut self,
        capture: Capture,
        out: &DrawList,
        damage: Option<&PaintDamage>,
    ) -> SubtreeMissReason {
        let commands = &out.commands()[capture.command..];
        let glyphs = capture.glyph..out.glyphs().len();
        if !capture.admitted
            || commands.len() > 4_096
            || glyphs.len() > 4_096
            || (self.entries.len() >= super::MAX_SURFACE_NODES / super::MIN_NODES
                && !self.entries.contains_key(&capture.node))
        {
            self.discard(capture.node);
            return SubtreeMissReason::UnsupportedFeature;
        }
        let entry = self
            .entries
            .entry(capture.node)
            .or_insert_with(|| self.recycled.pop().unwrap_or_default());
        entry.clear();
        for binding in &self.bindings {
            let (gradient, image) = binding.slots;
            let slots = (
                gradient
                    .and_then(|index| out.paint_payloads()?.gradient(index).copied())
                    .and_then(|row| entry.list.paint_payloads_mut().push_dynamic_gradient(row)),
                image
                    .and_then(|index| out.paint_payloads()?.bg_image(index).copied())
                    .and_then(|row| entry.list.paint_payloads_mut().push_dynamic_bg_image(row)),
            );
            if !same_rows(out, binding.slots, &entry.list, slots) {
                return SubtreeMissReason::UnsupportedFeature;
            }
            entry.bindings.push(ThemeBinding {
                command: binding.command - capture.command,
                slots,
                ..*binding
            });
        }
        if !Replay::new(out, glyphs, &mut entry.list).commands(
            commands,
            &entry.bindings,
            &mut entry.list,
        ) {
            return SubtreeMissReason::UnsupportedFeature;
        }
        if let Some((damage, mark)) = damage.zip(capture.mark) {
            entry.marks.extend(
                damage
                    .marks_from(mark)
                    .iter()
                    .map(|&(end, key)| (end - capture.command, key)),
            );
        }
        entry.tracking_damage = capture.mark.is_some();
        entry.stamp = Some(capture.stamp);
        capture.reason
    }
}

fn recycle(pool: &mut Vec<Entry>, mut entry: Entry) {
    if pool.len() < MAX_RECYCLED_ENTRIES {
        entry.clear();
        pool.push(entry);
    }
}

fn same_rows(left: &DrawList, old: Slots, right: &DrawList, new: Slots) -> bool {
    let left = left.paint_payloads();
    let right = right.paint_payloads();
    same_row::<GpuGradientPayload>(
        left.map(PaintPayloadBuffer::gradient_ssbo_bytes),
        old.0.map(|index| index.index()),
        right.map(PaintPayloadBuffer::gradient_ssbo_bytes),
        new.0.map(|index| index.index()),
    ) && same_row::<GpuBgImagePayload>(
        left.map(PaintPayloadBuffer::bg_image_ssbo_bytes),
        old.1.map(|index| index.index()),
        right.map(PaintPayloadBuffer::bg_image_ssbo_bytes),
        new.1.map(|index| index.index()),
    )
}

fn same_row<Row>(
    old_bytes: Option<&[u8]>,
    old: Option<u32>,
    new_bytes: Option<&[u8]>,
    new: Option<u32>,
) -> bool {
    match (old, new) {
        (None, None) => true,
        (Some(old), Some(new)) => old_bytes
            .and_then(|bytes| bytes.chunks_exact(size_of::<Row>()).nth(old as usize))
            .zip(new_bytes.and_then(|bytes| bytes.chunks_exact(size_of::<Row>()).nth(new as usize)))
            .is_some_and(|(left, right)| left == right),
        _ => false,
    }
}

struct Replay<'a> {
    source: &'a DrawList,
    glyph_base: u32,
    glyph_destination: u32,
}

impl<'a> Replay<'a> {
    fn new(source: &'a DrawList, glyphs: Range<usize>, out: &mut DrawList) -> Self {
        let glyph_base = glyphs.start as u32;
        let glyph_destination = out.glyphs().len() as u32;
        if !glyphs.is_empty() {
            let count = glyphs.len() as u32;
            let glyphs = &source.glyphs()[glyphs];
            let mods = source.glyph_modulations(GlyphRunSource::Text {
                start: glyph_base,
                count,
            });
            if let Some(mods) =
                mods.filter(|mods| mods.iter().any(|&scale| scale != GlyphModulation::IDENTITY))
            {
                out.append_modulated_glyphs_at(glyphs, [0.0; 2], |index| ([0.0; 2], mods[index]));
            } else {
                out.append_glyphs_at(glyphs, [0.0; 2]);
            }
            out.glyphs_mut()[glyph_destination as usize..].copy_from_slice(glyphs);
        }
        Self {
            source,
            glyph_base,
            glyph_destination,
        }
    }

    fn commands(
        &self,
        commands: &[DrawCmd],
        bindings: &[ThemeBinding],
        out: &mut DrawList,
    ) -> bool {
        let source = self.source;
        let mut bindings = bindings.iter().peekable();
        let mut slots = Slots::default();
        for (index, cmd) in commands.iter().enumerate() {
            while let Some(binding) = bindings.next_if(|binding| binding.command == index) {
                slots = binding.slots;
            }
            match *cmd {
                DrawCmd::SdfQuad {
                    bounds,
                    fill,
                    border_width,
                    paint: Some(id),
                    opacity,
                } => {
                    let pattern = source.quad_pattern(id).unwrap_or_default();
                    if !pattern.is_solid() {
                        out.push_underline_quad(bounds, fill, opacity, pattern);
                    } else {
                        let mut paint = source.quad_paint(id).copied().unwrap_or_default();
                        paint.decoration = paint
                            .decoration
                            .and_then(|id| source.decoration(id))
                            .map(|view| out.push_decoration_view(view));
                        if let Some(gradient) = source.quad_gradient(id).and(slots.0) {
                            out.push_gradient_quad(bounds, gradient, border_width, opacity, paint);
                        } else {
                            out.push_quad(bounds, fill, border_width, opacity, paint);
                        }
                    }
                }
                DrawCmd::Sprite {
                    bounds,
                    texture,
                    uv,
                    tint,
                    paint: Some(id),
                } => {
                    let paint = source.texture_paint(id).copied().unwrap_or_default();
                    let fit = source.texture_fit(id).unwrap_or_default();
                    if let Some((image, index)) = source.texture_bg_image(id).zip(slots.1) {
                        out.push_bg_image_paint(bounds, index, paint, image.opacity(), image.rtl());
                    } else {
                        out.push_fitted_sprite(bounds, texture, uv, tint, paint, fit);
                    }
                }
                DrawCmd::ExternalTexture {
                    bounds,
                    texture,
                    uv,
                    tint,
                    paint: Some(id),
                } => {
                    let paint = source.texture_paint(id).copied().unwrap_or_default();
                    out.push_external_texture_paint(bounds, texture, uv, tint, paint);
                }
                DrawCmd::PushClip(ClipShape::Polygon(id)) => {
                    if let Some(polygon) = source.clip_polygon(id) {
                        out.push_clip_polygon(polygon.clone());
                    }
                }
                DrawCmd::PushTransform(id) => {
                    if let Some((&matrix, snap)) =
                        source.transform(id).zip(source.transform_snap(id))
                    {
                        out.push_transform_with_snap(matrix, snap);
                    }
                }
                DrawCmd::PushLayer {
                    opacity,
                    blend_mode,
                    bounds,
                    effect: Some(id),
                } => {
                    let effect = source
                        .layer_effect(id)
                        .map(|&effect| out.push_layer_effect(effect));
                    out.push(DrawCmd::PushLayer {
                        opacity,
                        blend_mode,
                        bounds,
                        effect,
                    });
                }
                DrawCmd::CustomMaterial {
                    bounds,
                    material,
                    opacity,
                    payload,
                    vertex_count,
                } => {
                    out.push_material(
                        bounds,
                        material,
                        source.material_payload(payload).unwrap_or_default(),
                        opacity,
                        vertex_count,
                    );
                }
                DrawCmd::GlyphRun {
                    source: run,
                    color,
                    offset,
                    stroke_width,
                    flags,
                    gradient,
                } => {
                    let translate = |start| self.glyph_destination + (start - self.glyph_base);
                    let gradient = gradient
                        .and_then(|id| source.glyph_gradient(id))
                        .map(|(gradient, bounds)| out.push_glyph_gradient(gradient, bounds));
                    let source = match run {
                        GlyphRunSource::Text { start, count } => GlyphRunSource::Text {
                            start: translate(start),
                            count,
                        },
                        GlyphRunSource::PrivateText { start, count } => {
                            GlyphRunSource::PrivateText {
                                start: translate(start),
                                count,
                            }
                        }
                        GlyphRunSource::Icon { index, bounds } => {
                            let Some(icon) = source.icons().get(index as usize) else {
                                return false;
                            };
                            out.append_icon(icon, bounds)
                        }
                    };
                    out.push(DrawCmd::GlyphRun {
                        source,
                        color,
                        offset,
                        stroke_width,
                        flags,
                        gradient,
                    });
                }
                DrawCmd::SdfQuad { paint: None, .. }
                | DrawCmd::Sprite { paint: None, .. }
                | DrawCmd::ExternalTexture { paint: None, .. }
                | DrawCmd::PushClip(ClipShape::Box(_))
                | DrawCmd::PopClip
                | DrawCmd::PopTransform
                | DrawCmd::PushLayer { effect: None, .. }
                | DrawCmd::PopLayer
                | DrawCmd::BackdropBlur { .. }
                | DrawCmd::RenderSlot { .. } => out.push(cmd.clone()),
                _ => return false,
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use fret_render::{Color, DrawCmd, DrawList, QuadPattern, Rect};

    use crate::{
        NodeKind, NodeStyle, UiTree,
        paint::{PaintCache, SubtreeMissReason, extract_draw_list_with_damage},
        text::{
            MarkDecoration, TextDecoration, TextDecorationLine, TextDecorationStyle,
            TextLayoutCache, TextStyle,
        },
    };

    fn collect_patterns(list: &DrawList) -> Vec<QuadPattern> {
        list.commands()
            .iter()
            .filter_map(|cmd| match *cmd {
                DrawCmd::SdfQuad {
                    paint: Some(id), ..
                } => list.quad_pattern(id).filter(|p| !p.is_solid()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn rich_subtree_replay_preserves_procedural_underline_patterns_and_fingerprints() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.node_mut(root)
            .unwrap()
            .set_bounds(Rect::new(0.0, 0.0, 240.0, 120.0))
            .unwrap();

        // Build an 8+ node cache-eligible subtree containing text with procedural underlines
        // (both style-level wavy/dashed and overlay wavy/dotted).
        let text_wavy = tree
            .spawn_child(
                root,
                NodeKind::Text("underline target".into()),
                NodeStyle::default().with(|s| s.text_color = Color::WHITE),
            )
            .unwrap();
        tree.node_mut(text_wavy)
            .unwrap()
            .set_bounds(Rect::new(8.0, 8.0, 200.0, 24.0))
            .unwrap();
        tree.node_mut(text_wavy)
            .unwrap()
            .set_text_style(Some(TextStyle::default().with(|ts| {
                ts.decoration = TextDecoration {
                    line: TextDecorationLine::UNDERLINE,
                    style: TextDecorationStyle::Wavy,
                    color: Some(Color::from_srgb8(239, 68, 68, 255)),
                    thickness: Some(1.3),
                    offset: None,
                };
            })))
            .unwrap();

        let text_overlay = tree
            .spawn_child(
                root,
                NodeKind::Text("overlay dotted dashed".into()),
                NodeStyle::default().with(|s| s.text_color = Color::WHITE),
            )
            .unwrap();
        tree.node_mut(text_overlay)
            .unwrap()
            .set_bounds(Rect::new(8.0, 40.0, 200.0, 24.0))
            .unwrap();
        tree.update_text_decorations(text_overlay, |overlay| {
            overlay.push_mark(MarkDecoration::new(0..7).with(|m| {
                m.underline = Some(TextDecorationStyle::Dotted);
                m.underline_color = Some(Color::from_srgb8(245, 158, 11, 255));
                m.underline_thickness = Some(1.5);
                m.underline_wavelength = Some(4.0);
            }));
            overlay.push_mark(MarkDecoration::new(8..14).with(|m| {
                m.underline = Some(TextDecorationStyle::Dashed);
                m.underline_color = Some(Color::from_srgb8(6, 182, 212, 255));
                m.underline_thickness = Some(1.2);
                m.underline_wavelength = Some(6.0);
            }));
        });

        // Pad to 9 nodes so the subtree meets MIN_NODES (8) for RichCache admission.
        for i in 0..6 {
            let filler = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    NodeStyle::default()
                        .with(|s| s.background = Color::from_srgb8(30, 30, 30, 255)),
                )
                .unwrap();
            tree.node_mut(filler)
                .unwrap()
                .set_bounds(Rect::new(8.0 + i as f32 * 20.0, 80.0, 12.0, 12.0))
                .unwrap();
        }

        let mut text_cache = TextLayoutCache::new();
        assert!(text_cache.register_font_bytes(font_test_data::AHEM) > 0);
        let mut paint_cache = PaintCache::new();
        paint_cache.set_verify_cache(true);
        let mut cold_list = DrawList::new();
        let mut warm_list = DrawList::new();

        // Cold frame: captures into RichCache.
        tree.clear_dirty();
        extract_draw_list_with_damage(
            &tree,
            root,
            &mut text_cache,
            &mut paint_cache,
            1.0,
            &mut cold_list,
        );
        assert_eq!(paint_cache.last_stats().subtree_hits, 0);
        let cold_patterns = collect_patterns(&cold_list);
        assert!(
            cold_patterns
                .iter()
                .any(|p| matches!(p, QuadPattern::WavyUnderline { .. })),
            "expected WavyUnderline in cold frame: {cold_patterns:?}"
        );
        assert!(
            cold_patterns
                .iter()
                .any(|p| matches!(p, QuadPattern::DottedUnderline { .. })),
            "expected DottedUnderline in cold frame: {cold_patterns:?}"
        );
        assert!(
            cold_patterns
                .iter()
                .any(|p| matches!(p, QuadPattern::DashedUnderline { .. })),
            "expected DashedUnderline in cold frame: {cold_patterns:?}"
        );

        // Warm frame: replays from RichCache — patterns and fingerprint must match cold frame!
        extract_draw_list_with_damage(
            &tree,
            root,
            &mut text_cache,
            &mut paint_cache,
            1.0,
            &mut warm_list,
        );
        assert_eq!(paint_cache.last_stats().subtree_hits, 1);
        assert_eq!(warm_list.fingerprint(), cold_list.fingerprint());
        assert_eq!(collect_patterns(&warm_list), cold_patterns);

        // Mutating pattern invalidates subtree cache and changes fingerprint cleanly.
        assert!(tree.update_text_decorations(text_overlay, |overlay| {
            overlay.clear();
            overlay.push_mark(MarkDecoration::new(0..7).with(|m| {
                m.underline = Some(TextDecorationStyle::Wavy);
                m.underline_color = Some(Color::from_srgb8(245, 158, 11, 255));
                m.underline_thickness = Some(1.5);
                m.underline_wavelength = Some(5.0);
            }));
        }));
        tree.clear_dirty();
        let mut updated_cold = DrawList::new();
        extract_draw_list_with_damage(
            &tree,
            root,
            &mut text_cache,
            &mut paint_cache,
            1.0,
            &mut updated_cold,
        );
        assert_eq!(
            paint_cache
                .last_stats()
                .subtree_misses(SubtreeMissReason::DirtyPaint),
            1
        );
        assert_ne!(updated_cold.fingerprint(), cold_list.fingerprint());
        let mut updated_warm = DrawList::new();
        extract_draw_list_with_damage(
            &tree,
            root,
            &mut text_cache,
            &mut paint_cache,
            1.0,
            &mut updated_warm,
        );
        assert_eq!(paint_cache.last_stats().subtree_hits, 1);
        assert_eq!(updated_warm.fingerprint(), updated_cold.fingerprint());
        assert_eq!(
            collect_patterns(&updated_warm),
            collect_patterns(&updated_cold)
        );
    }
}
