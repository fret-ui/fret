//! Retain conservative ink intervals for independent sibling subtrees. The two
//! monotone envelopes allow overlapping rows, negative insets and paint-order ties.
use super::super::{
    PaintCache, PaintExtractionStats, PaintNode, PaintOrder, PaintStyle, SCROLL_OVERSCAN,
    ScrollDrawList, ScrollGroup, ScrollPaint, ScrollPaintFallback as Reason, ScrollPaintPath,
    ScrollPaintSignature, ScrollPaintUpdate, paint_node_background, quad_outset,
};
use crate::{
    NodeId, NodeKind, UiTree,
    spatial::{BAND_THRESHOLD, BandFrame, ChildBands, LocalBands, PixelGrid, snap_world},
    text::TextLayoutCache,
};
use fret_render::{
    Affine2d, BlendMode, ClipBox, ClipShape, DrawCmd, DrawList, FontScope, Isolation, Rect,
    UiSurface,
};
use std::ops::Range;

#[cfg(test)]
mod tests;

#[derive(Debug, Default)]
pub(in super::super) struct ClipChildBands {
    stamp: Option<BandStamp>,
    // Preorder offsets are valid only for the order that produced this index.
    spans: rustc_hash::FxHashMap<NodeId, OrderSpan>,
    local: rustc_hash::FxHashMap<NodeId, LocalBands<LocalKey>>,
    #[cfg(test)]
    evaluations: usize,
    stack: Vec<PaintFrame>,
    groups: rustc_hash::FxHashMap<NodeId, ClipGroup>,
}

// Group starts are absolute. Row offsets are relative to the group, so
// inserting a sibling before a viewport only changes one base address.
#[derive(Debug, Clone, Copy)]
struct OrderSpan {
    group: Option<NodeId>,
    start: usize,
    revision: u64,
}

#[derive(Debug, PartialEq, Clone, Copy)]
struct BandStamp {
    order: u64,
    geometry: u64,
    layout: u64,
    ink_extent: u64,
    global: u64,
    scale_bits: u32,
    root_font_size_bits: u32,
    snapped: bool,
    fonts: FontScope,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct LocalKey {
    revision: u64,
    size: [f32; 2],
    nodes: usize,
}

#[derive(Debug)]
struct PaintFrame {
    band: BandFrame<LocalKey>,
    index: usize,
    clipped: bool,
    in_group: bool,
    indexed: bool,
}

#[derive(Debug, Default)]
struct ClipGroup {
    active: bool,
    key: Option<LocalKey>,
    starts: Vec<usize>,
    intervals: ChildBands,
}

impl ClipChildBands {
    pub(in super::super) fn span(
        &self,
        order: Option<u64>,
        id: NodeId,
        revisions: &rustc_hash::FxHashMap<NodeId, u64>,
    ) -> Option<usize> {
        if Some(self.stamp?.order) != order {
            return None;
        }
        let span = self.spans.get(&id)?;
        if revisions.get(&id) != Some(&span.revision) {
            return None;
        }
        let base = match span.group {
            Some(group) => self.spans.get(&group)?.start,
            None => 0,
        };
        Some(base + span.start)
    }

