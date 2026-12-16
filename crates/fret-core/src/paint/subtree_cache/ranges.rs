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

#[derive(Debug, Default)]
pub(super) struct ScrollRanges {
    has_scroll: bool,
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
    paint: u64,
    global: u64,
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
            paint: tree.paint_content_rev,
            global: tree.global_paint_revision(),
            grid: tree.screen_snap(root),
        };
        if ranges.stamp == Some(stamp) {
            return 0;
        }
        ranges.stamp = Some(stamp);
        ranges.stream = None;
        ranges.port = ranges.build(tree, &self.nodes, stamp.grid);
        ranges.bounds.len()
    }
}

impl ScrollRanges {
    fn build(
        &mut self,
        tree: &UiTree,
        nodes: &[PaintNode],
        grid: Option<PixelGrid>,
    ) -> Option<Port> {
        self.bounds.clear();
        self.bands.clear();
        let mut stack = smallvec::SmallVec::<[(usize, [f32; 2]); 16]>::new();
        let mut port = None;
        let mut decorated = false;
        for (i, &node) in nodes.iter().enumerate() {
            let id = node.id;
            let flags = tree.styles.flags[id];
            if !matches!(tree.kinds[id], NodeKind::Box)
                || tree.text_content(id).is_some()
                || flags.opacity != 1.0
                || flags.isolation != Isolation::Auto
                || flags.blend_mode != BlendMode::SrcOver
                || tree.styles.preserves_pixel_edges(id)
                || tree.portal_host(id).is_some()
                || tree.is_exiting_snapshot(id)
                || tree.themed_background(id).image.is_some()
            {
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
            if style.backdrop_blur > 0.0 {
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
        && tree.styles.clip_paths.is_empty()
        && tree.color_matrices.is_empty()
        && (tree.styles.decorations.is_empty() || tree.focused_seats().next().is_none())
        && tree.drag_subtree_previews(root).next().is_none()
}

impl PaintOrder {
    fn refresh_index(&mut self, tree: &UiTree, root: NodeId, stack: &mut Vec<super::super::Visit>) {
        if self.revision != Some(tree.paint_order_revision()) {
            self.refresh(tree, root, stack, true);
            let sizes = &mut self.subtrees.rich.sizes;
            sizes.clear();
            let mut scroll = false;
            for (i, node) in self.nodes.iter().enumerate() {
                scroll |= node.has_children && tree.node_scrolls(node.id);
                if node.cache_candidate {
                    sizes.insert(node.id, node.end - i);
                }
            }
            self.subtrees.ranges.has_scroll = scroll;
        }
    }
}

impl PaintCache {
    pub(crate) fn with_visible_order(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        extract: impl FnOnce(&mut Self),
    ) {
        let key = (tree.id(), root);
        let mut indexed = 0;
        let mut culled = 0;
        if tree.kind(root).is_some() {
            let order = self.orders.entry(key).or_default();
            order.refresh_index(tree, root, &mut self.stack);
            order.subtrees.ranges.stream = None;
            order.subtrees.rich.reused_nodes = 0;
            if order.nodes.len() > super::MAX_NODES
                && order.subtrees.ranges.has_scroll
                && eligible(tree, root)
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
        if let Some(order) = self.orders.get_mut(&key) {
            self.last_stats.account(
                order
                    .nodes
                    .len()
                    .saturating_sub(order.subtrees.rich.reused_nodes),
                culled,
                indexed,
            );
            if culled != 0 {
                std::mem::swap(&mut order.nodes, &mut order.subtrees.ranges.filtered);
            }
        }
    }

    pub(crate) fn try_scroll_ranges(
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
        if !eligible(tree, root)
            || matches!(surface, UiSurface::WorldSpace3D { .. })
            || ![scale, width * scale, height * scale]
                .into_iter()
                .all(|v| v.is_finite() && v > 0.0)
        {
            return false;
        }
        self.prune_removed(tree, root);
        let key = (tree.id(), root);
        let order = self.orders.entry(key).or_default();
        order.refresh_index(tree, root, &mut self.stack);
        let indexed = order.prepare_ranges(tree, root);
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
        if tracked && ranges.stream.as_ref().is_some_and(|s| !s.tracked) {
            // Switching a live untracked caller to damage requires one visible baseline.
            ranges.stream = None;
            return false;
        }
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
        let paint = &mut stream.paint;
        let reason = paint.rebuild_reason(update, signature(out), text.font_scope());
        let moved = paint
            .offsets
            .first()
            .is_some_and(|&(_, old)| old != offset.map(|v| -v));
        self.last_stats = PaintExtractionStats::default();
        if reason.is_none() && paint.update_offsets(tree, scale) {
            self.last_stats.scroll = ScrollPaintPath::Hit;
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
            let paint_boxes = |out: &mut DrawList, interval: Range<usize>| {
                for i in interval {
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
            let visited = order.nodes.len() - (owner.end - first) + visible.len();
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
        if let Some(damage) = &mut self.damage {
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
