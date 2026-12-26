//! Retain conservative ink intervals for independent sibling subtrees. The two
//! monotone envelopes allow overlapping rows, negative insets and paint-order ties.
use super::super::{
    PaintCache, PaintExtractionStats, PaintNode, PaintOrder, PaintStyle, SCROLL_OVERSCAN,
    ScrollDrawList, ScrollGroup, ScrollPaint, ScrollPaintFallback as Reason, ScrollPaintPath,
    ScrollPaintSignature, ScrollPaintUpdate, paint_node_background, quad_outset,
};
use crate::{
    NodeId, NodeKind, UiTree,
    spatial::{PixelGrid, snap_world},
    text::TextLayoutCache,
};
use fret_render::{
    Affine2d, BlendMode, ClipBox, ClipShape, DrawCmd, DrawList, Isolation, Rect, UiSurface,
};
use std::ops::Range;

#[cfg(test)]
mod tests;

#[derive(Debug, Default)]
pub(super) struct ScrollRanges {
    has_scroll: bool,
    index: Option<(u64, u64)>,
    content: (u64, u64),
    visits: usize,
    stamp: Option<Stamp>,
    port: Option<Port>,
    bounds: Vec<Rect>,
    bands: Vec<Band>,
    filtered: Vec<PaintNode>,
    stream: Option<Stream>,
}

#[derive(Debug, PartialEq, Clone, Copy)]
struct Stamp {
    order: u64,
    geometry: u64,
    ink: u64,
    grid: Option<PixelGrid>,
}

#[derive(Debug, Clone, Copy)]
struct Port {
    index: usize,
    shape: ClipBox,
    clip: Rect,
    decorated: bool,
}

#[derive(Debug)]
struct Band {
    start: usize,
    prefix_bottom: f32,
    suffix_top: f32,
}

#[derive(Debug)]
struct Stream {
    paint: ScrollPaint,
    decorated: bool,
    tracked: bool,
}

impl PaintOrder {
    fn prepare_ranges(&mut self, tree: &UiTree, root: NodeId) -> usize {
        let ranges = &mut self.subtrees.ranges;
        let stamp = Stamp {
            order: tree.paint_order_revision(),
            geometry: tree.surface_geometry_revision(root),
            ink: tree.surface_paint_revision(root).ink,
            grid: tree.screen_snap(root),
        };
        if ranges.stamp == Some(stamp) {
            return 0;
        }
        ranges.stamp = Some(stamp);
        ranges.invalidate_stream();
        let mut inspected = 0;
        ranges.port = ranges.build(tree, &self.nodes, stamp.grid, &mut inspected);
        if ranges.port.is_none() {
            ranges.release_storage();
        }
        inspected
    }
}

impl UiTree {
    fn range_box(&self, id: NodeId) -> bool {
        let flags = self.styles.flags[id];
        matches!(self.kinds[id], NodeKind::Box)
            && self.text_content(id).is_none()
            && flags.opacity == 1.0
            && flags.isolation == Isolation::Auto
            && self.layer_blend_mode(id) == BlendMode::SrcOver
            && self.layer_effect(id).is_none()
            && !self.styles.preserves_pixel_edges(id)
            && self.styles.corner_radius_mode(id).is_none()
            && self.portal_host(id).is_none()
            && !self.is_exiting_snapshot(id)
            && self.themed_background(id).image.is_none()
    }

    // Existing conservative intervals still cover a plain fill after removing
    // decorations. Adding ink or changing eligibility requires a fresh proof.
    pub(crate) fn stable_box_ink(&self, id: NodeId) -> bool {
        self.range_box(id)
            && self.styles.decoration(id).is_none()
            && !self.styles.has_border_color_overrides(id)
            && self.styles.backdrop_blur(id).is_none()
    }
}

impl ScrollRanges {
    fn invalidate_stream(&mut self) {
        if let Some(stream) = &mut self.stream {
            stream.paint.signature = None;
        }
    }