    pub(in super::super) fn refresh(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        nodes: &[PaintNode],
        scale: f32,
        fonts: FontScope,
    ) -> usize {
        let stamp = BandStamp {
            order: tree.paint_order_revision(),
            geometry: tree.surface_geometry_revision(root),
            layout: tree.surface_layout_revision(root),
            ink_extent: tree.surface_paint_revision(root).ink_extent,
            global: tree.global_ink_revision(),
            scale_bits: scale.to_bits(),
            root_font_size_bits: tree.layout_font_size(root).to_bits(),
            snapped: tree.screen_snap(root).is_some(),
            fonts,
        };
        #[cfg(test)]
        {
            self.evaluations = 0;
        }
        if self.stamp == Some(stamp) {
            return 0;
        }
        let mut revisions = tree.paint_band_revisions();
        let compatible = self.stamp.is_some_and(|old| {
            old.fonts == fonts
                && old.scale_bits == stamp.scale_bits
                && old.root_font_size_bits == stamp.root_font_size_bits
                && old.snapped == stamp.snapped
                && old.global == stamp.global
        });
        if !compatible {
            self.local.clear();
        }
        // Entries are generational. Compact on contraction, never sweep every row
        // simply because an unrelated branch changed order.
        if self.spans.len() > nodes.len() || self.local.len() > nodes.len() {
            self.spans.clear();
            self.local.clear();
            self.spans.shrink_to_fit();
            self.local.shrink_to_fit();
        }
        let reuse_groups = compatible && !self.spans.is_empty();
        for group in self.groups.values_mut() {
            group.active = false;
        }
        self.stamp = Some(stamp);
        let surface = tree.layout_surface_root(root);
        // Preorder gives us the end of each branch. Close frames bottom-up so
        // nested groups consume the same child envelope as their parent.
        let mut indexed_nodes = 0;
        let mut i = 0;
        while let Some(node) = nodes.get(i) {
            indexed_nodes += 1;
            let id = node.id;
            let clipped = self.stack.last().is_some_and(|p| p.clipped)
                || tree.styles.clip_axes(id).contains(&true)
                || tree.node_scrolls(id);
            let indexed = clipped && node.end > i + 1 && tree.children(id).len() >= BAND_THRESHOLD;
            let rect = tree.local_bounds(id).unwrap_or_default();
            // Keep independent sibling branches (e.g. the avatar and header)
            // reusable when a wrapping leaf invalidates their shared row.
            let in_group = self.stack.last().is_some_and(|p| p.in_group || p.indexed);
            let direct = self.stack.last().is_some_and(|p| p.indexed);
            let local = !indexed
                && node.end > i + 1
                && in_group
                && (direct
                    || self
                        .stack
                        .last()
                        .is_some_and(|p| tree.children(nodes[p.index].id).len() > 1));
            let key = (local || indexed).then(|| LocalKey {
                revision: *revisions
                    .entry(id)
                    .or_insert_with(crate::tree::next_identity),
                size: if local {
                    tree.local_band_size(id, rect)
                } else {
                    [rect.width, rect.height]
                },
                nodes: node.end - i,
            });
            if let Some(key) = key.filter(|_| indexed || direct) {
                let parent = self.stack.last().filter(|_| local);
                self.spans.insert(
                    id,
                    OrderSpan {
                        group: parent.map(|p| nodes[p.index].id),
                        start: i - parent.map_or(0, |p| p.index),
                        revision: key.revision,
                    },
                );
            }
            // Only descendants of an index contribute envelopes. A scroll
            // clip alone does not consume any child intervals.
            let mut reuse = false;
            if indexed {
                let group = self.groups.entry(id).or_default();
                group.active = true;
                // Nested groups must contribute their envelopes to the outer
                // group. Only a standalone index can skip this bottom-up walk.
                reuse = reuse_groups && group.key == key && !in_group;
                if !reuse {
                    group.key = key;
                    group.starts.clear();
                    group.intervals.clear();
                    if let Some(parent) = self.stack.iter().rev().find(|p| p.indexed)
                        && let Some(outer) = self.groups.get_mut(&nodes[parent.index].id)
                    {
                        outer.key = None;
                    }
                }
            }
            let (band, cached) = BandFrame::begin(
                &self.local,
                id,
                indexed,
                key.filter(|_| local),
                rect,
                |rect| {
                    if !in_group {
                        return None;
                    }
                    #[cfg(test)]
                    {
                        self.evaluations += 1;
                    }
                    paint_envelope(tree, surface, id, rect, scale, fonts)
                },
            );
            self.stack.push(PaintFrame {
                band,
                index: i,
                clipped,
                in_group,
                indexed: indexed && !reuse,
            });
            i = if cached || reuse { node.end } else { i + 1 };
            while let Some(frame) = self.stack.pop_if(|frame| nodes[frame.index].end == i) {
                let edges = frame.band.finish(
                    &mut self.local,
                    nodes[frame.index].id,
                    self.stack.last_mut().map(|p| &mut p.band),
                );
                if frame.indexed {
                    let group = self.groups.entry(nodes[frame.index].id).or_default();
                    group.starts.push(i - (frame.index + 1));
                    crate::spatial::shrink_sparse(&mut group.starts);
                    group.intervals.finish();
                }
                if let Some(parent) = self.stack.last().filter(|p| p.indexed) {
                    let group = self.groups.entry(nodes[parent.index].id).or_default();
                    group.starts.push(frame.index - (parent.index + 1));
                    group.intervals.push(edges);
                }
            }
        }
        self.groups.retain(|_, group| group.active);
        if self.groups.capacity() > self.groups.len() * 4 {
            self.groups.shrink_to_fit();
        }
        indexed_nodes
    }

    pub(in super::super) fn indexed(&self, id: NodeId) -> bool {
        self.groups.contains_key(&id)
    }

    pub(in super::super) fn enter(
        &self,
        owner: NodeId,
        index: usize,
        ctx: super::super::PaintContext,
        pad: f32,
    ) -> Option<ClipCursor> {
        let group = self.groups.get(&owner)?;
        let clip = ctx.clip?;
        let [1., 0., 0., 1., _, dy] = ctx.space.world.affine()?.to_cols_array() else {
            return None;
        };
        let y = (f64::from(clip.y) - f64::from(dy) - ctx.layout_origin?[1]) as f32;
        let fringe = pad + y.abs() * f32::EPSILON * 4.;
        let visible = group.intervals.window(y - fringe, y + clip.height + fringe);
        Some(ClipCursor {
            owner,
            start: index,
            end: index + *group.starts.last()?,
            visible,
            child: 0,
        })
    }
}

#[derive(Debug)]
pub(in super::super) struct ClipCursor {
    owner: NodeId,
    start: usize,
    pub(in super::super) end: usize,
    visible: Range<usize>,
    child: usize,
}

impl ClipCursor {
    /// Advance only at a direct child boundary. A skipped range cannot cross
    /// an open paint scope, and exceptions keep their original paint order.
    pub(in super::super) fn advance(
        &mut self,
        bands: &ClipChildBands,
        index: usize,
    ) -> (usize, usize) {
        let group = &bands.groups[&self.owner];
        if self.start + group.starts[self.child] != index {
            return (index, 0);
        }
        let mut next = self.child;
        if !self.visible.contains(&next) {
            let exceptions = group.intervals.exceptions();
            let limit = if next < self.visible.start {
                self.visible.start
            } else {
                group.starts.len() - 1
            };
            next = exceptions
                .get(exceptions.partition_point(|&i| i < next))
                .copied()
                .unwrap_or(limit)
                .min(limit);
        }
        let skipped = next - self.child;
        self.child = (next + 1).min(group.starts.len() - 1);
        (self.start + group.starts[next], skipped)
    }
}

fn paint_envelope(
    tree: &UiTree,
    root: NodeId,
    id: NodeId,
    rect: Rect,
    scale: f32,
    fonts: FontScope,
) -> Option<[f64; 2]> {
    if tree.dynamic_band_node(id) || tree.emits_paint_scope(id) {
        return None;
    }
    let border = tree
        .styles
        .painted_border(id, tree.layout.direction(id))
        .sanitized();
    let outset = f64::from(tree.band_decoration_outset(id));
    let y = f64::from(rect.y);
    let mut top = y - (f64::from(border.0[2].max(0.0)) + outset);
    let mut bottom = y + f64::from(rect.height) + (f64::from(border.0[3].max(0.0)) + outset);
    let local_rect = Rect::new(rect.x, 0.0, rect.width, rect.height);
    if let NodeKind::Icon(icon) = &tree.kinds[id]
        && icon.stroke_outset() > 0.
    {
        // A snapped fit can amplify a subpixel size change by the stroke/viewBox
        // ratio. Its final translation is unknown until the scroll is sampled.
        if tree.screen_snap(id).is_some() {
            return None;
        }
        let content = tree.content_bounds_in(id, local_rect)?;
        let paint = icon.paint_bounds(content, None);
        top = top.min(y + f64::from(paint.y));
        bottom = bottom.max(y + f64::from(paint.y) + f64::from(paint.height));
    }
    if tree.text_content(id).is_some() {
        let [start, end] = tree.text_ink_interval(root, id, local_rect, scale, fonts, None)?;
        top = top.min(y + f64::from(start));
        bottom = bottom.max(y + f64::from(end));
    }
    Some([top, bottom])
}

#[derive(Debug, Default)]
pub(super) struct ScrollStreamIndex {
    has_scroll: bool,
    index: Option<(u64, u64)>,
    content: (u64, u64),
    stamp: Option<Stamp>,
    port: Option<Port>,
    stack: Vec<(usize, [f64; 2])>,
    bounds: Vec<Rect>,
    bands: Vec<Band>,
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
    pub(crate) fn band_ink_key(&self, id: NodeId) -> (bool, f32) {
        (self.emits_paint_scope(id), self.band_decoration_outset(id))
    }