    fn release_storage(&mut self) {
        self.bounds = Vec::new();
        self.bands = Vec::new();
        self.filtered = Vec::new();
        self.port = None;
        self.stream = None;
    }

    fn build(
        &mut self,
        tree: &UiTree,
        nodes: &[PaintNode],
        grid: Option<PixelGrid>,
        inspected: &mut usize,
    ) -> Option<Port> {
        self.bounds.clear();
        self.bands.clear();
        let mut stack = smallvec::SmallVec::<[(usize, [f32; 2]); 16]>::new();
        let mut port = None;
        let mut decorated = false;
        for (i, &node) in nodes.iter().enumerate() {
            *inspected += 1;
            let id = node.id;
            let flags = tree.styles.flags[id];
            if !tree.range_box(id) {
                return None;
            }
            while stack.last().is_some_and(|&(end, _)| end == i) {
                stack.pop();
            }
            let rect = node.rect(tree, stack.last().map(|&(_, origin)| origin))?;
            if node.end > i + 1 {
                stack.push((node.end, [rect.x, rect.y]));
            }
            self.bounds.push(rect);
            let style = PaintStyle::new(tree, id);
            // An outer ring can escape the scroll clip. Ordinary extraction tracks
            // both old and new ring ink, including entering and leaving children.
            if style.backdrop_blur > 0.0
                || (port.is_some_and(|p: Port| i < nodes[p.index].end)
                    && style.quad_outsets().1.is_some_and(|outset| outset > 0.0))
            {
                return None;
            }
            decorated |= style.decoration.is_some() || style.border_colors.is_some();
            if node.has_children && tree.styles.clip_axes(id) != [false; 2] {
                if port.is_some() || flags.scroll_axes() == [false; 2] || node.end == i + 1 {
                    return None;
                }
                let shape = tree.child_clip_shape(id, rect)?;
                let snap = grid.and_then(|grid| snap_world(grid, Affine2d::IDENTITY));
                let clip = shape.resolve(snap).coarse_bounds(Affine2d::IDENTITY);
                if !(clip.height > 0.0 && clip.width > 0.0) {
                    return None;
                }
                port = Some(Port {
                    index: i,
                    shape,
                    clip,
                    decorated,
                });
            }
        }
        let mut port = port?;
        port.decorated = decorated;
        let mut start = port.index + 1;
        let end = nodes[port.index].end;
        // Skip single-child content wrappers. Their own ink is always visited.
        while start + 1 < end && nodes[start].end == end {
            start += 1;
        }
        let mut bottom = f32::NEG_INFINITY;
        let fringe = grid.map_or(0.0, |(scale, _)| 2.0 / scale);
        while start < end {
            let mut top = f32::INFINITY;
            let next = nodes[start].end;
            for (node, rect) in nodes[start..next].iter().zip(&self.bounds[start..next]) {
                let style = PaintStyle::new(tree, node.id);
                let ink = rect.outset(style.border.sanitized(), quad_outset(&style) + fringe);
                if !ink.y.is_finite() || !(ink.y + ink.height).is_finite() {
                    return None;
                }
                top = top.min(ink.y);
                bottom = bottom.max(ink.y + ink.height);
            }
            self.bands.push(Band {
                start,
                prefix_bottom: bottom,
                suffix_top: top,
            });
            start = next;
        }
        let mut top = f32::INFINITY;
        for band in self.bands.iter_mut().rev() {
            top = top.min(band.suffix_top);
            band.suffix_top = top;
        }
        Some(port)
    }

    fn window(&self, port: Port, end: usize, y: f32, pad: f32) -> (Range<usize>, usize) {
        let first = self
            .bands
            .partition_point(|b| b.prefix_bottom < port.clip.y + y - pad);
        let last = self
            .bands
            .partition_point(|b| b.suffix_top <= port.clip.y + port.clip.height + y + pad);
        let start = |i: usize| self.bands.get(i).map_or(end, |b| b.start);
        (start(first)..start(last), first + self.bands.len() - last)
    }

    fn filter(&mut self, tree: &UiTree, nodes: &[PaintNode]) -> usize {
        let Some(port) = self.port else { return 0 };
        let owner = nodes[port.index];
        let y = tree.visual_scroll_offset(owner.id)[1];
        let (visible, culled) = self.window(port, owner.end, y, 0.0);
        if culled == 0 {
            return 0;
        }
        // Retain one boundary subtree for an empty port so the walk still emits
        // the exact clip and transform scopes of the full stream.
        let first = self.bands[0].start;
        let visible = if visible.is_empty() {
            first..nodes[first].end
        } else {
            visible
        };
        self.filtered.clear();
        let removed = owner.end - first - visible.len();
        for mut node in nodes[..first].iter().copied() {
            if node.end >= owner.end {
                node.end -= removed;
                node.cache_candidate = false;
            }
            self.filtered.push(node);
        }
        for mut node in nodes[visible.clone()].iter().copied() {
            node.end -= visible.start - first;
            self.filtered.push(node);
        }
        for mut node in nodes[owner.end..].iter().copied() {
            node.end -= removed;
            self.filtered.push(node);
        }
        culled - usize::from(culled == self.bands.len())
    }
}

fn eligible(tree: &UiTree, root: NodeId) -> bool {
    tree.kind(root).is_some()
        && tree.surface_mapping(root).is_none()
        && tree.layers().len() == 0
        && !tree.has_sticky_nodes()
        && tree.transforms.is_empty()
        && tree.layer_projections.is_empty()
        && tree.scroll_scene_origins.is_empty()
        && !tree.has_paint_transforms()
        && !tree.has_translation_motion()
        && !tree.motion.flips.running()
        && !tree.has_frozen_exit_transforms()
        && tree.styles.clip_paths.is_empty()
        && tree.color_matrices.is_empty()
        && (tree.styles.decorations.is_empty() || tree.focused_seats().next().is_none())
        && tree.drag_subtree_previews(root).next().is_none()
}

// One rect, at most one band and one filtered node per admitted node. Do not
// retain a large list after a fourfold contraction.
fn trim<T>(buffer: &mut Vec<T>, live: usize) {
    if buffer.capacity() > live.saturating_mul(4) {
        *buffer = Vec::new();
    }
}

impl PaintOrder {
    fn refresh_index(&mut self, tree: &UiTree, root: NodeId, stack: &mut Vec<super::super::Visit>) {
        self.refresh(tree, root, stack, true);
        let revisions = tree.surface_paint_revision(root);
        let ranges = &mut self.subtrees.ranges;
        let content = (revisions.content, tree.global_paint_revision());
        if ranges.content != content {
            if ranges.visits < self.nodes.len() {
                ranges.index = None;
            }
            ranges.content = content;
            ranges.invalidate_stream();
            if ranges.port.is_none() {
                ranges.stamp = None;
            }
        }
        let index = (tree.paint_order_revision(), revisions.ink);
        if ranges.index == Some(index) {
            return;
        }
        ranges.index = Some(index);
        ranges.has_scroll = false;
        ranges.visits = 0;
        let sizes = &mut self.subtrees.rich.sizes;
        sizes.clear();
        let mut i = 0;
        let mut candidate = None;
        while let Some(node) = self.nodes.get(i) {
            if node.cache_candidate {
                candidate = Some((node.id, node.end, ranges.visits));
            }
            ranges.visits += 1;
            ranges.has_scroll |= node.has_children && tree.node_scrolls(node.id);
            let flags = tree.styles.flags[node.id];
            if super::super::paint_opacity(flags.opacity) == 0.0
                || tree
                    .styles
                    .box_clip_path(node.id)
                    .is_some_and(|p| p.is_empty())
            {
                i = node.end;
            } else {
                i += 1;
            }
            if let Some((id, end, before)) = candidate
                && end == i
            {
                sizes.insert(id, ranges.visits - before);
                candidate = None;
            }
        }
        if sizes.capacity() > sizes.len().saturating_mul(4) {
            sizes.shrink_to_fit();
        }
        let live = self.nodes.len();
        if !ranges.has_scroll
            || live > super::MAX_SURFACE_NODES
            || (live <= super::MAX_NODES && ranges.bounds.len() > live)
        {
            ranges.release_storage();
            ranges.stamp = None;
        } else {
            trim(&mut ranges.bounds, live);
            trim(&mut ranges.bands, live);
            trim(&mut ranges.filtered, live);
        }
    }
}