    fn emits_paint_scope(&self, id: NodeId) -> bool {
        let flags = self.styles.flags[id];
        flags.isolation == Isolation::Isolate
            || flags.opacity < 1.
            || self.styles.preserves_pixel_edges(id)
            || self.styles.clip_path(id).is_some()
            || self.layer_blend_mode(id) != BlendMode::SrcOver
            || self.layer_effect(id).is_some()
            || self.styles.backdrop_blur(id).is_some()
            || (self.styles.clip_axes(id) == [true, false] && !self.children(id).is_empty())
            || self
                .styles
                .decoration(id)
                .is_some_and(|d| d.ring_width > 0.0 && d.ring_color.a > 0.0 && d.ring_offset < 0.0)
    }

    // Reserve the entire ring even when its current ink is transparent. Color
    // changes then have no bearing on the spatial index.
    fn band_decoration_outset(&self, id: NodeId) -> f32 {
        if self.styles.filter_blurs.contains_key(id)
            || self.styles.drop_shadows.contains_key(id)
            || self.styles.backdrop_blurs.contains_key(id)
        {
            return f32::INFINITY;
        }
        self.styles.decoration(id).map_or(0.0, |d| {
            let (shadow, ring) =
                super::super::quad_outsets([d.ring_width, d.ring_offset], 1.0, &d.shadows);
            shadow.max(ring.unwrap_or_default())
        })
    }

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

impl ScrollStreamIndex {
    fn invalidate_stream(&mut self) {
        if let Some(stream) = &mut self.stream {
            stream.paint.signature = None;
        }
    }