impl PaintCache {
    // Every public presentation enters here, including overlays and scroll fallback.
    // A valid signature belongs exclusively to the last presented stream.
    fn begin_presentation(&mut self, tree: &UiTree, root: NodeId, scroll: bool) {
        self.last_stats = PaintExtractionStats::default();
        self.prune_removed(tree, root);
        if tree.kind(root).is_none() {
            return;
        }
        let order = self.orders.entry((tree.id(), root)).or_default();
        let previous = order.subtrees.ranges.content;
        order.refresh_index(tree, root, &mut self.stack);
        if (!scroll || previous != order.subtrees.ranges.content)
            && let Some(stream) = &mut self.scroll
            && stream
                .signature
                .is_some_and(|s| (s.tree, s.root) == (tree.id(), root))
        {
            stream.signature = None;
        }
        order.subtrees.rich.reused_nodes = 0;
        if !scroll {
            order.subtrees.ranges.invalidate_stream();
        }
    }

    pub(crate) fn with_visible_order(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        cull: bool,
        extract: impl FnOnce(&mut Self),
    ) {
        self.begin_presentation(tree, root, false);
        let key = (tree.id(), root);
        let mut indexed = 0;
        let mut culled = 0;
        if let Some(order) = self.orders.get_mut(&key)
            && tree.kind(root).is_some()
        {
            if !eligible(tree, root) {
                let ranges = &mut order.subtrees.ranges;
                ranges.release_storage();
                ranges.stamp = None;
            } else if cull
                && order.nodes.len() > super::MAX_NODES
                && order.nodes.len() <= super::MAX_SURFACE_NODES
                && order.subtrees.ranges.has_scroll
            {
                indexed = order.prepare_ranges(tree, root);
                let ranges = &mut order.subtrees.ranges;
                culled = ranges.filter(tree, &order.nodes);
                if culled != 0 {
                    std::mem::swap(&mut order.nodes, &mut ranges.filtered);
                }
            }
        }
        extract(self);
        self.finish_presentation(tree, root, culled, indexed);
    }

    fn finish_presentation(&mut self, tree: &UiTree, root: NodeId, culled: usize, indexed: usize) {
        if let Some(order) = self.orders.get_mut(&(tree.id(), root)) {
            let ranges = &mut order.subtrees.ranges;
            // Filtered rows have unit opacity and no path clips by admission.
            let visits = if culled == 0 {
                ranges.visits
            } else {
                order.nodes.len()
            };
            let visited = visits.saturating_sub(order.subtrees.rich.reused_nodes);
            self.last_stats.account(visited, culled, indexed);
            if culled != 0 {
                std::mem::swap(&mut order.nodes, &mut ranges.filtered);
            }
        }
    }