    fn release_storage(&mut self) {
        self.stack = Vec::new();
        self.bounds = Vec::new();
        self.bands = Vec::new();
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
        let stack = &mut self.stack;
        stack.clear();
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
            let (rect, origin) =
                node.rect_with_origin(tree, stack.last().map(|&(_, origin)| origin))?;
            if node.end > i + 1 {
                stack.push((node.end, origin));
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

// One rect and at most one band per admitted node. Do not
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
            ranges.content = content;
            ranges.invalidate_stream();
        }
        let index = (
            tree.paint_order_revision(),
            tree.surface_geometry_revision(root),
        );
        if ranges.index == Some(index) {
            return;
        }
        let changed_order = ranges.index.is_none_or(|old| old.0 != index.0);
        ranges.index = Some(index);
        // A large surface may have a port. The scroll path validates it before admission.
        let eager = self
            .nodes
            .first()
            .is_some_and(|n| n.end <= super::MAX_SURFACE_NODES);
        ranges.has_scroll = !eager
            || self
                .nodes
                .iter()
                .any(|node| node.has_children && tree.node_scrolls(node.id));
        if changed_order {
            let sizes = &mut self.subtrees.rich.sizes;
            sizes.clear();
            if eager {
                for (i, node) in self.nodes.iter().enumerate() {
                    if node.cache_candidate {
                        sizes.insert(node.id, node.end - i);
                    }
                }
            }
            if sizes.capacity() > sizes.len().saturating_mul(4) {
                sizes.shrink_to_fit();
            }
        }
        let live = self.nodes.len();
        if !ranges.has_scroll || (live <= super::MAX_NODES && ranges.bounds.len() > live) {
            ranges.release_storage();
            ranges.stamp = None;
        } else {
            trim(&mut ranges.bounds, live);
            trim(&mut ranges.bands, live);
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
            order.subtrees.ranges.release_storage();
            order.subtrees.ranges.stamp = None;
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
        if let Some(order) = self.orders.get_mut(&key) {
            order.disable_culling = !cull;
        }
        extract(self);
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
        if let Some(order) = self.orders.get_mut(&(tree.id(), root)) {
            order.disable_culling = false;
        }
        if self.try_scroll_ranges(tree, root, text, surface, out, update) {
            return self.range_stream(root, tree, out);
        }
        let indexed = self.last_stats.indexed_nodes();
        if let Some(order) = self.orders.get_mut(&(tree.id(), root)) {
            order.subtrees.ranges.invalidate_stream();
        }
        super::super::extract_scroll_draw_list(tree, root, text, self, surface, out, update);
        if self.last_stats.scroll != ScrollPaintPath::Hit {
            self.last_stats.account(
                self.last_stats.visited_nodes(),
                self.last_stats.culled_subtrees(),
                indexed.max(self.last_stats.indexed_nodes()),
            );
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
            // This baseline belongs to the same scroll presentation. Keep the
            // prepared port and its storage alive until the stream is published.
            super::super::extract_draw_list_unobserved(tree, root, text, self, scale, out);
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

#[test]
fn reordered_rows_reuse_local_bands_and_match_a_cold_walk() {
    use crate::{
        NodeStyle,
        layout::{FlexDirection, LayoutPass, Length, Overflow, ViewportMetrics},
        paint::extract_draw_list,
    };
    let mut tree = UiTree::new();
    let root = tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|s| {
            s.flex_direction = FlexDirection::Column;
            s.overflow_y = Overflow::Scroll;
            s.width = Length::Percent(100.);
            s.height = Length::Px(100.);
        }),
    );
    let mut rows = Vec::new();
    for _ in 0..500 {
        let row = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.flex_shrink = 0.;
                    s.height = Length::Px(20.);
                    s.flex_direction = FlexDirection::Row;
                    s.background = fret_render::Color::WHITE;
                }),
            )
            .unwrap();
        rows.push(row);
        for _ in 0..3 {
            tree.spawn_child(
                row,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(20.);
                    s.height = Length::Px(18.);
                }),
            )
            .unwrap();
        }
    }
    let mut cache = PaintCache::new();
    let mut text = TextLayoutCache::new();
    let mut out = DrawList::new();
    let key = (tree.id(), root);
    let mut draw = |tree: &mut UiTree, width, expect_hit| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([width, 100.])));
        extract_draw_list(tree, root, &mut text, &mut cache, 1., &mut out);
        let order = &cache.orders[&key];
        let mut cold = ClipChildBands::default();
        cold.refresh(tree, root, &order.nodes, 1., text.font_scope());
        let actual = &order.bands.groups[&root];
        let expected = &cold.groups[&root];
        assert_eq!(actual.starts, expected.starts);
        assert_eq!(actual.intervals, expected.intervals);
        if expect_hit {
            assert!(
                order.bands.evaluations < cold.evaluations / 10,
                "{} paint evaluations",
                order.bands.evaluations
            );
            assert!(
                tree.hit_band_evaluations() < tree.len() / 10,
                "{} hit evaluations",
                tree.hit_band_evaluations()
            );
        }
        for i in 0..5 {
            let row = tree.children(root)[i];
            assert_eq!(tree.hit_test(root, [75., i as f32 * 20. + 5.]), Some(row));
            assert_eq!(
                tree.hit_test(root, [25., i as f32 * 20. + 5.]),
                Some(tree.children(row)[1])
            );
        }
    };
    draw(&mut tree, 120., false);
    rows.reverse();
    tree.reorder_children(root, &rows).unwrap();
    draw(&mut tree, 120., true);
    draw(&mut tree, 160., true);
    draw(&mut tree, 120., true);
    let leaf = tree.children(rows[3])[0];
    tree.set_paint_transform(leaf, Some(Affine2d::translation([0., -40.])));
    draw(&mut tree, 120., false);
}

#[cfg(test)]
mod local_band_tests {
    use super::*;
    use crate::{
        NodeStyle,
        layout::{FlexDirection, LayoutPass, Length, Overflow, Position, ViewportMetrics},
        text::TextStyle,
    };
    use fret_render::{Icon, IconPath, IconStyle, QuadDecoration};

    fn stroke() -> NodeKind {
        NodeKind::Icon(
            Icon::new([IconPath::new("M0 0H10", IconStyle::Stroke { width: 4. })])
                .with_view_box(Rect::new(0., 0., 10., 10.)),
        )
    }

    struct Scene {
        tree: UiTree,
        root: NodeId,
        row: NodeId,
        leaf: NodeId,
        text: TextLayoutCache,
        order: PaintOrder,
    }

    impl Scene {
        fn new(kind: NodeKind) -> Self {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.flex_direction = FlexDirection::Column;
                    s.overflow_y = Overflow::Scroll;
                    s.width = Length::Percent(100.);
                    s.height = Length::Px(60.);
                }),
            );
            for _ in 0..BAND_THRESHOLD {
                tree.spawn_child(
                    root,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(80.);
                        s.height = Length::Px(20.);
                        s.flex_shrink = 0.;
                    }),
                )
                .unwrap();
            }
            let row = tree.children(root)[2];
            let leaf = tree
                .spawn_child(
                    row,
                    kind,
                    NodeStyle::default().with(|s| {
                        s.width = Length::Px(60.);
                        s.height = Length::Px(20.);
                        s.flex_shrink = 0.;
                    }),
                )
                .unwrap();
            Self {
                tree,
                root,
                row,
                leaf,
                text: TextLayoutCache::new(),
                order: PaintOrder::default(),
            }
        }

        fn layout(&mut self, width: f32, font: f32) {
            let mut view = ViewportMetrics::new([width, 60.]);
            view.root_font_size = font;
            self.tree.layout(
                LayoutPass::new(view)
                    .for_surface(UiSurface::Offscreen {
                        width,
                        height: 60.,
                        scale_factor: 1.,
                    })
                    .with_text(&mut self.text, 1.),
            );
            assert!(self.tree.screen_snap(self.root).is_none());
        }

        fn refresh(&mut self) {
            let order = &mut self.order;
            order.refresh(&self.tree, self.root, &mut Vec::new(), true);
            let fonts = self.text.font_scope();
            order
                .bands
                .refresh(&self.tree, self.root, &order.nodes, 1., fonts);
            let mut cold = ClipChildBands::default();
            cold.refresh(&self.tree, self.root, &order.nodes, 1., fonts);
            assert_eq!(
                order.bands.groups[&self.root].intervals,
                cold.groups[&self.root].intervals
            );
        }

        fn warm(&mut self) {
            self.layout(100., 12.);
            self.refresh();
            assert!(self.order.bands.local.contains_key(&self.row));
        }
    }

    #[test]
    fn fixed_rem_text_recomputes_ink_when_root_font_changes() {
        let mut scene = Scene::new(NodeKind::Text("x".into()));
        scene.text.register_font_bytes(font_test_data::AHEM);
        scene
            .tree
            .set_text_style(
                scene.leaf,
                Some(TextStyle::default().with(|s| {
                    s.font_size = Length::Rem(1.);
                    s.font_family = "Ahem".into();
                })),
            )
            .unwrap();
        scene.warm();
        let bounds = scene.tree.bounds(scene.leaf);
        let before = scene.order.bands.groups[&scene.root].intervals.clone();
        scene.layout(100., 40.);
        assert_eq!(scene.tree.bounds(scene.leaf), bounds);
        scene.refresh();
        assert_ne!(scene.order.bands.groups[&scene.root].intervals, before);
    }

    #[test]
    fn enabling_snap_at_unit_scale_makes_stroked_rows_exceptional() {
        let mut scene = Scene::new(stroke());
        scene.warm();
        assert!(scene.tree.set_screen_pixel_grid(scene.root, 1., [0.; 2]));
        scene.refresh();
        assert_eq!(
            scene.order.bands.groups[&scene.root].intervals.exceptions(),
            &[2]
        );
    }

    #[test]
    fn percentage_padding_changes_ink_inside_an_unchanged_row() {
        let mut scene = Scene::new(NodeKind::Box);
        scene.tree.set_kind(scene.row, stroke()).unwrap();
        scene
            .tree
            .node_mut(scene.row)
            .unwrap()
            .edit_style(|s| s.padding.top = Length::Percent(10.))
            .unwrap();
        scene
            .tree
            .node_mut(scene.leaf)
            .unwrap()
            .edit_style(|s| {
                s.position = Position::Absolute;
                s.inset.top = Length::Px(0.);
                s.inset.left = Some(Length::Px(0.));
                s.height = Length::Px(4.);
            })
            .unwrap();
        scene.warm();
        let bounds = scene.tree.bounds(scene.row);
        let before = scene.order.bands.groups[&scene.root].intervals.clone();
        let content = scene.tree.content_bounds(scene.row);
        let child = scene.tree.local_bounds(scene.leaf);
        scene.layout(150., 12.);
        assert_eq!(scene.tree.bounds(scene.row), bounds);
        assert_eq!(scene.tree.local_bounds(scene.leaf), child);
        assert_ne!(scene.tree.content_bounds(scene.row), content);
        scene.refresh();
        assert_ne!(scene.order.bands.groups[&scene.root].intervals, before);
    }

    #[test]
    fn paint_only_changes_repopulate_local_bands_without_input_or_layout() {
        let mut scene = Scene::new(NodeKind::Box);
        scene.warm();
        for width in [5., 10.] {
            scene
                .tree
                .node_mut(scene.leaf)
                .unwrap()
                .edit_style(|s| {
                    s.decoration = Some(QuadDecoration::default().with(|d| d.ring_width = width));
                })
                .unwrap();
            scene.refresh();
            scene.tree.ink_extent_changed(scene.root);
            scene.refresh();
            // The one cached row and the index owner require no evaluation.
            assert_eq!(scene.order.bands.evaluations, BAND_THRESHOLD - 1);
        }
    }

    #[test]
    fn nested_local_bands_preserve_f64_rounding_parity_across_sibling_invalidation() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.flex_direction = FlexDirection::Column;
                s.overflow_y = Overflow::Scroll;
                s.width = Length::Px(120.);
                s.height = Length::Px(200.);
            }),
        );
        for _ in 0..BAND_THRESHOLD {
            tree.spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(100.);
                    s.height = Length::Px(10.);
                    s.flex_shrink = 0.;
                }),
            )
            .unwrap();
        }
        let row = tree.children(root)[2];
        // Two nested sibling branches inside `row`: `nested` stays cached when
        // `sibling` invalidates `row`. Fractional offsets force `f32` double-rounding
        // to diverge from a single outward quantization in `f64`.
        let nested = tree
            .spawn_child(
                row,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.position = Position::Absolute;
                    s.inset.top = Length::Px(0.2);
                    s.width = Length::Px(40.);
                    s.height = Length::Px(10.);
                }),
            )
            .unwrap();
        let leaf = tree
            .spawn_child(
                nested,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.position = Position::Absolute;
                    s.inset.top = Length::Px(0.1);
                    s.width = Length::Px(20.);
                    s.height = Length::Px(100.);
                }),
            )
            .unwrap();
        let sibling = tree
            .spawn_child(
                row,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(40.);
                    s.height = Length::Px(5.);
                }),
            )
            .unwrap();

        let mut text = TextLayoutCache::new();
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([120., 200.]))
                .for_surface(UiSurface::Offscreen {
                    width: 120.,
                    height: 200.,
                    scale_factor: 1.,
                })
                .with_text(&mut text, 1.),
        );
        // Confirm the chosen fractional geometry actually separates single vs double f32 widening.
        let nested_y = f64::from(tree.local_bounds(nested).unwrap().y);
        let leaf_rect = tree.local_bounds(leaf).unwrap();
        let leaf_bottom = f64::from(leaf_rect.y) + f64::from(leaf_rect.height);
        let row_y = f64::from(tree.local_bounds(row).unwrap().y);
        let single = {
            let v = row_y + nested_y + leaf_bottom;
            let r = v as f32;
            if f64::from(r) < v { r.next_up() } else { r }
        };
        let double = {
            let mid = leaf_bottom as f32;
            let mid = if f64::from(mid) < leaf_bottom {
                mid.next_up()
            } else {
                mid
            };
            let v = row_y + nested_y + f64::from(mid);
            let r = v as f32;
            if f64::from(r) < v { r.next_up() } else { r }
        };
        assert_ne!(single.to_bits(), double.to_bits());

        let mut order = PaintOrder::default();
        let fonts = text.font_scope();
        order.refresh(&tree, root, &mut Vec::new(), true);
        order.bands.refresh(&tree, root, &order.nodes, 1., fonts);
        assert!(order.bands.local.contains_key(&nested));

        // Mutate `sibling` decoration so `row` is invalidated while `nested` hits local cache.
        tree.node_mut(sibling)
            .unwrap()
            .edit_style(|s| {
                s.decoration = Some(QuadDecoration::default().with(|d| d.ring_width = 2.));
            })
            .unwrap();
        tree.ink_extent_changed(sibling);
        order.refresh(&tree, root, &mut Vec::new(), true);
        order.bands.refresh(&tree, root, &order.nodes, 1., fonts);
        // `nested` and `leaf` were skipped via local cache hit; only `row`, `sibling`, and
        // uncached sibling rows were evaluated.
        assert_eq!(order.bands.evaluations, BAND_THRESHOLD + 1);

        let mut cold = ClipChildBands::default();
        cold.refresh(&tree, root, &order.nodes, 1., fonts);
        assert_eq!(
            order.bands.groups[&root].intervals,
            cold.groups[&root].intervals
        );
    }
}