    pub(crate) fn extract_scroll<'a>(
        &'a mut self,
        tree: &UiTree,
        root: NodeId,
        text: &mut TextLayoutCache,
        surface: UiSurface,
        out: &'a mut DrawList,
        update: ScrollPaintUpdate,
    ) -> ScrollDrawList<'a> {
        self.begin_presentation(tree, root, true);
        if self.try_scroll_ranges(tree, root, text, surface, out, update) {
            return self.range_stream(root, tree, out);
        }
        let indexed = self.last_stats.indexed_nodes();
        if let Some(order) = self.orders.get_mut(&(tree.id(), root)) {
            order.subtrees.ranges.invalidate_stream();
        }
        super::super::extract_scroll_draw_list(tree, root, text, self, surface, out, update);
        if self.last_stats.scroll != ScrollPaintPath::Hit {
            self.finish_presentation(tree, root, 0, indexed);
        }
        if let Some(scroll) = &self.scroll
            && scroll.signature.is_some()
        {
            if self.last_stats.scroll == ScrollPaintPath::Hit {
                self.last_stats.scroll_groups = scroll.groups.len();
            }
            return scroll.draw_list(out);
        }
        ScrollDrawList::Visible(out)
    }

    fn try_scroll_ranges(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        text: &mut TextLayoutCache,
        surface: UiSurface,
        out: &mut DrawList,
        update: ScrollPaintUpdate,
    ) -> bool {
        let scale = surface.scale_factor();
        let (width, height) = surface.logical_size();
        let key = (tree.id(), root);
        let Some(order) = self.orders.get_mut(&key) else {
            return false;
        };
        if !eligible(tree, root)
            || order.nodes.len() > super::MAX_SURFACE_NODES
            || !order.subtrees.ranges.has_scroll
            || matches!(surface, UiSurface::WorldSpace3D { .. })
            || ![scale, width * scale, height * scale]
                .into_iter()
                .all(|v| v.is_finite() && v > 0.0)
        {
            order.subtrees.ranges.release_storage();
            order.subtrees.ranges.stamp = None;
            return false;
        }
        let indexed = order.prepare_ranges(tree, root);
        self.last_stats.account(0, 0, indexed);
        let ranges = &mut order.subtrees.ranges;
        let Some(port) = ranges.port else {
            return false;
        };
        let owner = order.nodes[port.index];
        let axes = tree.scroll_axes(owner.id);
        let offset = tree.visual_scroll_offset(owner.id);
        let pad = (SCROLL_OVERSCAN + 2.0) / scale;
        if !pad.is_finite()
            || (0..2).any(|axis| !offset[axis].is_finite() || (!axes[axis] && offset[axis] != 0.0))
        {
            return false;
        }
        let tracked = self.damage.is_some();
        if tracked
            && ranges
                .stream
                .as_ref()
                .is_some_and(|s| !s.tracked && s.paint.signature.is_some())
        {
            // Switching a live untracked caller to damage requires one visible baseline.
            ranges.invalidate_stream();
            return false;
        }
        // A visible frame can include arbitrary overlay commands. Compare it once
        // against the new visible frame before replacing it with overscan. The
        // overscanned list itself cannot serve as a damage comparison baseline.
        let transition = if self
            .damage
            .as_ref()
            .is_some_and(|d| d.has_visible_snapshot(key))
        {
            self.with_visible_order(tree, root, true, |cache| {
                super::super::extract_draw_list_unobserved(tree, root, text, cache, scale, out);
            });
            if let Some(damage) = &mut self.damage {
                damage.forget_surface(key);
            }
            Some(self.last_stats)
        } else {
            None
        };
        let Some(order) = self.orders.get_mut(&key) else {
            return false;
        };
        let ranges = &mut order.subtrees.ranges;
        if let Some(scroll) = &mut self.scroll {
            scroll.signature = None;
        }
        let signature = |out: &DrawList| ScrollPaintSignature {
            tree: tree.id(),
            root,
            surface,
            mapping: None,
            list: out.cache_key(),
            order: tree.paint_order_revision(),
            layout: tree.settled_layout_revision(),
        };
        let mut stream = ranges.stream.take().unwrap_or_else(|| Stream {
            paint: ScrollPaint::default(),
            decorated: port.decorated,
            tracked,
        });
        stream.tracked = tracked;
        stream.decorated = port.decorated;
        let paint = &mut stream.paint;
        let reason = paint.rebuild_reason(update, signature(out), text.font_scope());
        let moved = paint
            .offsets
            .first()
            .is_some_and(|&(_, old)| old != offset.map(|v| -v));
        self.last_stats = PaintExtractionStats::default();
        if reason.is_none() && paint.update_offsets(tree, scale) {
            self.last_stats.scroll = ScrollPaintPath::Hit;
            self.last_stats.scroll_groups = paint.groups.len();
            if stream.decorated && moved {
                let (slot, live) = paint.offsets[0];
                let DrawCmd::PushTransform(id) = out.commands()[slot] else {
                    return false;
                };
                let Some(matrix) = out.transform_mut(id) else {
                    return false;
                };
                *matrix = Affine2d::translation(live).matrix();
            }
        } else {
            out.recycle_frame();
            text.bind_tree(tree, scale);
            out.set_font_scope(text.font_scope());
            if let Some((_, origin)) = tree.screen_snap(root) {
                out.set_pixel_origin(origin);
            }
            let (visible, culled) = ranges.window(port, owner.end, offset[1], pad);
            let first = ranges.bands[0].start;
            let mut visited = 0;
            let mut paint_boxes = |out: &mut DrawList, interval: Range<usize>| {
                for i in interval {
                    visited += 1;
                    let id = order.nodes[i].id;
                    let bounds = ranges.bounds[i];
                    if bounds.width > 0.0 && bounds.height > 0.0 {
                        paint_node_background(
                            tree,
                            id,
                            &PaintStyle::new(tree, id),
                            bounds,
                            1.0,
                            out,
                            None,
                        );
                    }
                }
            };
            paint_boxes(out, 0..port.index + 1);
            out.push(DrawCmd::PushClip(ClipShape::Box(port.shape)));
            let slot = out.commands().len();
            let live = offset.map(|v| -v);
            out.push_transform(Affine2d::translation(live).matrix());
            paint_boxes(out, port.index + 1..first);
            paint_boxes(out, visible);
            out.extend_commands([DrawCmd::PopTransform, DrawCmd::PopClip]);
            paint_boxes(out, owner.end..order.nodes.len());
            paint.groups.clear();
            paint.groups.push(ScrollGroup {
                node: owner.id,
                anchor: offset,
                axes,
            });
            paint.offsets.clear();
            paint.offsets.push((slot, live));
            self.last_stats.account(visited, culled, indexed);
            self.last_stats.scroll =
                ScrollPaintPath::Rebuilt(reason.unwrap_or(Reason::OffsetOutsideOverscan));
        }
        paint.signature = Some(signature(out));
        if let Some(visible) = transition {
            self.last_stats.include_visible(visible);
        } else if let Some(damage) = &mut self.damage {
            let viewport = port.clip.intersection(Rect::new(0.0, 0.0, width, height));
            self.last_stats.damage = damage.scroll_frame(key, reason, moved, viewport);
        }
        #[cfg(any(test, feature = "test-support"))]
        if let Some(verify) = &mut self.verifier {
            let live = if stream.decorated {
                &[][..]
            } else {
                &paint.offsets[..]
            };
            verify.check_live(tree, root, text, surface, out, live);
        }
        ranges.stream = Some(stream);
        true
    }

    pub(crate) fn range_stream<'a>(
        &'a self,
        root: NodeId,
        tree: &UiTree,
        out: &'a DrawList,
    ) -> ScrollDrawList<'a> {
        let ranges = &self.orders[&(tree.id(), root)].subtrees.ranges;
        match &ranges.stream {
            Some(stream) if !stream.decorated => stream.paint.draw_list(out),
            _ => ScrollDrawList::Visible(out),
        }
    }
}
