//! Extracts surface-local paint commands from retained nodes and cached text layout.

use std::{cmp::Reverse, ops::Range};

use fret_render::DrawCmd::{PopClip, PopLayer, PopTransform, PushClip, PushLayer};
use fret_render::{
    Affine2d, BlendMode, BorderColors, BorderWidths, BoxShadow, ClipBox, ClipShape, Color, Corners,
    DamageRegion, DrawCmd, DrawList, Icon, Isolation, QuadDecoration, QuadDecorationView,
    QuadPaint, Rect, SnapMode, TexturePaint,
};
use rustc_hash::FxHashMap;
use smallvec::SmallVec;

use crate::behaviors::{Layer, LayerKind};
use crate::layout::{Display, Edges};
use crate::semantics::SemanticsFlags;
use crate::spatial::{
    PixelGrid, ProjectedBox, ProjectionDomain, ProjectionSpace, RouteClip, TransformSpace,
    snap_world,
};
use crate::text::TextLayoutCache;
use crate::tree::{CornerRadiusMode, TreeId, style::VisualStyle};
use crate::{NodeId, NodeKind, PseudoState, SurfaceMapping, UiTree};

/// 16-byte preorder paint stack frame carrying an enclosing painted box's resolved physical
/// corner radii (`[top_left, top_right, bottom_right, bottom_left]`).
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ConcentricFrame {
    corners: [f32; 4],
}

const _: () = assert!(std::mem::size_of::<ConcentricFrame>() == 16);

impl ConcentricFrame {
    /// Zeroed frame used at surface and portal roots.
    pub const ZERO: Self = Self { corners: [0.0; 4] };

    /// Returns the raw physical corner radii in `[top_left, top_right, bottom_right, bottom_left]` order.
    pub const fn corners(self) -> [f32; 4] {
        self.corners
    }

    /// Captures finite non-negative physical corner radii into a 16-byte stack frame.
    pub fn from_corners(corners: Corners) -> Self {
        let clean = |radius: f32| {
            if radius.is_finite() {
                radius.max(0.0)
            } else {
                0.0
            }
        };
        Self {
            corners: [
                clean(corners.top_left),
                clean(corners.top_right),
                clean(corners.bottom_right),
                clean(corners.bottom_left),
            ],
        }
    }

    /// Returns the enclosing box's resolved corners verbatim (`.parent_radius`).
    pub const fn to_corners(self) -> Corners {
        Corners {
            top_left: self.corners[0],
            top_right: self.corners[1],
            bottom_right: self.corners[2],
            bottom_left: self.corners[3],
        }
    }

    /// Computes `.concentric` child corner radii from the enclosing box's borders and padding:
    /// `max(0.0, parent_corner - min(border_h + pad_h, border_v + pad_v))` per corner.
    pub fn concentric(self, border: BorderWidths, padding: Edges<f32>) -> Corners {
        self.deduct(Self::deductions(border, padding))
    }

    pub(crate) fn deductions(border: BorderWidths, padding: Edges<f32>) -> [f32; 4] {
        let [bl, br, bt, bb] = border.sanitized().0;
        let clean = |value: f32| {
            if value.is_finite() {
                value.max(0.0)
            } else {
                0.0
            }
        };
        let [pl, pr, pt, pb] = [
            clean(padding.left),
            clean(padding.right),
            clean(padding.top),
            clean(padding.bottom),
        ];
        [
            (bl + pl).min(bt + pt),
            (br + pr).min(bt + pt),
            (br + pr).min(bb + pb),
            (bl + pl).min(bb + pb),
        ]
    }

    pub(crate) fn deduct(mut self, deductions: [f32; 4]) -> Corners {
        for (corner, deduction) in self.corners.iter_mut().zip(deductions) {
            *corner = (*corner - deduction).max(0.0);
        }
        self.to_corners()
    }
}

fn resolve_concentric_corners(
    tree: &UiTree,
    id: NodeId,
    parent_frame: Option<ConcentricFrame>,
) -> Corners {
    if let Some(&corners) = tree.frozen_corners.get(id) {
        return corners;
    }
    let mode = tree.corner_radius_mode(id);
    if mode == CornerRadiusMode::Explicit {
        return tree.styles.resolved_corners(id, tree.layout.direction(id));
    }
    let Some(parent) = tree.concentric_parent(id) else {
        return tree.resolved_corners(id);
    };
    let Some(frame) = parent_frame else {
        return tree.resolved_corners(id);
    };
    let mut corners = if mode == CornerRadiusMode::Concentric {
        frame.deduct(tree.corner_deductions(parent))
    } else {
        frame.to_corners()
    };
    if let Some([tl, tr, br, bl]) = tree.derived_corner_overrides(id) {
        corners.top_left = tl.unwrap_or(corners.top_left);
        corners.top_right = tr.unwrap_or(corners.top_right);
        corners.bottom_right = br.unwrap_or(corners.bottom_right);
        corners.bottom_left = bl.unwrap_or(corners.bottom_left);
    }
    corners
}

fn resolve_concentric_smoothing(tree: &UiTree, id: NodeId, parent_smoothing: Option<f32>) -> f32 {
    if let Some(&smoothing) = tree.frozen_corner_smoothing.get(id) {
        return smoothing;
    }
    if let Some(&smoothing) = tree.styles.corner_smoothing(id) {
        return smoothing;
    }
    if tree.corner_radius_mode(id) == CornerRadiusMode::Explicit {
        return 0.0;
    }
    if tree.concentric_parent(id).is_none() {
        return 0.0;
    }
    parent_smoothing.unwrap_or_else(|| tree.resolved_corner_smoothing(id))
}

mod damage;
mod focus_ring;
mod isolation;
mod sprites;
mod stats;
mod subtree_cache;
mod text_runs;
#[cfg(any(test, feature = "test-support"))]
mod verify;
pub use damage::PaintBoundsCache;
use damage::{PaintDamage, PaintKey};
use focus_ring::FocusClip;
use isolation::Footprints;
pub(crate) use sprites::AtlasSpritePaint;
pub use stats::{
    FullDamageReason, PaintDamagePath, PaintExtractionStats, ScrollPaintFallback, ScrollPaintPath,
    SubtreeMissReason,
};
use subtree_cache::{
    Capture, FrameInputs, InheritedPaint, Outcome, ProbeContext, RichCache, Stamp, SubtreeCache,
    supports_rich,
};
pub use text_runs::{TextGlyphRun, inspect_text_runs};
#[cfg(any(test, feature = "test-support"))]
use verify::Verifier;

type TextPaintSpans = Vec<(NodeId, Range<usize>)>;

#[derive(Default)]
struct ExtractionHooks<'a> {
    overlay: Option<&'a mut dyn PaintOverlay>,
    text_spans: Option<&'a mut TextPaintSpans>,
    scroll_paint: Option<&'a mut ScrollPaint>,
    scroll_anchors: &'a [ScrollGroup],
}

impl ExtractionHooks<'_> {
    fn text_start(&self, out: &DrawList) -> Option<(usize, usize)> {
        self.text_spans
            .is_some()
            .then(|| (out.commands().len(), out.glyphs().len()))
    }

    fn record_text(&mut self, node: NodeId, start: Option<(usize, usize)>, out: &DrawList) {
        if let Some((spans, (command, glyph))) = self.text_spans.as_deref_mut().zip(start)
            && out.glyphs().len() > glyph
        {
            spans.push((node, command..out.commands().len()));
        }
    }
}

#[derive(Debug)]
enum Visit {
    Node(NodeId, (i32, bool, usize)),
    Exit(usize, usize),
}

/// Reusable paint extraction state owned by the caller.
///
/// Keep it across frames alongside the draw list and text cache. Paint orders are
/// retained separately for each tree and root, and refreshed when their tree's
/// paint order revision changes.
#[derive(Debug, Default)]
pub struct PaintCache {
    orders: FxHashMap<(TreeId, NodeId), PaintOrder>,
    removals: FxHashMap<TreeId, crate::RemovalCursor>,
    previews: PreviewCache,
    stack: Vec<Visit>,
    scopes: Vec<PaintScope>,
    cursors: Vec<subtree_cache::ranges::ClipCursor>,
    focus_clips: Vec<FocusClip>,
    concentric: Vec<ConcentricFrame>,
    scrims: Vec<ModalScrim>,
    backdrops: Vec<BackdropEffect>,
    scrim_regions: Vec<ScrimRegion>,
    footprints: Footprints,
    damage: Option<Box<PaintDamage>>,
    scroll: Option<Box<ScrollPaint>>,
    last_extracted: Option<(TreeId, NodeId)>,
    last_stats: PaintExtractionStats,
    retained: Option<RetainedFrame>,
    retained_culled: usize,
    #[cfg(any(test, feature = "test-support"))]
    verifier: Option<Box<Verifier>>,
    #[cfg(any(test, feature = "test-support"))]
    bypass_subtrees: bool,
}

impl PaintCache {
    /// Creates an empty reusable paint cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns attribution for the last extraction (including offset-only scroll frames).
    pub fn last_stats(&self) -> PaintExtractionStats {
        self.last_stats
    }

    /// Checks the emitted stream and damage against an independent, uncached extraction.
    /// This diagnostic deliberately allocates and does not invoke caller overlays twice.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_verify_cache(&mut self, enabled: bool) {
        if enabled {
            self.verifier.get_or_insert_with(Box::default);
        } else {
            self.verifier = None;
        }
    }

    fn prune_removed(&mut self, tree: &UiTree, requested: NodeId) {
        let owner = tree.id();
        if let Some(cursor) = self.removals.get_mut(&owner) {
            if let Ok(removed) = tree.drain_removals(cursor) {
                for node in removed.filter(|&node| node != requested) {
                    let key = (owner, node);
                    self.orders.remove(&key);
                    if let Some(damage) = &mut self.damage {
                        damage.forget_surface(key);
                    }
                }
            } else {
                // Preserve the requested root's old damage even if it has retired.
                self.retain_surfaces(|(id, node)| {
                    id != owner || node == requested || tree.kind(node).is_some()
                });
            }
        } else {
            let before = self.removals.len();
            self.removals.retain(|_, cursor| cursor.is_live());
            if self.removals.len() != before {
                let removals = &self.removals;
                self.orders.retain(|(id, _), _| removals.contains_key(id));
                if let Some(damage) = &mut self.damage {
                    damage.prune_dead_trees(|id| removals.contains_key(&id));
                }
            }
            self.removals.insert(owner, tree.removal_cursor());
        }
    }

    fn retain_surfaces(&mut self, keep: impl Fn((TreeId, NodeId)) -> bool) {
        self.orders.retain(|&key, _| keep(key));
        if let Some(damage) = &mut self.damage {
            damage.retain_surfaces(keep);
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    fn verify_scroll(
        &mut self,
        tree: &UiTree,
        root: NodeId,
        text: &mut TextLayoutCache,
        surface: fret_render::UiSurface,
        list: &DrawList,
        scroll: &ScrollPaint,
    ) {
        if let Some(verify) = &mut self.verifier {
            verify.check_scroll(tree, root, text, surface, list, scroll);
        }
    }

    /// Enables damage tracking for subsequent extractions. Each tree and root starts with
    /// [`DamageRegion::FULL`] on its first extraction.
    pub fn enable_damage_tracking(&mut self) {
        self.damage.get_or_insert_with(Box::default);
    }

    /// Disables incremental per-command damage tracking and drops retained damage snapshots.
    /// Subsequent [`Self::damage_region`] calls return [`DamageRegion::FULL`] until re-enabled.
    pub fn disable_damage_tracking(&mut self) {
        self.damage = None;
    }

    /// Reports whether incremental damage tracking is currently enabled on this cache.
    pub const fn is_damage_tracking_enabled(&self) -> bool {
        self.damage.is_some()
    }

    /// Returns the `(TreeId, NodeId)` surface written by the last extraction on this cache, if any.
    pub const fn last_extracted_surface(&self) -> Option<(TreeId, NodeId)> {
        self.last_extracted
    }

    #[cfg(test)]
    pub(crate) fn forgotten_surface_count(&self) -> usize {
        self.damage
            .as_ref()
            .map_or(0, |damage| damage.forgotten_len())
    }

    /// Returns the last extraction's damage in the draw list's surface-local logical pixels.
    /// Returns [`DamageRegion::FULL`] until an extraction is tracked. Callers that reuse a draw
    /// list between extractions use [`DamageRegion::EMPTY`] for that frame. Callers account for
    /// target recreation and changes outside the list, such as new pixels under a texture ID.
    pub fn damage_region(&self) -> DamageRegion {
        self.damage
            .as_ref()
            .map_or(DamageRegion::FULL, |state| state.region())
    }
}

const SCROLL_OVERSCAN: f32 = 256.0;

/// The host's invalidation for a scroll-aware paint frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScrollPaintUpdate {
    /// The scene, paint resources or layout may have changed.
    Rebuild,
    /// Only the visual scroll offsets changed since the preceding extraction.
    /// Include layout, virtual-window changes, paint animations, hover and host paint
    /// invalidations in `Rebuild`, even when they occurred during a scroll gesture.
    OffsetsOnly,
}

/// The selected draw stream for this frame. Pass the fields of `Scroll` to the
/// renderer's scroll-aware prepare entry point. `Visible` is an ordinary draw list
/// and supports all shared render backends and compositing features.
#[derive(Debug, Clone, Copy)]
pub enum ScrollDrawList<'a> {
    /// Ordinary visible draw stream for the current scroll offsets.
    Visible(&'a DrawList),
    /// Scroll-aware stream with overscanned content and separate current transforms.
    Scroll {
        /// Draw stream with command slots for the current scroll translations.
        list: &'a DrawList,
        /// Command indices of scroll transforms and their current logical translations.
        offsets: &'a [(usize, [f32; 2])],
    },
}

#[derive(Debug, Default)]
struct ScrollPaint {
    groups: Vec<ScrollGroup>,
    offsets: Vec<(usize, [f32; 2])>,
    signature: Option<ScrollPaintSignature>,
    unsupported: Option<ScrollPaintFallback>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ScrollPaintSignature {
    tree: TreeId,
    root: NodeId,
    surface: fret_render::UiSurface,
    mapping: Option<SurfaceMapping>,
    list: fret_render::DrawListCacheKey,
    order: u64,
    layout: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ScrollGroup {
    node: NodeId,
    anchor: [f32; 2],
    axes: [bool; 2],
}

impl ScrollPaint {
    fn update_offsets(&mut self, tree: &UiTree, scale: f32) -> bool {
        for (group, (_, translation)) in self.groups.iter().zip(&mut self.offsets) {
            let offset = tree.visual_scroll_offset(group.node);
            if (0..2).any(|axis| {
                let delta = (offset[axis] - group.anchor[axis]) * scale;
                !delta.is_finite()
                    || delta.abs() > SCROLL_OVERSCAN
                    || (!group.axes[axis] && offset[axis] != 0.0)
            }) {
                return false;
            }
            *translation = offset.map(|value| -value);
        }
        true
    }

    fn draw_list<'a>(&'a self, list: &'a DrawList) -> ScrollDrawList<'a> {
        ScrollDrawList::Scroll {
            list,
            offsets: &self.offsets,
        }
    }

    fn rebuild_reason(
        &self,
        update: ScrollPaintUpdate,
        signature: ScrollPaintSignature,
        fonts: fret_render::FontScope,
    ) -> Option<ScrollPaintFallback> {
        use ScrollPaintFallback as Reason;
        if update == ScrollPaintUpdate::Rebuild {
            return Some(Reason::RebuildRequested);
        }
        let Some(previous) = self.signature else {
            return Some(Reason::FirstExtraction);
        };
        if (
            previous.tree,
            previous.root,
            previous.surface,
            previous.mapping,
        ) != (
            signature.tree,
            signature.root,
            signature.surface,
            signature.mapping,
        ) {
            Some(Reason::ScaleOrSurfaceChanged)
        } else if previous.order != signature.order {
            Some(Reason::DirtyOrder)
        } else if previous.layout != signature.layout {
            Some(Reason::DirtyLayout)
        } else if signature.list.font_scope() != fonts {
            Some(Reason::FontScopeChanged)
        } else if previous.list != signature.list {
            Some(Reason::DrawListChanged)
        } else {
            None
        }
    }
}

#[derive(Debug, Copy, Clone, PartialEq)]
struct RetainedFrame {
    window_focused: bool,
    owner: (TreeId, NodeId),
    inputs: FrameInputs,
    paint: u64,
    layout: u64,
    list: fret_render::DrawListCacheKey,
}

#[derive(Debug, Default)]
struct PaintOrder {
    root_order: u64,
    bands: subtree_cache::ranges::ClipChildBands,
    disable_culling: bool,
    revision: Option<u64>,
    nodes: Vec<PaintNode>,
    // Reused scratch only needed when large, indexed subtrees change position.
    previous: Vec<PaintNode>,
    #[cfg(test)]
    eligibility_checks: usize,
    subtrees: SubtreeCache,
}

#[derive(Debug, Default)]
struct PreviewCache {
    orders: Vec<((TreeId, NodeId), PaintOrder)>,
    active: Vec<ActivePreview>,
}

#[derive(Debug)]
struct ActivePreview {
    order: usize,
    anchor: NodeId,
    space: ProjectionSpace,
    includes_root: bool,
}

impl PreviewCache {
    fn refresh(&mut self, tree: &UiTree, root: NodeId, stack: &mut Vec<Visit>) {
        self.active.clear();
        let mut used = 0;
        for (subtree, anchor, space, includes_root) in tree.drag_subtree_previews(root) {
            let key = (tree.id(), subtree);
            let index = self.orders[..used]
                .iter()
                .position(|(cached, _)| *cached == key)
                .unwrap_or_else(|| {
                    if let Some(offset) = self.orders[used..]
                        .iter()
                        .position(|(cached, _)| *cached == key)
                    {
                        self.orders.swap(used, used + offset);
                    } else if let Some((cached, order)) = self.orders.get_mut(used) {
                        *cached = key;
                        order.revision = None;
                    } else {
                        self.orders.push((key, PaintOrder::default()));
                    }
                    let index = used;
                    used += 1;
                    self.orders[index].1.refresh(tree, subtree, stack, false);
                    index
                });
            if !self.orders[index].1.nodes.is_empty() {
                self.active.push(ActivePreview {
                    order: index,
                    anchor,
                    space,
                    includes_root,
                });
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct DeferredOutline {
    node: NodeId,
    bounds: Rect,
    corners: Corners,
    corner_smoothing: f32,
    ring_width: f32,
    ring_offset: f32,
    ring_color: Color,
    opacity: f32,
}

#[derive(Debug)]
struct PaintScope {
    end: usize,
    pops: [bool; 6],
    extra_clips: u16,
    parent: PaintContext,
    outline: Option<DeferredOutline>,
    overlay: Option<PaintOverlayContext>,
}

#[derive(Debug, Clone, Copy)]
struct PaintContext {
    opacity: f32,
    clip: Option<Rect>,
    focus_clip_count: usize,
    concentric_depth: usize,
    concentric_smoothing: Option<f32>,
    space: ProjectionSpace,
    subpixel: bool,
    layout_origin: Option<[f64; 2]>,
    scroll_group: bool,
}

#[derive(Debug, Clone, Copy)]
struct PaintNode {
    id: NodeId,
    end: usize,
    has_children: bool,
    cache_candidate: bool,
}

impl PaintNode {
    #[inline]
    fn rect(self, tree: &UiTree, layout_origin: Option<[f64; 2]>) -> Option<Rect> {
        self.rect_with_origin(tree, layout_origin)
            .map(|(bounds, _)| bounds)
    }

    #[inline]
    fn rect_with_origin(
        self,
        tree: &UiTree,
        layout_origin: Option<[f64; 2]>,
    ) -> Option<(Rect, [f64; 2])> {
        match layout_origin {
            Some(origin) => {
                if let Some(bounds) = tree.exit_snapshot_bounds(self.id) {
                    return Some((bounds, [f64::from(bounds.x), f64::from(bounds.y)]));
                }
                let local = tree.local_bounds(self.id)?;
                let exact = [
                    origin[0] + f64::from(local.x),
                    origin[1] + f64::from(local.y),
                ];
                Some((
                    Rect {
                        x: exact[0] as f32,
                        y: exact[1] as f32,
                        ..local
                    },
                    exact,
                ))
            }
            None => tree.bounds_with_origin(self.id),
        }
    }
}

impl PaintOrder {
    fn refresh(&mut self, tree: &UiTree, root: NodeId, stack: &mut Vec<Visit>, layers: bool) {
        let revision = Some(tree.paint_order_revision());
        if self.revision == revision {
            return;
        }

        stack.clear();
        // Compare the root preorder (including subtree boundaries) as it is
        // overwritten. Opening a separate layer only changes the suffix.
        let old_end = self.nodes.first().map_or(0, |node| node.end);
        let mut root_end = None;
        let mut len = 0;
        let mut same = true;
        let previous_order = self.revision.replace(tree.paint_order_revision());
        #[cfg(test)]
        {
            self.eligibility_checks = 0;
        }
        let revisions =
            (old_end > subtree_cache::MAX_SURFACE_NODES).then(|| tree.paint_band_revisions());
        if tree.has_presentation_flag(root, SemanticsFlags::HIDDEN) {
            self.nodes.clear();
            return;
        }
        if layers {
            stack.extend(tree.surface_layers(root).rev().filter_map(|layer| {
                (layer.root != root).then_some(Visit::Node(layer.root, (0, false, 0)))
            }));
        }
        stack.push(Visit::Node(root, (0, false, 0)));
        while let Some(visit) = stack.pop() {
            let id = match visit {
                Visit::Node(id, _) => id,
                Visit::Exit(start, previous_end) => {
                    self.nodes[start].end = len;
                    if root_end.is_none() {
                        same &= previous_end == len;
                    }
                    if start == 0 {
                        root_end = Some(len);
                    }
                    continue;
                }
            };
            // A registered span covers visibility, order and topology. Preserve
            // the old preorder before a permutation overwrites any source rows.
            if let Some(revisions) = &revisions
                && root_end.is_none()
                && len != 0
            {
                if self.previous.is_empty() && len < old_end && self.nodes[len].id != id {
                    self.previous.extend_from_slice(&self.nodes[..old_end]);
                }
                let source = if self.previous.is_empty() {
                    &self.nodes
                } else {
                    &self.previous
                };
                if let Some(old) = self.bands.span(previous_order, id, revisions)
                    && old < old_end
                    && source[old].id == id
                {
                    if self.previous.is_empty() && old == len {
                        len = source[old].end;
                        continue;
                    }
                    if !self.previous.is_empty() {
                        // Rebase subtree ends without visiting descendants or reading styles.
                        let span = &self.previous[old..self.previous[old].end];
                        self.nodes.truncate(len);
                        self.nodes.extend(span.iter().map(|node| PaintNode {
                            end: len + (node.end - old),
                            cache_candidate: false,
                            ..*node
                        }));
                        len += span.len();
                        same = false;
                        continue;
                    }
                }
            }
            #[cfg(test)]
            {
                self.eligibility_checks += 1;
            }
            if !tree.eligibility(id).is_painted() {
                continue;
            }
            let start = len;
            len += 1;
            let has_children = !tree.children(id).is_empty();
            let node = PaintNode {
                id,
                end: start + 1,
                has_children,
                cache_candidate: false,
            };
            let previous_end = if let Some(previous) = self.nodes.get_mut(start) {
                if root_end.is_none() {
                    same &= previous.id == id && previous.has_children == has_children;
                }
                std::mem::replace(previous, node).end
            } else {
                if root_end.is_none() {
                    same = false;
                }
                self.nodes.push(node);
                0
            };
            if !has_children {
                if start == 0 {
                    root_end = Some(len);
                }
                continue;
            }
            stack.push(Visit::Exit(start, previous_end));
            let start = stack.len();
            let mut previous_key = (Reverse(i32::MAX), false);
            let mut sorted = true;
            let children = tree.inline_children(id).rev().enumerate();
            stack.extend(children.map(|(sibling, child)| {
                let z = tree.styles.flags[child].z_index;
                let exiting = tree.is_exit_snapshot_root(child);
                let key = (Reverse(z), exiting);
                sorted &= key >= std::mem::replace(&mut previous_key, key);
                Visit::Node(child, (z, exiting, sibling))
            }));
            if !sorted {
                stack[start..].sort_unstable_by_key(|visit| match *visit {
                    Visit::Node(_, (z, exiting, sibling)) => (Reverse(z), exiting, sibling),
                    Visit::Exit(..) => unreachable!("sorting only siblings"),
                });
            }
        }
        self.nodes.truncate(len);
        self.previous.clear();
        if self.previous.capacity() > len.saturating_mul(4) {
            self.previous.shrink_to_fit();
        }
        let root_end = root_end.unwrap_or(0);
        if !same || old_end != root_end {
            self.root_order = tree.paint_order_revision();
        }
        if layers && self.nodes.first().is_some_and(|node| node.id == root) {
            SubtreeCache::select(&mut self.nodes[..root_end]);
        }
    }
}

/// Per-extraction custom paint, called after the node's inline children and before its siblings.
/// The overlay inherits ancestor clips, the node transform and group compositing, but not the
/// node's child clip or scroll offset. It has no effect on layout, hit testing or semantics.
pub trait PaintOverlay {
    /// Returns a conservative footprint in the same draw-coordinate space as `bounds`, or `None`
    /// for nodes with no overlay. This query can be repeated and must stay consistent throughout
    /// extraction so group-opacity analysis uses the same geometry as the painter.
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect>;

    /// Appends commands within the declared footprint, with any clip/layer/transform pushes
    /// balanced before returning. Apply `context.opacity` to the appended content once.
    fn paint(&mut self, tree: &UiTree, context: PaintOverlayContext, out: &mut DrawList);

    /// Appends commands with access to the surface's [`TextLayoutCache`] for shaped glyphs.
    /// Defaults to forwarding to [`Self::paint`]. Overlays emitting glyphs into retained
    /// sub-[`DrawList`]s must stamp `text_cache.font_scope()` on those buffers before replay.
    fn paint_with_text(
        &mut self,
        tree: &UiTree,
        context: PaintOverlayContext,
        text_cache: &mut TextLayoutCache,
        out: &mut DrawList,
    ) {
        let _ = text_cache;
        self.paint(tree, context, out);
    }
}

/// Paint state for one overlay in the existing surface draw stream.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct PaintOverlayContext {
    /// Node at whose overlay insertion point the callback runs.
    pub node: NodeId,
    /// Node rectangle before the transforms already on the command stack.
    pub bounds: Rect,
    /// Folded paint opacity; `1.0` inside an isolated layer which applies the fade.
    pub opacity: f32,
    /// Resolved physical-to-logical surface scale factor for crisp pixel & glyph layout.
    pub scale_factor: f32,
}

/// Append-only drawing surface for editor layers. Coordinates and damage are relative
/// to the enclosing overlay, before any transforms already on the host's stack.
pub struct EditorPaintContext<'a> {
    out: &'a mut DrawList,
    scope: fret_render::FontScope,
    state: EditorPaintState,
    footprint: Option<Rect>,
    parent_footprint: Option<&'a mut Option<Rect>>,
}

#[derive(Clone, Copy)]
struct EditorPaintState {
    clip: Rect,
    opacity: f32,
    transform: Affine2d,
}

struct EditorPaintGuard<'a> {
    out: &'a mut DrawList,
    pop: Option<DrawCmd>,
}

impl Drop for EditorPaintGuard<'_> {
    fn drop(&mut self) {
        if let Some(pop) = self.pop.take() {
            self.out.push(pop);
        }
    }
}

impl Drop for EditorPaintContext<'_> {
    fn drop(&mut self) {
        if let Some(parent) = self.parent_footprint.take() {
            *parent = self.footprint;
        } else {
            self.out.push(PopClip);
        }
    }
}

impl<'a> EditorPaintContext<'a> {
    /// Installs a mandatory outer clip. An empty list adopts the supplied scope.
    /// A populated list keeps its scope and rejects incompatible text.
    pub fn new(
        out: &'a mut DrawList,
        font_scope: fret_render::FontScope,
        clip_bounds: Rect,
        opacity: f32,
    ) -> Self {
        if out.commands().is_empty() && out.glyphs().is_empty() {
            out.set_font_scope(font_scope);
        }
        let clip = if isolation::has_area(clip_bounds) {
            clip_bounds
        } else {
            Rect::default()
        };
        out.push(PushClip(ClipShape::Box(ClipBox::rect(clip))));
        Self {
            out,
            scope: font_scope,
            state: EditorPaintState {
                clip,
                opacity: paint_opacity(opacity),
                transform: Affine2d::IDENTITY,
            },
            footprint: None,
            parent_footprint: None,
        }
    }

    /// Inherits the active list's font scope and the overlay's bounds and folded opacity.
    pub fn from_overlay(out: &'a mut DrawList, overlay: PaintOverlayContext) -> Self {
        Self::new(out, out.font_scope(), overlay.bounds, overlay.opacity)
    }

    /// Union of visible primitive bounds in the outer coordinate system.
    pub fn footprint(&self) -> Option<Rect> {
        self.footprint
    }

    fn record(&mut self, bounds: Rect, alpha: f32) -> bool {
        if self.state.opacity <= 0.0 || alpha <= 0.0 || !isolation::has_area(bounds) {
            return false;
        }
        let Some(area) = self
            .state
            .clip
            .intersection(self.state.transform.bounds(bounds))
        else {
            return false;
        };
        self.footprint = Some(
            self.footprint
                .and_then(|r| r.bounding_union(area))
                .unwrap_or(area),
        );
        true
    }

    /// Fills a rectangle.
    pub fn fill_rect(&mut self, rect: Rect, color: Color) {
        self.rounded_rect(rect, 0.0, color);
    }

    /// Fills a rectangle with uniform corner radii.
    pub fn rounded_rect(&mut self, rect: Rect, radius: f32, color: Color) {
        if self.record(rect, color.a) {
            self.out.push_quad(
                rect,
                color,
                BorderWidths::default(),
                self.state.opacity,
                QuadPaint::default().with(|p| p.corners = Corners::all(radius.max(0.0))),
            );
        }
    }

    /// Strokes the inside of a rectangle.
    pub fn stroke_rect(&mut self, rect: Rect, width: f32, color: Color) {
        self.stroke_rounded_rect(rect, 0., width, color);
    }

    /// Strokes the inside of a rounded rectangle, preserving the outer radius.
    pub fn stroke_rounded_rect(&mut self, rect: Rect, radius: f32, width: f32, color: Color) {
        if width.is_finite() && width > 0.0 && self.record(rect, color.a) {
            self.out.push_quad(
                rect,
                Color::TRANSPARENT,
                BorderWidths::all(width),
                self.state.opacity,
                QuadPaint::default().with(|p| {
                    p.border_color = color;
                    p.corners = Corners::all(radius.max(0.));
                }),
            );
        }
    }

    /// Draws a text underline using the shared procedural quad patterns.
    /// The input height is the stroke thickness before pattern expansion.
    pub fn decoration_underline(
        &mut self,
        mut rect: Rect,
        color: Color,
        style: crate::TextDecorationStyle,
    ) {
        if rect.height <= 0.0 {
            return;
        }
        if style == crate::TextDecorationStyle::Solid {
            return self.fill_rect(rect, color);
        }
        let pattern = style.pattern_for_line(&mut rect);
        if self.record(rect, color.a) {
            self.out
                .push_underline_quad(rect, color, self.state.opacity, pattern);
        }
    }

    pub(crate) fn check_scope(
        &self,
        scope: fret_render::FontScope,
    ) -> Result<(), crate::text::ParagraphPaintError> {
        if scope != self.scope || scope != self.out.font_scope() {
            return Err(crate::text::ParagraphPaintError::FontScopeMismatch);
        }
        Ok(())
    }

    /// Appends glyphs after checking both the layer and list font namespaces and revisions.
    /// Without access to raster ink bounds, glyph damage conservatively covers the active clip.
    pub fn push_glyph_run_checked(
        &mut self,
        scope: fret_render::FontScope,
        glyphs: &[fret_render::PositionedGlyph],
        origin: [f32; 2],
        color: Color,
        is_private: bool,
    ) -> Result<(), crate::text::ParagraphPaintError> {
        self.push_glyph_run_checked_with_flags(
            scope,
            glyphs,
            origin,
            color,
            is_private,
            Default::default(),
        )
    }

    pub(crate) fn push_glyph_run_checked_with_flags(
        &mut self,
        scope: fret_render::FontScope,
        glyphs: &[fret_render::PositionedGlyph],
        origin: [f32; 2],
        color: Color,
        is_private: bool,
        flags: fret_render::GlyphRunFlags,
    ) -> Result<(), crate::text::ParagraphPaintError> {
        use fret_render::GlyphRunSource;
        self.check_scope(scope)?;
        let clip = self.state.clip;
        if glyphs.is_empty() || !isolation::has_area(clip) || color.a * self.state.opacity <= 0.0 {
            return Ok(());
        }
        let source = self.out.append_glyphs_at(glyphs, origin);
        let source = match source {
            GlyphRunSource::Text { start, count } if is_private => {
                GlyphRunSource::PrivateText { start, count }
            }
            other => other,
        };
        self.out.push_glyph_pass_with_flags(
            source,
            color.modulate_alpha(self.state.opacity),
            [0.0; 2],
            0.0,
            flags,
        );
        self.footprint = Some(
            self.footprint
                .and_then(|r| r.bounding_union(clip))
                .unwrap_or(clip),
        );
        Ok(())
    }

    /// Appends a vector icon fitted to its bounds.
    pub fn push_icon(&mut self, icon: &Icon, bounds: Rect, color: Color) {
        if self.record(icon.paint_bounds(bounds, None), color.a) {
            self.out
                .push_icon(icon, bounds, color.modulate_alpha(self.state.opacity));
        }
    }

    fn scoped<R>(
        &mut self,
        state: EditorPaintState,
        pop: Option<DrawCmd>,
        draw: impl FnOnce(&mut EditorPaintContext<'_>) -> R,
    ) -> R {
        let guard = EditorPaintGuard { out: self.out, pop };
        let mut inner = EditorPaintContext {
            out: guard.out,
            scope: self.scope,
            state,
            footprint: self.footprint,
            parent_footprint: Some(&mut self.footprint),
        };
        draw(&mut inner)
    }

    /// Intersects the current clip with a local rounded rectangle until the callback exits.
    pub fn with_clip<R>(
        &mut self,
        rect: Rect,
        radius: f32,
        draw: impl FnOnce(&mut EditorPaintContext<'_>) -> R,
    ) -> R {
        let rect = if isolation::has_area(rect) {
            rect
        } else {
            Rect::default()
        };
        let clip = self
            .state
            .clip
            .intersection(self.state.transform.bounds(rect))
            .unwrap_or_default();
        self.out.push(PushClip(ClipShape::Box(ClipBox::new(
            rect,
            Corners::all(radius.max(0.0)),
        ))));
        self.scoped(EditorPaintState { clip, ..self.state }, Some(PopClip), draw)
    }

    /// Appends a local transform for the duration of the callback.
    pub fn with_transform<R>(
        &mut self,
        transform: Affine2d,
        draw: impl FnOnce(&mut EditorPaintContext<'_>) -> R,
    ) -> R {
        let state = EditorPaintState {
            transform: self.state.transform.compose(transform),
            ..self.state
        };
        self.out.push_transform(transform.matrix());
        self.scoped(state, Some(PopTransform), draw)
    }

    /// Multiplies per-primitive opacity until the callback exits, without isolating a layer.
    pub fn with_opacity<R>(
        &mut self,
        alpha: f32,
        draw: impl FnOnce(&mut EditorPaintContext<'_>) -> R,
    ) -> R {
        let opacity = self.state.opacity * paint_opacity(alpha);
        self.scoped(
            EditorPaintState {
                opacity,
                ..self.state
            },
            None,
            draw,
        )
    }
}
impl std::fmt::Debug for EditorPaintContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EditorPaintContext")
            .field("scope", &self.scope)
            .field("footprint", &self.footprint)
            .finish_non_exhaustive()
    }
}

/// Extracts and observes a draw list inside an optional profiling scope.
pub fn extract_profiled(
    tree: &UiTree,
    root: NodeId,
    text_cache: &mut TextLayoutCache,
    paint_cache: &mut PaintCache,
    scale_factor: f32,
    out: &mut DrawList,
    profiler: Option<&mut dyn fret_render::ProfilerSink>,
) {
    let _guard = fret_render::ProfileGuard::new(profiler, fret_render::ProfileSpan::Extract);
    extract_draw_list(tree, root, text_cache, paint_cache, scale_factor, out)
}

/// Rebuilds the visible command stream using the layout already computed for `root`.
/// Sibling subtrees paint in ascending `z_index`, with insertion order breaking ties.
/// Reuse `paint_cache` across frames. Paint order is cached, while bounds, colors, and
/// glyphs use the current node data and reuse draw-list capacity and cached glyph runs.
pub fn extract_draw_list(
    tree: &UiTree,
    root: NodeId,
    text_cache: &mut TextLayoutCache,
    paint_cache: &mut PaintCache,
    scale_factor: f32,
    out: &mut DrawList,
) {
    extract_draw_list_unobserved(tree, root, text_cache, paint_cache, scale_factor, out);
    tree.observe_frame(out);
}

/// Enables tracking, extracts and observes the frame, and returns its logical damage.
/// Reuse `paint_cache` with the target to compare subsequent frames.
pub fn extract_draw_list_with_damage(
    tree: &UiTree,
    root: NodeId,
    text_cache: &mut TextLayoutCache,
    paint_cache: &mut PaintCache,
    scale_factor: f32,
    out: &mut DrawList,
) -> DamageRegion {
    paint_cache.enable_damage_tracking();
    extract_draw_list(tree, root, text_cache, paint_cache, scale_factor, out);
    paint_cache.damage_region()
}

/// Extracts the same commands as [`extract_draw_list`] without observing the frame or
/// draining pending frame statistics.
pub fn extract_draw_list_unobserved(
    tree: &UiTree,
    root: NodeId,
    text_cache: &mut TextLayoutCache,
    paint_cache: &mut PaintCache,
    scale_factor: f32,
    out: &mut DrawList,
) {
    extract::<false>(
        tree,
        root,
        text_cache,
        paint_cache,
        scale_factor,
        out,
        ExtractionHooks::default(),
    );
}

/// Extracts a reusable overscanned stream for static, non-virtual 2D scroll views.
/// The caller owns invalidation and supplies `OffsetsOnly` after a scroll-only update.
/// Within 256 physical pixels of the quantized anchor, only group offsets are sampled.
/// The fast path supports translated boxes with fills, borders and rounded corners.
/// Streams with glyphs, textures, decorations, compositing or nontranslation
/// transforms use ordinary visible extraction.
/// Use ordinary extraction for host paint overlays or CPU presentation. A caller switching
/// from `Scroll` to the ordinary path must extract a fresh visible list before presenting.
pub fn extract_scroll_draw_list<'a>(
    tree: &UiTree,
    root: NodeId,
    text_cache: &mut TextLayoutCache,
    paint_cache: &'a mut PaintCache,
    surface: fret_render::UiSurface,
    out: &'a mut DrawList,
    update: ScrollPaintUpdate,
) -> ScrollDrawList<'a> {
    use ScrollPaintFallback as Reason;
    paint_cache.last_stats = PaintExtractionStats::default();
    let mut scroll = paint_cache.scroll.take().unwrap_or_default();
    let mapping = tree.surface_mapping(root);
    let scale = mapping.map_or(surface.scale_factor(), SurfaceMapping::scale);
    let signature = |list: &DrawList| ScrollPaintSignature {
        tree: tree.id(),
        root,
        surface,
        mapping,
        list: list.cache_key(),
        order: tree.paint_order_revision(),
        layout: tree.settled_layout_revision(),
    };
    let rebuild = scroll.rebuild_reason(update, signature(out), text_cache.font_scope());
    if !out.debug_labels_enabled()
        && rebuild.is_none()
        && paint_cache.damage.is_none()
        && scroll.update_offsets(tree, scale)
    {
        paint_cache.last_stats.scroll = ScrollPaintPath::Hit;
        #[cfg(any(test, feature = "test-support"))]
        paint_cache.verify_scroll(tree, root, text_cache, surface, out, &scroll);
        return paint_cache.scroll.insert(scroll).draw_list(out);
    }
    scroll.signature = None;
    scroll.groups.clear();
    scroll.offsets.clear();
    let (width, height) = surface.logical_size();
    scroll.unsupported = if paint_cache.damage.is_some() {
        Some(Reason::DamageTracking)
    } else if matches!(surface, fret_render::UiSurface::WorldSpace3D { .. })
        || scale != surface.scale_factor()
        || ![scale, width * scale, height * scale]
            .into_iter()
            .all(|value| value > 0.0 && value.is_finite())
    {
        Some(Reason::UnsupportedSurface)
    } else if tree.has_sticky_nodes() {
        Some(Reason::StickyNodes)
    } else if tree.surface_layers(root).any(|layer| layer.root != root) {
        Some(Reason::SurfaceLayers)
    } else {
        None
    };
    if scroll.unsupported.is_none() {
        // Discover support from the same traversal as paint extraction.
        extract_impl::<false>(
            tree,
            root,
            text_cache,
            paint_cache,
            scale,
            out,
            ExtractionHooks {
                scroll_paint: Some(&mut scroll),
                ..ExtractionHooks::default()
            },
        );
        if scroll.unsupported.is_none() && scroll.groups.is_empty() {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(verify) = &mut paint_cache.verifier {
                verify.begin(tree, root, None, out);
                verify.check::<false>(tree, root, text_cache, scale, out, DamageRegion::FULL);
            }
            paint_cache.last_stats.scroll = ScrollPaintPath::Visible(Reason::NoScrollGroups);
            paint_cache.scroll = Some(scroll);
            return ScrollDrawList::Visible(out);
        }
        if scroll.unsupported.is_none() && scroll.update_offsets(tree, scale) {
            paint_cache.last_stats.scroll =
                ScrollPaintPath::Rebuilt(rebuild.unwrap_or(Reason::OffsetOutsideOverscan));
            #[cfg(any(test, feature = "test-support"))]
            paint_cache.verify_scroll(tree, root, text_cache, surface, out, &scroll);
            scroll.signature = Some(signature(out));
            return paint_cache.scroll.insert(scroll).draw_list(out);
        }
    }
    extract_draw_list_unobserved(tree, root, text_cache, paint_cache, scale, out);
    paint_cache.last_stats.scroll =
        ScrollPaintPath::Visible(scroll.unsupported.unwrap_or(Reason::OffsetOutsideOverscan));
    paint_cache.scroll = Some(scroll);
    ScrollDrawList::Visible(out)
}

/// Extracts a public capture of the laid-out surface. Omits secret text, including
/// masking glyphs, placeholders, selections, and carets, while retaining editor chrome.
/// Use a separate paint cache and draw list from the live surface.
pub fn extract_public_draw_list(
    tree: &UiTree,
    root: NodeId,
    text_cache: &mut TextLayoutCache,
    paint_cache: &mut PaintCache,
    scale_factor: f32,
    out: &mut DrawList,
) {
    extract::<true>(
        tree,
        root,
        text_cache,
        paint_cache,
        scale_factor,
        out,
        ExtractionHooks::default(),
    );
}

/// Extracts and observes one frame, borrowing a post-children overlay for this extraction only.
/// Invalidate paint when caller-owned overlay state changes and the draw list is reused.
pub fn extract_draw_list_with_overlay(
    tree: &UiTree,
    root: NodeId,
    text_cache: &mut TextLayoutCache,
    paint_cache: &mut PaintCache,
    scale_factor: f32,
    out: &mut DrawList,
    overlay: &mut dyn PaintOverlay,
) {
    extract::<false>(
        tree,
        root,
        text_cache,
        paint_cache,
        scale_factor,
        out,
        ExtractionHooks {
            overlay: Some(overlay),
            ..Default::default()
        },
    );
    tree.observe_frame(out);
}

fn extract<const PUBLIC: bool>(
    tree: &UiTree,
    root: NodeId,
    text_cache: &mut TextLayoutCache,
    paint_cache: &mut PaintCache,
    scale_factor: f32,
    out: &mut DrawList,
    hooks: ExtractionHooks<'_>,
) {
    if let Some(scroll) = &mut paint_cache.scroll {
        scroll.signature = None;
    }
    #[cfg(any(test, feature = "test-support"))]
    let mut verifier = hooks
        .overlay
        .is_none()
        .then(|| paint_cache.verifier.take())
        .flatten();
    #[cfg(any(test, feature = "test-support"))]
    if let Some(verify) = &mut verifier {
        // Verification exercises subtree replay against an independent walk.
        paint_cache.retained = None;
        verify.begin(tree, root, paint_cache.damage.as_deref(), out);
    }
    extract_impl::<PUBLIC>(
        tree,
        root,
        text_cache,
        paint_cache,
        scale_factor,
        out,
        hooks,
    );
    paint_cache.last_extracted = Some((tree.id(), root));
    #[cfg(any(test, feature = "test-support"))]
    if let Some(mut verify) = verifier {
        verify.check::<PUBLIC>(
            tree,
            root,
            text_cache,
            scale_factor,
            out,
            paint_cache.damage_region(),
        );
        paint_cache.verifier = Some(verify);
    }
}

impl UiTree {
    // The text scissor restores omitted cap metrics for non-editable text,
    // including read-only selections. The border box cannot bound that ink.
    pub(crate) fn text_may_restore_trimmed_ink(&self, id: NodeId) -> bool {
        use crate::text::{TextBoxTrim, TextStyle};
        let trim = TextStyle::defaulted(self.text_style(id)).text_box_trim;
        trim != TextBoxTrim::None
            && !self
                .text_edit(id)
                .is_some_and(|edit| edit.config().is_some() || edit.is_editing())
            && (trim != TextBoxTrim::Auto || self.display_presentation(id).optical_control)
    }

    // Layout resolved the inherited presentation. Mask and optical scope changes
    // invalidate that measurement along with the text itself.
    fn text_ink_interval(
        &self,
        surface: NodeId,
        id: NodeId,
        bounds: Rect,
        scale: f32,
        fonts: fret_render::FontScope,
        snap: Option<fret_render::PixelSnap>,
    ) -> Option<[f32; 2]> {
        if self.styles.clip_axes(id)[1] && !self.text_may_restore_trimmed_ink(id) {
            let rect = snap.map_or(bounds, |snap| snap.rect(bounds));
            let bottom = rect.y + rect.height;
            return (rect.y.is_finite() && bottom.is_finite()).then_some([rect.y, bottom]);
        }
        if !matches!(self.kinds[id], NodeKind::Text(_))
            || self.text_edit(id).is_some()
            || self.kinds.has_leaf_ink_effects(id)
            || (!self.text_decoration_overrides.is_empty() || self.is_exiting_snapshot(id))
                && !self
                    .resolve_node_text_decoration(id, Default::default())
                    .line
                    .is_empty()
        {
            return None;
        }
        let content = self.text_content_bounds_in(id, bounds);
        let env = self.measured_text_envelope(surface, id, content.width, scale, fonts)?;
        let origin = self
            .text_alignment(id, None, self.authored_semantics(id))
            .origin(content, [0.; 2], snap, env.block, false);
        let margin = if self.text_glyph_modifiers.is_empty() {
            env.margin
        } else {
            env.margin + self.glyph_modifier_displacement(id)
        };
        let top = origin[1] - margin;
        let bottom = origin[1] + env.block.height + env.block.top_trim + margin;
        (top.is_finite() && bottom.is_finite()).then_some([top, bottom])
    }
}

fn extract_impl<const PUBLIC: bool>(
    tree: &UiTree,
    root: NodeId,
    text_cache: &mut TextLayoutCache,
    paint_cache: &mut PaintCache,
    scale_factor: f32,
    out: &mut DrawList,
    mut hooks: ExtractionHooks<'_>,
) {
    paint_cache.last_stats = PaintExtractionStats::default();
    let mut scroll_paint = hooks.scroll_paint.take();
    let mapping = tree.surface_mapping(root);
    let owner = (tree.id(), root);
    let eligible = !PUBLIC
        && scroll_paint.is_none()
        && hooks.overlay.is_none()
        && hooks.text_spans.is_none()
        && paint_cache.damage.is_none()
        && !out.debug_labels_enabled()
        && tree.material_paint_leases.is_empty()
        && tree.text_glyph_modifiers.is_empty()
        && tree.text_effect_nodes.is_empty()
        && tree.drag_subtree_previews(root).next().is_none()
        && tree.kind(root).is_some();
    #[cfg(any(test, feature = "test-support"))]
    let eligible = eligible && !paint_cache.bypass_subtrees;
    let retained = eligible.then(|| RetainedFrame {
        window_focused: tree.window_has_focus(root),
        owner,
        inputs: FrameInputs::new(
            tree,
            root,
            mapping,
            tree.screen_snap(root),
            scale_factor,
            text_cache.font_scope(),
            [
                paint_cache
                    .orders
                    .get(&owner)
                    .is_some_and(|order| order.disable_culling),
                false,
            ],
        ),
        paint: tree.paint_mutation_revision(),
        layout: tree.settled_layout_revision(),
        list: out.cache_key(),
    });
    if retained.is_some() && retained == paint_cache.retained {
        paint_cache
            .last_stats
            .account(0, paint_cache.retained_culled, 0);
        return;
    }
    paint_cache.retained = None;
    out.recycle_frame();
    let scale_factor = mapping.map_or(scale_factor, SurfaceMapping::scale);
    text_cache.bind_tree(tree, scale_factor);
    out.set_font_scope(text_cache.font_scope());
    paint_cache.prune_removed(tree, root);
    let PaintCache {
        orders,
        previews,
        stack,
        scopes,
        cursors,
        focus_clips,
        concentric,
        scrims,
        backdrops,
        scrim_regions,
        footprints,
        damage,
        last_stats,
        #[cfg(any(test, feature = "test-support"))]
        bypass_subtrees,
        ..
    } = paint_cache;
    #[cfg(not(any(test, feature = "test-support")))]
    let bypass_subtrees = &false;
    let key = (tree.id(), root);
    if tree.kind(root).is_none() {
        orders.remove(&key);
        if let Some(damage) = damage.as_mut() {
            last_stats.damage = damage.remove_surface(key);
        }
        return;
    }
    let order = orders.entry(key).or_default();
    order.refresh(tree, root, stack, true);
    let cull = !order.disable_culling
        && !*bypass_subtrees
        && hooks.overlay.is_none()
        && scroll_paint.is_none();
    let indexed = if cull {
        order.bands.refresh(
            tree,
            root,
            &order.nodes,
            scale_factor,
            text_cache.font_scope(),
        )
    } else {
        0
    };
    let bands = &order.bands;
    cursors.clear();
    let (mut visited, mut culled) = (0, 0);
    let root_order = order.root_order;
    let (mut order, subtrees) = (order.nodes.as_slice(), &mut order.subtrees);
    let root_end = order.first().map_or(0, |n| n.end);
    previews.refresh(tree, root, stack);
    if let Some(scroll) = &mut scroll_paint
        && !previews.active.is_empty()
    {
        scroll.unsupported = Some(ScrollPaintFallback::OverlayOrPreviewActive);
        return;
    }
    let mut remaining_previews = previews.active.iter();
    scopes.clear();
    focus_clips.clear();
    concentric.clear();
    footprints.clear();
    let text_surface = tree.layout_surface_root(root);
    let root_font_size = tree.layout_font_size(root);
    let grid = tree.screen_snap(root);
    if mapping.is_none()
        && let Some((_, origin)) = grid
    {
        out.set_pixel_origin(origin);
    }
    let plain_snap = grid.and_then(|grid| snap_world(grid, Affine2d::IDENTITY));
    let styles = &tree.styles;
    let track_focus_clips = !styles.decorations.is_empty() && tree.focused_seats().next().is_some();
    let mapped_clip = mapping.and_then(|map| {
        let letterbox = map.letterbox_clip()?;
        let physical = map.physical_content_rect();
        out.push_transform(
            Affine2d::translation([physical.x / map.scale(), physical.y / map.scale()]).matrix(),
        );
        let shape = ClipBox::rect(letterbox);
        out.push(PushClip(ClipShape::Box(shape)));
        let contour = shape.resolve(plain_snap);
        if track_focus_clips {
            focus_clips.push(FocusClip {
                contour,
                inverse: Some(TransformSpace::IDENTITY.homography()),
            });
        }
        Some(contour.coarse_bounds(Affine2d::IDENTITY))
    });
    let has_transforms = tree.has_visual_transforms()
        || tree.has_paint_transforms()
        || tree.has_translation_motion()
        || tree.has_active_layer_slides();
    let plain_geometry = scroll_paint.is_none()
        && tree.scroll_scene_origins.is_empty()
        && tree.transforms.is_empty()
        && tree.layer_projections.is_empty()
        && !tree.has_sticky_nodes()
        && !tree.motion.flips.running()
        && !tree.has_frozen_exit_transforms()
        && !tree.has_paint_transforms()
        && !tree.has_translation_motion()
        && !tree.has_active_layer_slides()
        && hooks.overlay.is_none()
        && previews.active.is_empty();
    let has_clip_paths = !styles.clip_paths.is_empty();
    let has_layer_effects = !tree.color_matrices.is_empty()
        || !styles.filter_blurs.is_empty()
        || !styles.drop_shadows.is_empty();
    let has_concentric = !styles.corner_radius_modes.is_empty();
    let has_quad_details = !(styles.border_widths.is_empty()
        && styles.border_inline_widths.is_empty()
        && styles.border_colors.is_empty()
        && styles.border_inline_colors.is_empty()
        && styles.logical_corners.is_empty()
        && styles.corner_radius_modes.is_empty()
        && styles.paint_borders.is_empty()
        && styles.decorations.is_empty()
        && styles.backdrop_blurs.is_empty());
    modal_scrims(tree, root, scrims);
    backdrop_effects(tree, root, scrims, backdrops);
    let hooks_active =
        hooks.overlay.is_some() || hooks.text_spans.is_some() || !previews.active.is_empty();
    let subtree_block = if hooks_active {
        Some(SubtreeMissReason::OverlayOrPreviewActive)
    } else if PUBLIC
        // Replayed subtrees contain paint payloads without their source nodes.
        || out.debug_labels_enabled()
        || scroll_paint.is_some()
        || track_focus_clips
        || tree.layers().contains(root)
        || tree.portal_host(root).is_some()
        || tree.exit_snapshot_portal_space(root).is_some()
    {
        Some(SubtreeMissReason::UnsupportedFeature)
    } else {
        None
    };
    if !*bypass_subtrees && subtree_block.is_none() {
        subtrees.begin(
            FrameInputs::new(
                tree,
                root,
                mapping,
                grid,
                scale_factor,
                out.font_scope(),
                [plain_geometry, has_quad_details],
            )
            .for_subtrees(root_order),
        );
    }
    let plain_subtrees =
        plain_geometry && !has_quad_details && !has_clip_paths && !has_layer_effects;
    let mut ctx = PaintContext {
        opacity: 1.0,
        clip: mapped_clip,
        focus_clip_count: focus_clips.len(),
        concentric_depth: concentric.len(),
        concentric_smoothing: None,
        space: ProjectionSpace::new(TransformSpace::IDENTITY),
        subpixel: false,
        layout_origin: None,
        scroll_group: false,
    };
    let mut index = 0;
    let mut preview = None;
    let mut preview_includes_root = false;
    let mut capture: Option<Capture> = None;
    loop {
        loop {
            if let Some(capture) = capture
                .take_if(|capture| capture.end == index && capture.scope_depth == scopes.len())
            {
                last_stats.miss(subtrees.rich.finish(capture, out, damage.as_deref()));
            }
            let Some(scope) = scopes.pop_if(|scope| scope.end == index) else {
                break;
            };
            ctx = scope.parent;
            focus_clips.truncate(ctx.focus_clip_count);
            concentric.truncate(ctx.concentric_depth);
            if scope.pops == [false; 6]
                && scope.extra_clips == 0
                && scope.outline.is_none()
                && scope.overlay.is_none()
            {
                continue;
            }
            let mut pops = [
                PopTransform,
                PopClip,
                PopClip,
                PopLayer,
                PopClip,
                PopTransform,
            ]
            .into_iter()
            .zip(scope.pops);
            let has_overlay = scope.overlay.is_some() && hooks.overlay.is_some();
            if scope.outline.is_some() || has_overlay {
                out.extend_commands(
                    pops.by_ref()
                        .take(2)
                        .filter_map(|(cmd, pop)| pop.then_some(cmd)),
                );
                if let Some(outline) = scope.outline {
                    paint_deferred_outline(outline, out);
                    if let Some(damage) = damage.as_mut() {
                        damage.mark(PaintKey::Outline(outline.node), out);
                    }
                }
                if let Some(context) = scope.overlay
                    && let Some(overlay) = hooks.overlay.as_deref_mut()
                {
                    overlay.paint_with_text(tree, context, text_cache, out);
                    if let Some(damage) = damage.as_mut() {
                        damage.mark(PaintKey::Overlay(context.node), out);
                    }
                }
            }
            out.extend_commands(pops.filter_map(|(cmd, pop)| pop.then_some(cmd)));
            for _ in 0..scope.extra_clips {
                out.push(PopClip);
            }
        }
        if cull && preview.is_none() {
            while cursors.last().is_some_and(|cursor| index >= cursor.end) {
                cursors.pop();
            }
            if ctx.clip.is_some()
                && index > 0
                && let Some(cursor) =
                    bands.enter(order[index - 1].id, index, ctx, 2.0 / scale_factor)
            {
                cursors.push(cursor);
            }
            if let Some(cursor) = cursors.last_mut() {
                let (next, count) = cursor.advance(bands, index);
                culled += count;
                index = next;
                if index == cursor.end {
                    continue;
                }
            }
        }
        let Some(&node) = order.get(index) else {
            if let Some(next) = remaining_previews.next() {
                let nodes = previews.orders[next.order].1.nodes.as_slice();
                out.push_transform(next.space.world.matrix());
                scopes.push(PaintScope {
                    end: nodes.len(),
                    pops: [true, false, false, false, false, false],
                    extra_clips: 0,
                    parent: ctx,
                    outline: None,
                    overlay: None,
                });
                ctx.space = next.space;
                order = nodes;
                index = 0;
                preview = nodes.first().map(|node| (node.id, next.anchor));
                preview_includes_root = next.includes_root;
                footprints.clear();
                hooks = ExtractionHooks::default();
                continue;
            }
            break;
        };
        visited += 1;
        let PaintNode { id, end, .. } = node;
        if (node.cache_candidate
            || (end <= root_end
                && SubtreeCache::lazy_candidate(root_end, end - index)
                && !bands.indexed(id)))
            && !*bypass_subtrees
            && preview.is_none()
            && capture.is_none()
            && !backdrops
                .iter()
                .any(|effect| tree.is_within(effect.extent.unwrap_or(root), id))
        {
            if let Some(reason) = subtree_block {
                last_stats.miss(reason);
            } else {
                let initial = subtrees.initial_reason();
                let reason = match subtrees.rich.try_replay(
                    tree,
                    node,
                    ctx,
                    initial,
                    out,
                    damage.as_deref_mut(),
                ) {
                    Ok(()) => {
                        last_stats.subtree_hits += 1;
                        index = end;
                        continue;
                    }
                    Err(reason) => reason,
                };
                if plain_subtrees
                    && !ctx.subpixel
                    && ctx.clip.is_none()
                    && ctx.opacity == 1.0
                    && ctx.space.world == TransformSpace::IDENTITY
                {
                    match subtrees.emit(
                        tree,
                        &order[index..end],
                        ctx.layout_origin,
                        out,
                        damage.as_deref_mut(),
                        last_stats,
                    ) {
                        Outcome::Hit => {
                            visited += end - index - 1;
                            last_stats.subtree_hits += 1;
                            index = end;
                            continue;
                        }
                        Outcome::Rebuilt(reason) => {
                            visited += end - index - 1;
                            last_stats.miss(reason);
                            index = end;
                            continue;
                        }
                        Outcome::Unsupported => {}
                    }
                }
                let context = ProbeContext {
                    parent_origin: ctx.layout_origin,
                    transforms: has_transforms,
                    root_font_size,
                };
                if let Some(inherited) = InheritedPaint::new(tree, node, ctx)
                    && supports_rich(tree, &order[index..end], context, last_stats).is_some()
                {
                    capture = Some(subtrees.rich.capture(
                        node,
                        scopes.len(),
                        out,
                        damage.as_deref(),
                        reason,
                        Stamp {
                            revision: tree.subtree_paint_revision(id),
                            inherited,
                        },
                    ));
                } else {
                    subtrees.rich.discard(id);
                    last_stats.miss(SubtreeMissReason::UnsupportedFeature);
                }
            }
        }
        index += 1;
        if preview.is_none()
            && ctx.layout_origin.is_none()
            && previews.active.iter().any(|preview| preview.anchor == id)
        {
            index = end;
            continue;
        }
        if PUBLIC
            && tree.has_presentation_flag(
                id,
                SemanticsFlags::DEBUG_OVERLAY | SemanticsFlags::AGENT_HIDDEN,
            )
        {
            index = end;
            continue;
        }
        if preview.is_none()
            && tree.layers().contains(id)
            && tree.layers().is_placement_hidden(id)
            && !tree.is_exiting_snapshot(id)
        {
            index = end;
            continue;
        }
        if preview.is_none()
            && let Some(index) = scrims.iter().position(|scrim| scrim.layer.root == id)
            && paint_modal_scrim(tree, &scrims[index..], scrim_regions, out)
            && let Some(damage) = damage.as_mut()
        {
            damage.mark(PaintKey::Scrim(id), out);
        }
        let is_portal_root =
            tree.exit_snapshot_portal_space(id).is_some() || tree.portal_host(id).is_some();
        if preview.is_none() && is_portal_root {
            if let Some(scroll) = &mut scroll_paint {
                scroll.unsupported = Some(ScrollPaintFallback::SurfaceLayers);
                return;
            }
            let Some((
                crate::behaviors::PortalPaintSpace {
                    world,
                    panel_clip,
                    surface_clip,
                    host_panel,
                },
                uses_frozen_clips,
            )) = tree.effective_portal_paint_space(id)
            else {
                index = end;
                continue;
            };
            if let Some(surface_clip) = surface_clip {
                if !isolation::has_area(surface_clip) {
                    index = end;
                    continue;
                }
                let surface_clip_box = ClipBox::rect(surface_clip);
                out.push(PushClip(ClipShape::Box(surface_clip_box)));
                let extra_clips = if panel_clip.is_some() {
                    push_portal_ancestor_clips(
                        tree,
                        id,
                        host_panel,
                        uses_frozen_clips,
                        out,
                        track_focus_clips.then_some(&mut *focus_clips),
                    )
                } else {
                    0
                };
                out.push_transform(world.matrix());
                if let Some(clip) = panel_clip {
                    out.push(PushClip(ClipShape::Box(clip)));
                }
                scopes.push(PaintScope {
                    end,
                    pops: [false, true, false, false, false, false],
                    extra_clips,
                    parent: ctx,
                    outline: None,
                    overlay: None,
                });
                if track_focus_clips {
                    focus_clips.push(FocusClip {
                        contour: surface_clip_box.resolve(plain_snap),
                        inverse: Some(TransformSpace::IDENTITY.homography()),
                    });
                    ctx.focus_clip_count = focus_clips.len();
                }
                scopes.push(PaintScope {
                    end,
                    pops: [false, panel_clip.is_some(), false, false, false, true],
                    extra_clips: 0,
                    parent: ctx,
                    outline: None,
                    overlay: None,
                });
                if has_concentric {
                    concentric.push(ConcentricFrame::ZERO);
                    ctx.concentric_depth = concentric.len();
                    ctx.concentric_smoothing = Some(0.0);
                }
                if track_focus_clips && let Some(clip) = panel_clip {
                    focus_clips.push(FocusClip {
                        contour: clip.resolve(tree.space_snap(root, world)),
                        inverse: world.homography().inverse(),
                    });
                    ctx.focus_clip_count = focus_clips.len();
                }
                ctx.space = ProjectionSpace::new(world);
                ctx.subpixel = false;
                ctx.clip = Some(ctx.clip.map_or(surface_clip, |clip| {
                    clip.intersection(surface_clip).unwrap_or_default()
                }));
            } else {
                out.push_transform(world.matrix());
                scopes.push(PaintScope {
                    end,
                    pops: [false, false, false, false, false, true],
                    extra_clips: 0,
                    parent: ctx,
                    outline: None,
                    overlay: None,
                });
                if has_concentric {
                    concentric.push(ConcentricFrame::ZERO);
                    ctx.concentric_depth = concentric.len();
                    ctx.concentric_smoothing = Some(0.0);
                }
                ctx.space = ProjectionSpace::new(world);
                ctx.subpixel = false;
            }
        }
        let mut backdrop_applied_local_transform = false;
        if preview.is_none()
            && !backdrops.is_empty()
            && let Some(&effect) = backdrops.iter().find(|effect| {
                effect
                    .extent
                    .map_or(index == 1 && id == root, |extent| extent == id)
            })
        {
            if effect.extent.is_some() {
                if let Some(panel_bounds) = node.rect(tree, ctx.layout_origin) {
                    let panel_transforms = has_transforms
                        && !(preview_includes_root && preview.is_some_and(|(root, _)| root == id));
                    let panel_sample = project_paint_box(
                        tree,
                        id,
                        panel_bounds,
                        ctx.space,
                        grid,
                        panel_transforms,
                    );
                    let panel_draw_bounds = panel_sample.draw_bounds();
                    let panel_corners = if has_concentric {
                        resolve_concentric_corners(tree, id, concentric.last().copied())
                    } else {
                        styles.resolved_corners(id, tree.layout.direction(id))
                    };
                    let panel_smoothing = if has_concentric {
                        resolve_concentric_smoothing(tree, id, ctx.concentric_smoothing)
                    } else {
                        styles.corner_smoothing(id).copied().unwrap_or(0.0)
                    };
                    let outer_clip = isolation::has_area(panel_draw_bounds).then(|| {
                        ClipBox::new(panel_draw_bounds, panel_corners)
                            .with_corner_smoothing(panel_smoothing)
                    });
                    let parent_ctx = ctx;
                    if let Some(local) = panel_sample.local {
                        let snap = if ctx.subpixel || panel_sample.space.preserve_pixel_edges {
                            SnapMode::Preserve
                        } else {
                            SnapMode::Pixel
                        };
                        out.push_transform_with_snap(local.matrix(), snap);
                    }
                    if let Some(clip) = outer_clip {
                        out.push(PushClip(ClipShape::Box(clip)));
                    }
                    scopes.push(PaintScope {
                        end,
                        pops: [
                            false,
                            outer_clip.is_some(),
                            false,
                            false,
                            false,
                            panel_sample.local.is_some(),
                        ],
                        extra_clips: 0,
                        parent: parent_ctx,
                        outline: None,
                        overlay: None,
                    });
                    if track_focus_clips && let Some(clip) = outer_clip {
                        focus_clips.push(FocusClip {
                            contour: clip.resolve(None),
                            inverse: panel_sample.space.world.homography().inverse(),
                        });
                        ctx.focus_clip_count = focus_clips.len();
                    }
                    if let Some(clip) = outer_clip
                        && let Some(surface_rect) =
                            panel_sample.space.world.contour_bounds(clip.resolve(None))
                    {
                        ctx.clip = Some(ctx.clip.map_or(surface_rect, |existing| {
                            existing.intersection(surface_rect).unwrap_or_default()
                        }));
                    }
                    if effect.fill.a > 0.0 && isolation::has_area(panel_draw_bounds) {
                        out.push(DrawCmd::SdfQuad {
                            bounds: panel_draw_bounds,
                            fill: effect.fill,
                            border_width: BorderWidths::default(),
                            paint: None,
                            opacity: ctx.opacity,
                        });
                        if let Some(damage) = damage.as_mut() {
                            damage.mark(PaintKey::Backdrop(effect.owner), out);
                        }
                    }
                    let affine = backdrop_affine(panel_draw_bounds, effect.scale, effect.offset);
                    out.push_transform_with_snap(affine.matrix(), SnapMode::Preserve);
                    let clip_box = (effect.radius > 0.0 && isolation::has_area(panel_draw_bounds))
                        .then(|| ClipBox::new(panel_draw_bounds, Corners::all(effect.radius)));
                    if let Some(clip) = clip_box {
                        out.push(PushClip(ClipShape::Box(clip)));
                    }
                    scopes.push(PaintScope {
                        end,
                        pops: [false, clip_box.is_some(), false, false, false, true],
                        extra_clips: 0,
                        parent: parent_ctx,
                        outline: None,
                        overlay: None,
                    });
                    ctx.space = panel_sample.space.compose(TransformSpace::Affine(affine));
                    ctx.subpixel = true;
                    backdrop_applied_local_transform = true;
                    if track_focus_clips && let Some(clip) = clip_box {
                        focus_clips.push(FocusClip {
                            contour: clip.resolve(None),
                            inverse: ctx.space.world.homography().inverse(),
                        });
                        ctx.focus_clip_count = focus_clips.len();
                    }
                }
            } else {
                let effect_bounds = effect.bounds;
                if effect.fill.a > 0.0 && isolation::has_area(effect_bounds) {
                    out.push(DrawCmd::SdfQuad {
                        bounds: effect_bounds,
                        fill: effect.fill,
                        border_width: BorderWidths::default(),
                        paint: None,
                        opacity: ctx.opacity,
                    });
                    if let Some(damage) = damage.as_mut() {
                        damage.mark(PaintKey::Backdrop(effect.owner), out);
                    }
                }
                let affine = backdrop_affine(effect_bounds, effect.scale, effect.offset);
                out.push_transform_with_snap(affine.matrix(), SnapMode::Preserve);
                let clip_box = (effect.radius > 0.0 && isolation::has_area(effect_bounds))
                    .then(|| ClipBox::new(effect_bounds, Corners::all(effect.radius)));
                if let Some(clip) = clip_box {
                    out.push(PushClip(ClipShape::Box(clip)));
                }
                scopes.push(PaintScope {
                    end,
                    pops: [false, clip_box.is_some(), false, false, false, true],
                    extra_clips: 0,
                    parent: ctx,
                    outline: None,
                    overlay: None,
                });
                ctx.space = ctx.space.compose(TransformSpace::Affine(affine));
                ctx.subpixel = true;
                if isolation::has_area(effect_bounds) {
                    ctx.clip = Some(ctx.clip.map_or(effect_bounds, |existing| {
                        existing.intersection(effect_bounds).unwrap_or_default()
                    }));
                }
                if track_focus_clips && let Some(clip) = clip_box {
                    focus_clips.push(FocusClip {
                        contour: clip.resolve(None),
                        inverse: ctx.space.world.homography().inverse(),
                    });
                    ctx.focus_clip_count = focus_clips.len();
                }
            }
        }
        let flags = styles.flags[id];
        let blend_mode = tree.layer_blend_mode(id);
        let opacity = ctx.opacity * paint_opacity(flags.opacity);
        let Some((bounds, exact_origin)) = (opacity > 0.0 || blend_mode.clears_without_source())
            .then(|| node.rect_with_origin(tree, ctx.layout_origin))
            .flatten()
        else {
            index = end;
            continue;
        };
        let clip_axes = if node.has_children {
            styles.clip_axes(id)
        } else {
            [false; 2]
        };
        let clips = clip_axes != [false; 2];
        let path = has_clip_paths.then(|| styles.box_clip_path(id)).flatten();
        if path.is_some_and(|path| path.is_empty()) {
            index = end;
            continue;
        }
        let layout_origin = Some(exact_origin);
        let effect = has_layer_effects.then(|| tree.layer_effect(id)).flatten();
        let text_allowed = !PUBLIC || !tree.text_presentation(id).is_masked();
        let text_start = hooks.text_start(out);
        let scroll_axes = if scroll_paint.is_some() {
            flags.scroll_axes()
        } else {
            [false; 2]
        };
        if plain_geometry
            && (!has_transforms || tree.visual_scroll_offset(id) == [0.; 2])
            && !ctx.subpixel
            && !styles.preserves_pixel_edges(id)
            && (focus_clips.is_empty() || styles.decoration(id).is_none())
            && !(node.has_children
                && styles.decoration(id).is_some_and(|d| {
                    d.ring_width > 0.0 && d.ring_color.a > 0.0 && d.ring_offset < 0.0
                }))
            && !clips
            && path.is_none()
            && let Some([1., 0., 0., 1., tx, ty]) =
                ctx.space.world.affine().map(Affine2d::to_cols_array)
            && ctx
                .clip
                .is_none_or(|clip| clip.intersection(bounds.translated([tx, ty])).is_some())
            && opacity == 1.0
            && flags.isolation == Isolation::Auto
            && blend_mode == BlendMode::SrcOver
            && effect.is_none()
        {
            let snap = if tx == 0. && ty == 0. {
                plain_snap
            } else {
                grid.and_then(|grid| snap_world(grid, Affine2d::translation([tx, ty])))
            };
            let projected = ProjectedBox {
                outer: bounds,
                local: None,
                space: ctx.space,
                glide: None,
                snap,
                endpoints: [bounds; 2],
            };
            let node_corners = if has_concentric {
                Some(resolve_concentric_corners(
                    tree,
                    id,
                    concentric.last().copied(),
                ))
            } else {
                None
            };
            let node_smoothing = if has_concentric {
                resolve_concentric_smoothing(tree, id, ctx.concentric_smoothing)
            } else {
                styles.corner_smoothing(id).copied().unwrap_or(0.0)
            };
            let push_concentric =
                has_concentric && index < end && flags.display() != Display::Contents;
            if index < end && (layout_origin != ctx.layout_origin || push_concentric) {
                scopes.push(PaintScope {
                    end,
                    pops: [false; 6],
                    extra_clips: 0,
                    parent: ctx,
                    outline: None,
                    overlay: None,
                });
                ctx.layout_origin = layout_origin;
                if let Some(corners) = node_corners.filter(|_| push_concentric) {
                    concentric.push(ConcentricFrame::from_corners(corners));
                    ctx.concentric_depth = concentric.len();
                    ctx.concentric_smoothing = Some(node_smoothing);
                }
            }
            if bounds.width > 0.0 && bounds.height > 0.0 {
                let visual = &styles.visual[id];
                let kind = &tree.kinds[id];
                if matches!(kind, NodeKind::Box | NodeKind::Text(_))
                    && tree.themed_background(id) == Default::default()
                    && visual.border_color.a == 0.0
                    && visual.border_width == 0.0
                    && visual.corners == Default::default()
                    && (!has_quad_details
                        || !(styles.border_width_overrides(id).is_some()
                            || styles.border_inline_widths(id).is_some()
                            || styles.has_border_color_overrides(id)
                            || styles.logical_corners(id).is_some()
                            || styles.corner_radius_mode(id).is_some()
                            || styles.paint_border(id).is_some()
                            || styles.decoration(id).is_some()
                            || styles.backdrop_blur(id).is_some()))
                {
                    if visual.background.a > 0.0 {
                        out.push(DrawCmd::SdfQuad {
                            bounds,
                            fill: visual.background,
                            border_width: BorderWidths::default(),
                            paint: None,
                            opacity,
                        });
                    }
                    if text_allowed && let Some(content) = tree.shaping_text_content(id) {
                        text_cache.paint(
                            tree,
                            root,
                            (id, bounds, ctx.clip.map(|_| projected)),
                            (content, scale_factor, root_font_size, snap),
                            opacity,
                            out,
                        );
                    }
                } else {
                    let style = match node_corners {
                        Some(corners) => PaintStyle::with_corners_and_smoothing(
                            tree,
                            id,
                            corners,
                            node_smoothing,
                        ),
                        None => PaintStyle::with_corners_and_smoothing(
                            tree,
                            id,
                            tree.resolved_corners(id),
                            node_smoothing,
                        ),
                    };
                    paint_node(
                        tree,
                        root,
                        id,
                        (&style, bounds, bounds, opacity, true, text_allowed),
                        (&mut *text_cache, scale_factor, root_font_size),
                        Some(projected),
                        (out, capture.as_ref().map(|_| &mut subtrees.rich)),
                    );
                }
            }
            hooks.record_text(id, text_start, out);
            if let Some(damage) = damage.as_mut() {
                damage.mark(PaintKey::node(id, preview.map(|(_, anchor)| anchor)), out);
            }
            continue;
        }
        let transforms = has_transforms
            && !backdrop_applied_local_transform
            && !(preview_includes_root && preview.is_some_and(|(root, _)| root == id));
        let mut sample = project_paint_box(tree, id, bounds, ctx.space, grid, transforms);
        let local = sample.local;
        let world = sample.space.world;
        let draw_bounds = sample.draw_bounds();
        let enters_subpixel =
            (sample.glide.is_some() || sample.space.preserve_pixel_edges) && !ctx.subpixel;
        let subpixel = ctx.subpixel || enters_subpixel;
        if subpixel {
            sample.snap = None;
        }
        let mut polygon = path.and_then(|path| path.resolve(draw_bounds));
        let invalid_path = path.is_some() && polygon.is_none();
        if invalid_path && !blend_mode.clears_without_source() {
            index = end;
            continue;
        }
        let node_corners = if has_concentric {
            resolve_concentric_corners(tree, id, concentric.last().copied())
        } else {
            styles.resolved_corners(id, tree.layout.direction(id))
        };
        let node_smoothing = if has_concentric {
            resolve_concentric_smoothing(tree, id, ctx.concentric_smoothing)
        } else {
            styles.corner_smoothing(id).copied().unwrap_or(0.0)
        };
        let mut style =
            PaintStyle::with_corners_and_smoothing(tree, id, node_corners, node_smoothing);
        let mut child_clip = clips.then(|| {
            sample.clip(tree.padding_clip_with_corners_and_smoothing(
                id,
                sample.outer,
                clip_axes,
                style.corners,
                style.corner_smoothing,
            ))
        });
        if let Some(glide) = sample.glide {
            style.border = glide.current.border(style.border);
        }
        if !focus_clips.is_empty()
            && let Some(decoration) = style.decoration
            && tree
                .pseudo_state(id)
                .intersects(PseudoState::FOCUSED | PseudoState::FOCUS_VISIBLE_WITHIN)
        {
            style.ring_offset =
                focus_ring::inset_offset(decoration, draw_bounds, world, sample.snap, focus_clips);
        }
        let translation = match world.affine().map(Affine2d::to_cols_array) {
            Some([1.0, 0.0, 0.0, 1.0, x, y]) => Some([x, y]),
            _ => None,
        };
        let axis_transform = AxisTransform::from_space(world);
        let spatial_effect = effect.filter(|effect| effect.is_spatial());
        let mut active_clip = axis_transform.and(ctx.clip);
        if let (Some(clip), Some(effect)) = (active_clip, spatial_effect) {
            // Source ink outside the ancestor clip can contribute to the filtered layer inside it.
            let outset =
                effect.outer_outset() * axis_transform.map_or(1.0, |xform| xform.sx.max(xform.sy));
            active_clip = Some(clip.outset(BorderWidths::default(), outset));
        }
        let mut descendant_clip = active_clip;
        let child_contour = child_clip
            .filter(|_| axis_transform.is_some() || track_focus_clips)
            .map(|shape| shape.resolve(sample.snap));
        if let Some(contour) = child_contour.filter(|_| axis_transform.is_some()) {
            descendant_clip = world.contour_bounds(contour).and_then(|scissor| {
                active_clip.map_or(Some(scissor), |clip| clip.intersection(scissor))
            });
            if descendant_clip.is_none() {
                child_clip = None;
                index = end;
            }
        }
        let branch = index < end;
        let mut scroll = (has_transforms && branch)
            .then(|| tree.visual_scroll_offset(id))
            .filter(|v| *v != [0.0; 2])
            .map(|v| TransformSpace::Affine(Affine2d::translation(v.map(|v| -v))));
        let mut child_space = scroll.map_or(sample.space, |scroll| sample.space.compose(scroll));
        let paints_overlay =
            overlay_bounds(hooks.overlay.as_deref(), id, draw_bounds).is_some_and(|rect| {
                active_clip.is_none_or(|clip| {
                    axis_transform
                        .is_none_or(|xform| clip.intersection(xform.map_rect(rect)).is_some())
                })
            });
        if let Some(state) = scroll_paint.as_deref_mut()
            && branch
            && opacity < 1.0
        {
            // As new descendants enter the clip, overlap can create an isolation layer.
            state.unsupported = Some(ScrollPaintFallback::UnsupportedFeature);
            return;
        }
        let isolated = flags.isolation == Isolation::Isolate
            || blend_mode != BlendMode::SrcOver
            || effect.is_some()
            || opacity < 1.0
                && (paints_overlay
                    || (branch && style.has_inset_ring())
                    || footprints.overlap(
                        tree,
                        order,
                        (id, exact_origin, sample),
                        index..end,
                        (has_transforms, grid, hooks.overlay.as_deref()),
                        (active_clip, descendant_clip, child_space),
                    ));

        if let Some(state) = scroll_paint.as_deref_mut()
            && (isolated
                || paints_backdrop(tree, id, style.backdrop_blur)
                || tree.themed_background(id) != Default::default()
                || style.decoration.is_some()
                || style.border_colors.is_some()
                || path.is_some()
                || subpixel
                || translation.is_none()
                || !matches!(tree.kinds[id], NodeKind::Box)
                || (ctx.scroll_group && (local.is_some() || clips || scroll.is_some())))
        {
            state.unsupported = Some(ScrollPaintFallback::UnsupportedFeature);
            return;
        }
        let mut group = None;
        if let Some(state) = scroll_paint.as_deref_mut()
            && branch
            && scroll_axes != [false; 2]
        {
            let (Some(shift), Some(real_clip)) = (translation, descendant_clip) else {
                state.unsupported = Some(ScrollPaintFallback::UnsupportedFeature);
                return;
            };
            if ctx.scroll_group || child_clip.is_none() {
                state.unsupported = Some(ScrollPaintFallback::UnsupportedFeature);
                return;
            }
            let visual = tree.visual_scroll_offset(id);
            let quantized = || {
                std::array::from_fn(|axis| {
                    if scroll_axes[axis] {
                        (visual[axis] * scale_factor / SCROLL_OVERSCAN).round() * SCROLL_OVERSCAN
                            / scale_factor
                    } else {
                        0.0
                    }
                })
            };
            let anchor = hooks
                .scroll_anchors
                .get(state.groups.len())
                .filter(|group| group.node == id)
                .map_or_else(quantized, |group| group.anchor);
            let pad = (SCROLL_OVERSCAN + 2.0) / scale_factor;
            let insets = BorderWidths([
                if scroll_axes[0] { pad } else { 0.0 },
                if scroll_axes[0] { pad } else { 0.0 },
                if scroll_axes[1] { pad } else { 0.0 },
                if scroll_axes[1] { pad } else { 0.0 },
            ]);
            let anchor_transform = Affine2d::translation(anchor.map(|value| -value));
            scroll = Some(TransformSpace::Affine(anchor_transform));
            child_space = sample
                .space
                .compose(TransformSpace::Affine(anchor_transform));
            descendant_clip = Some(real_clip.outset(insets, 0.0));
            if !shift.into_iter().chain(anchor).all(f32::is_finite) || !pad.is_finite() {
                state.unsupported = Some(ScrollPaintFallback::UnsupportedFeature);
                return;
            }
            group = Some(ScrollGroup {
                node: id,
                anchor,
                axes: scroll_axes,
            });
        }

        let draw_space = local.or_else(|| enters_subpixel.then_some(TransformSpace::IDENTITY));
        if let Some(local) = draw_space {
            let snap = if enters_subpixel {
                SnapMode::Preserve
            } else {
                SnapMode::Pixel
            };
            out.push_transform_with_snap(local.matrix(), snap);
        }
        let inner_path =
            polygon.is_some() && (spatial_effect.is_some() || blend_mode.clears_without_source());
        let outer_path = polygon.is_some() && !inner_path;
        if outer_path && let Some(polygon) = polygon.take() {
            out.push_clip_polygon(polygon);
        }
        let opacity = if isolated {
            let effect = effect.map(|effect| out.push_layer_effect(effect));
            label_boundary(tree, id, "layer", out);
            out.push(PushLayer {
                opacity,
                blend_mode,
                bounds: draw_bounds,
                effect,
            });
            if opacity == 0.0 || invalid_path {
                out.push(PopLayer);
                if outer_path {
                    out.push(PopClip);
                }
                if draw_space.is_some() {
                    out.push(PopTransform);
                }
                if let Some(damage) = damage.as_mut() {
                    damage.mark(PaintKey::node(id, preview.map(|(_, anchor)| anchor)), out);
                }
                index = end;
                continue;
            }
            1.0
        } else {
            opacity
        };
        if inner_path && let Some(polygon) = polygon {
            out.push_clip_polygon(polygon);
        }
        let drawable = draw_bounds.width > 0.0 && draw_bounds.height > 0.0;
        let local_clip = active_clip.zip(axis_transform).map(|(clip, xform)| {
            if translation.is_some() {
                clip
            } else {
                xform.unmap_rect_conservative(clip)
            }
        });
        let visible = drawable
            && match (local_clip, translation) {
                (Some(clip), Some(offset)) => {
                    let visible = |rect: Rect| {
                        let surface = rect.translated(offset);
                        clip.intersection(surface).is_some()
                            || clip
                                .intersection(
                                    surface.outset(style.border.sanitized(), quad_outset(&style)),
                                )
                                .is_some()
                    };
                    visible(draw_bounds)
                        || !subpixel
                            && sample
                                .snap
                                .is_some_and(|snap| visible(snap.rect(draw_bounds)))
                }
                (Some(local_clip), None) => {
                    let visible = |rect: Rect| {
                        local_clip.intersection(rect).is_some()
                            || local_clip
                                .intersection(
                                    rect.outset(style.border.sanitized(), quad_outset(&style)),
                                )
                                .is_some()
                    };
                    visible(draw_bounds)
                }
                (None, _) => true,
            };
        let hidden_text = text_allowed && !visible && drawable && tree.text_content(id).is_some();
        if hidden_text && let Some(capture) = &mut capture {
            capture.disable();
        }
        let visible_stroke = if !visible
            && drawable
            && let NodeKind::Icon(icon) = &tree.kinds[id]
            && icon.stroke_outset() > 0.0
        {
            icon_paint_bounds(tree, id, icon, sample.space).is_some_and(|paint| {
                active_clip.is_none_or(|clip| {
                    let fringe = 1.5 / scale_factor.max(f32::MIN_POSITIVE);
                    clip.intersection(paint.outset(BorderWidths::default(), fringe))
                        .is_some()
                })
            })
        } else {
            false
        };
        let deferred_outline = (branch && visible)
            .then(|| style.deferred_inset_outline(id, draw_bounds, opacity))
            .flatten();
        if deferred_outline.is_some() {
            style.defer_ring = true;
        }
        if visible
            || visible_stroke
            || hidden_text
                && match (local_clip, translation) {
                    // Both the measured interval and the shaping cache use settled geometry.
                    _ if sample.glide.is_some() || sample.outer != bounds => true,
                    (Some(clip), Some(offset)) => {
                        // An evicted shaped run cannot prove that a leaf above the
                        // viewport has no overflowing lines. Its layout block can.
                        let interval = tree.text_ink_interval(
                            text_surface,
                            id,
                            bounds,
                            scale_factor,
                            text_cache.font_scope(),
                            sample.snap,
                        );
                        interval.is_none_or(|[top, bottom]| {
                            top + offset[1] < clip.y + clip.height && bottom + offset[1] > clip.y
                        }) && text_cache.may_paint(
                            tree,
                            (id, bounds),
                            offset,
                            clip,
                            (scale_factor, root_font_size, sample.snap),
                        )
                    }
                    (Some(local_clip), None) => text_cache.may_paint(
                        tree,
                        (id, bounds),
                        [0.0, 0.0],
                        local_clip,
                        (scale_factor, root_font_size, None),
                    ),
                    (None, _) => true,
                }
        {
            let text = (&mut *text_cache, scale_factor, root_font_size);
            paint_node(
                tree,
                root,
                id,
                (&style, draw_bounds, bounds, opacity, visible, text_allowed),
                text,
                Some(sample),
                (out, capture.as_ref().map(|_| &mut subtrees.rich)),
            );
        }
        hooks.record_text(id, text_start, out);
        if let Some(damage) = damage.as_mut() {
            damage.mark(PaintKey::node(id, preview.map(|(_, anchor)| anchor)), out);
        }
        if let Some(child_clip) = child_clip {
            out.push(PushClip(ClipShape::Box(child_clip)));
            if track_focus_clips && let Some(contour) = child_contour {
                // Keep the clip in its pre-scroll space so a descendant's world transform
                // maps scroll content coordinates into this contour's coordinates.
                focus_clips.push(FocusClip {
                    contour,
                    inverse: world.homography().inverse(),
                });
            }
        }
        if let Some(scroll) = scroll {
            if let Some((state, group)) = scroll_paint.as_deref_mut().zip(group) {
                state.groups.push(group);
                state
                    .offsets
                    .push((out.commands().len(), group.anchor.map(|value| -value)));
            }
            out.push_transform(scroll.matrix());
        }
        let pops = [
            scroll.is_some(),
            child_clip.is_some(),
            inner_path,
            isolated,
            outer_path,
            draw_space.is_some(),
        ];
        let push_concentric = has_concentric && branch && flags.display() != Display::Contents;
        if paints_overlay
            || deferred_outline.is_some()
            || pops != [false; 6]
            || push_concentric
            || (branch && (layout_origin != ctx.layout_origin || opacity != ctx.opacity))
        {
            scopes.push(PaintScope {
                end,
                pops,
                extra_clips: 0,
                parent: ctx,
                outline: deferred_outline,
                overlay: paints_overlay.then_some(PaintOverlayContext {
                    node: id,
                    bounds: draw_bounds,
                    opacity,
                    scale_factor,
                }),
            });
            if push_concentric {
                concentric.push(ConcentricFrame::from_corners(style.corners));
            }
            ctx = PaintContext {
                opacity,
                clip: descendant_clip,
                focus_clip_count: focus_clips.len(),
                concentric_depth: concentric.len(),
                concentric_smoothing: if push_concentric {
                    Some(style.corner_smoothing)
                } else {
                    ctx.concentric_smoothing
                },
                space: child_space,
                subpixel,
                layout_origin,
                scroll_group: ctx.scroll_group || group.is_some(),
            };
        }
    }
    last_stats.account(visited, culled, indexed);
    if mapped_clip.is_some() {
        out.extend_commands([PopClip, PopTransform]);
    }
    if !*bypass_subtrees && subtree_block.is_none() {
        subtrees.end_frame();
    }
    if let Some(damage) = damage {
        last_stats.damage = damage.finish(key, out, text_cache, scale_factor);
    }
    paint_cache.retained_culled = culled;
    paint_cache.retained = retained.map(|frame| RetainedFrame {
        list: out.cache_key(),
        ..frame
    });
}

fn overlay_bounds(overlay: Option<&dyn PaintOverlay>, node: NodeId, bounds: Rect) -> Option<Rect> {
    overlay?
        .bounds(node, bounds)
        .filter(|&rect| isolation::has_area(rect))
}

#[derive(Clone, Copy)]
struct AxisTransform {
    sx: f32,
    sy: f32,
    tx: f32,
    ty: f32,
}

impl AxisTransform {
    fn from_space(space: TransformSpace) -> Option<Self> {
        let [sx, b, c, sy, tx, ty] = space.affine()?.to_cols_array();
        (b == 0.0
            && c == 0.0
            && sx.is_finite()
            && sy.is_finite()
            && sx > 0.0
            && sy > 0.0
            && tx.is_finite()
            && ty.is_finite())
        .then_some(Self { sx, sy, tx, ty })
    }

    fn map_rect(self, rect: Rect) -> Rect {
        Rect::new(
            rect.x * self.sx + self.tx,
            rect.y * self.sy + self.ty,
            rect.width * self.sx,
            rect.height * self.sy,
        )
    }

    fn unmap_rect_conservative(self, clip: Rect) -> Rect {
        let eps = 1e-3 / self.sx.min(self.sy).min(1.0);
        Rect::new(
            (clip.x - self.tx) / self.sx - eps,
            (clip.y - self.ty) / self.sy - eps,
            clip.width / self.sx + 2.0 * eps,
            clip.height / self.sy + 2.0 * eps,
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct ModalScrim {
    layer: Layer,
    extent: Option<NodeId>,
    bounds: Rect,
    panel_clip: Option<(TransformSpace, ClipBox)>,
    portal_host_panel: Option<NodeId>,
    portal_clips_frozen: bool,
    presence: f32,
}

#[derive(Debug, Clone, Copy)]
struct BackdropEffect {
    owner: NodeId,
    extent: Option<NodeId>,
    bounds: Rect,
    scale: f32,
    offset: [f32; 2],
    radius: f32,
    fill: Color,
}

fn backdrop_effects(
    tree: &UiTree,
    surface: NodeId,
    scrims: &[ModalScrim],
    effects: &mut Vec<BackdropEffect>,
) {
    effects.clear();
    if scrims.is_empty() || tree.reduced_motion() || tree.theme_high_contrast(surface) {
        return;
    }
    for &scrim in scrims {
        if tree.theme_high_contrast(scrim.layer.root)
            || scrim
                .extent
                .is_some_and(|extent| tree.theme_high_contrast(extent))
        {
            continue;
        }
        let raw_scale = scrim.layer.backdrop_scale;
        if !raw_scale.is_finite() || raw_scale <= 0.0 || raw_scale >= 1.0 {
            continue;
        }
        let presence = scrim.presence;
        let scale = (1.0 - (1.0 - raw_scale) * presence).clamp(f32::EPSILON, 1.0);
        if scale >= 1.0 - 1e-5 {
            continue;
        }
        let offset = [
            if scrim.layer.backdrop_offset[0].is_finite() {
                scrim.layer.backdrop_offset[0] * presence
            } else {
                0.0
            },
            if scrim.layer.backdrop_offset[1].is_finite() {
                scrim.layer.backdrop_offset[1] * presence
            } else {
                0.0
            },
        ];
        let radius = if scrim.layer.backdrop_radius.is_finite() {
            scrim.layer.backdrop_radius.max(0.0) * presence
        } else {
            0.0
        };
        let fill = Color {
            a: paint_opacity(scrim.layer.backdrop_fill.a * presence),
            ..scrim.layer.backdrop_fill
        };
        let candidate = BackdropEffect {
            owner: scrim.layer.root,
            extent: scrim.extent,
            bounds: scrim.bounds,
            scale,
            offset,
            radius,
            fill,
        };
        if let Some(existing) = effects
            .iter_mut()
            .find(|existing| existing.extent == candidate.extent)
        {
            if candidate.scale < existing.scale {
                *existing = candidate;
            }
        } else {
            effects.push(candidate);
        }
    }
}

fn backdrop_affine(bounds: Rect, scale: f32, offset: [f32; 2]) -> Affine2d {
    let [ox, oy] = if offset[1] > 0.0 {
        [bounds.x + bounds.width * 0.5, bounds.y]
    } else if offset[1] < 0.0 {
        [bounds.x + bounds.width * 0.5, bounds.y + bounds.height]
    } else if offset[0] < 0.0 {
        [bounds.x + bounds.width, bounds.y + bounds.height * 0.5]
    } else if offset[0] > 0.0 {
        [bounds.x, bounds.y + bounds.height * 0.5]
    } else {
        [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ]
    };
    Affine2d::from_cols(
        [scale, 0.0],
        [0.0, scale],
        [
            (1.0 - scale) * ox + offset[0],
            (1.0 - scale) * oy + offset[1],
        ],
    )
}

fn modal_scrims(tree: &UiTree, surface: NodeId, scrims: &mut Vec<ModalScrim>) {
    scrims.clear();
    if !tree.is_available(surface) {
        return;
    }
    let Some(viewport) = tree.placement_viewport(surface) else {
        return;
    };
    for layer in tree
        .surface_layers(surface)
        .filter(|layer| layer.kind == LayerKind::Modal && !tree.is_portal_non_modal(layer.root))
    {
        let eligibility = tree.eligibility(layer.root);
        let exiting = tree.pseudo_state(layer.root).contains(PseudoState::EXITING);
        if !(eligibility.is_interaction_branch()
            && tree.interaction_mount_live(layer.root)
            && tree.portal_is_live(layer.root)
            || exiting && eligibility.is_painted())
        {
            continue;
        }
        let extent = tree.layer_local_extent(layer.root);
        let (bounds, panel_clip, portal_host_panel, portal_clips_frozen) = if extent.is_none() {
            (viewport, None, None, false)
        } else if tree.portal_modal_panel(layer.root).is_some()
            || tree.exit_snapshot_portal_space(layer.root).is_some()
        {
            let Some((bounds, world, clip, host_panel, frozen)) =
                tree.portal_modal_area(layer.root)
            else {
                continue;
            };
            let contour = clip.resolve(tree.space_snap(layer.root, world));
            let rectangular = contour.axes == [true; 2]
                && contour.radii == [0.0; 4]
                && world.affine().is_some_and(|affine| {
                    let [_, b, c, _, _, _] = affine.to_cols_array();
                    b == 0.0 && c == 0.0
                });
            if rectangular {
                let Some(bounds) = world
                    .contour_bounds(contour)
                    .and_then(|rect| rect.intersection(bounds))
                else {
                    continue;
                };
                (bounds, None, host_panel, frozen)
            } else {
                (bounds, Some((world, clip)), host_panel, frozen)
            }
        } else {
            let Some(bounds) = extent
                .and_then(|node| tree.mount_interaction_bounds(node))
                .and_then(|bounds| bounds.intersection(viewport))
            else {
                continue;
            };
            (bounds, None, None, false)
        };
        let mut presence = paint_opacity(tree.styles.flags[layer.root].opacity)
            * paint_opacity(layer.scrim_opacity);
        if panel_clip.is_some() {
            presence *= scrims
                .iter()
                .filter(|scrim: &&ModalScrim| {
                    scrim.extent.is_none()
                        && (scrim.layer.scrim_color.a > 0.0 || scrim.layer.backdrop_blur > 0.0)
                })
                .map(|scrim| 1.0 - scrim.presence)
                .product::<f32>();
        }
        if presence > 0.0 {
            scrims.push(ModalScrim {
                layer,
                extent,
                bounds,
                panel_clip,
                portal_host_panel,
                portal_clips_frozen,
                presence,
            });
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ScrimRegion {
    bounds: Rect,
    remaining: f32,
    upper_alpha: f32,
}

impl ScrimRegion {
    fn cover(&mut self, upper: ModalScrim) {
        let weight = self.remaining * upper.presence;
        self.upper_alpha += weight * paint_opacity(upper.layer.scrim_color.a);
        self.remaining -= weight;
    }

    fn outside(self, inside: Rect) -> impl Iterator<Item = Self> {
        let [x, y] = [self.bounds.x, self.bounds.y];
        let right = x + self.bounds.width;
        let bottom = y + self.bounds.height;
        let inside_right = inside.x + inside.width;
        let inside_bottom = inside.y + inside.height;
        [
            Rect::new(x, y, self.bounds.width, inside.y - y),
            Rect::new(x, inside_bottom, self.bounds.width, bottom - inside_bottom),
            Rect::new(x, inside.y, inside.x - x, inside.height),
            Rect::new(inside_right, inside.y, right - inside_right, inside.height),
        ]
        .into_iter()
        .filter(|&bounds| isolation::has_area(bounds))
        .map(move |bounds| Self { bounds, ..self })
    }
}

fn push_portal_ancestor_clips(
    tree: &UiTree,
    portal_root: NodeId,
    host_panel: Option<NodeId>,
    frozen: bool,
    out: &mut DrawList,
    mut focus_clips: Option<&mut Vec<FocusClip>>,
) -> u16 {
    let mut pushed = 0u16;
    if frozen {
        for clip in tree.exit_snapshot_portal_clips(portal_root) {
            out.push_transform(clip.world.matrix());
            match &clip.shape {
                crate::tree::exit::FrozenPortalClipShape::Box(box_clip, snap) => {
                    out.push(PushClip(ClipShape::Box(*box_clip)));
                    if let Some(clips) = focus_clips.as_deref_mut() {
                        clips.push(FocusClip {
                            contour: box_clip.resolve(*snap),
                            inverse: clip.world.homography().inverse(),
                        });
                    }
                }
                crate::tree::exit::FrozenPortalClipShape::Polygon(poly) => {
                    out.push_clip_polygon(poly.clone());
                }
            }
            out.push(PopTransform);
            pushed = pushed.saturating_add(1);
        }
        return pushed;
    }
    let Some(panel) = host_panel else {
        return 0;
    };
    let _ = tree.visit_route_clips(panel, true, &|_| false, &mut |clip, world| {
        if clip.is_axis_aligned_rect(world) {
            return Some(());
        }
        out.push_transform(world.matrix());
        match clip {
            RouteClip::Box(box_clip, snap) => {
                out.push(PushClip(ClipShape::Box(box_clip)));
                if let Some(clips) = focus_clips.as_deref_mut() {
                    clips.push(FocusClip {
                        contour: box_clip.resolve(snap),
                        inverse: world.homography().inverse(),
                    });
                }
            }
            RouteClip::Polygon(poly) => {
                out.push_clip_polygon(poly.clone());
            }
        }
        out.push(PopTransform);
        pushed = pushed.saturating_add(1);
        Some(())
    });
    pushed
}

// Keep each contribution at its own z position. Normalize the lower alpha for
// source-over compositing so the backdrop gets one crossfade in each region.
fn paint_modal_scrim(
    tree: &UiTree,
    stack: &[ModalScrim],
    regions: &mut Vec<ScrimRegion>,
    out: &mut DrawList,
) -> bool {
    let [scrim, upper @ ..] = stack else {
        return false;
    };
    regions.clear();
    regions.push(ScrimRegion {
        bounds: scrim.bounds,
        remaining: 1.0,
        upper_alpha: 0.0,
    });
    for &upper in upper.iter().rev() {
        if upper.extent.is_none() || upper.extent == scrim.extent {
            for region in regions.iter_mut() {
                region.cover(upper);
            }
        } else if upper.panel_clip.is_none() {
            for index in 0..regions.len() {
                let region = regions[index];
                if region.remaining > 0.0
                    && let Some(overlap) = region.bounds.intersection(upper.bounds)
                {
                    regions.extend(region.outside(overlap));
                    regions[index].bounds = overlap;
                    regions[index].cover(upper);
                }
            }
        }
    }
    let mut painted = false;
    for &region in regions.iter() {
        let weight = scrim.presence * region.remaining;
        let fill = Color {
            a: if region.upper_alpha < 1.0 {
                paint_opacity(scrim.layer.scrim_color.a * weight / (1.0 - region.upper_alpha))
            } else {
                0.0
            },
            ..scrim.layer.scrim_color
        };
        let radius = scrim.layer.backdrop_blur * weight;
        let blur = radius.is_finite() && radius > 0.0;
        if fill.a == 0.0 && !blur {
            continue;
        }
        let clip_local_extent = scrim.extent.is_some();
        if clip_local_extent {
            out.push(PushClip(ClipShape::Box(ClipBox::rect(scrim.bounds))));
        }
        let extra_clips = if clip_local_extent {
            push_portal_ancestor_clips(
                tree,
                scrim.layer.root,
                scrim.portal_host_panel,
                scrim.portal_clips_frozen,
                out,
                None,
            )
        } else {
            0
        };
        if let Some((world, clip)) = scrim.panel_clip {
            out.push_transform(world.matrix());
            out.push(PushClip(ClipShape::Box(clip)));
            out.push(PopTransform);
        }
        if blur {
            label_boundary(tree, scrim.layer.root, "backdrop", out);
            out.push(DrawCmd::BackdropBlur {
                bounds: region.bounds,
                corners: Default::default(),
                radius,
                opacity: 1.0,
                saturation: 1.0 + (tree.backdrop_saturation(scrim.layer.root) - 1.0) * weight,
            });
        }
        if fill.a > 0.0 {
            out.push(DrawCmd::SdfQuad {
                bounds: region.bounds,
                fill,
                border_width: BorderWidths::default(),
                paint: None,
                opacity: 1.0,
            });
        }
        if scrim.panel_clip.is_some() {
            out.push(PopClip);
        }
        for _ in 0..extra_clips {
            out.push(PopClip);
        }
        if clip_local_extent {
            out.push(PopClip);
        }
        painted = true;
    }
    painted
}

fn paint_opacity(opacity: f32) -> f32 {
    0.0_f32.max(opacity).min(1.0)
}

fn project_paint_box(
    tree: &UiTree,
    id: NodeId,
    bounds: Rect,
    parent: ProjectionSpace,
    grid: Option<PixelGrid>,
    transforms: bool,
) -> ProjectedBox {
    tree.project_box(
        id,
        bounds,
        parent,
        grid,
        transforms.then_some(ProjectionDomain::Paint),
    )
}

struct PaintStyle<'a> {
    visual: &'a VisualStyle,
    corners: Corners,
    corner_smoothing: f32,
    border: BorderWidths,
    border_colors: Option<BorderColors>,
    decoration: Option<&'a QuadDecoration>,
    ring_offset: Option<f32>,
    defer_ring: bool,
    backdrop_blur: f32,
}

impl<'a> PaintStyle<'a> {
    fn new(tree: &'a UiTree, id: NodeId) -> Self {
        Self::with_corners_and_smoothing(
            tree,
            id,
            tree.resolved_corners(id),
            tree.resolved_corner_smoothing(id),
        )
    }

    fn with_corners_and_smoothing(
        tree: &'a UiTree,
        id: NodeId,
        corners: Corners,
        corner_smoothing: f32,
    ) -> Self {
        let styles = &tree.styles;
        let direction = tree.layout.direction(id);
        Self {
            visual: &styles.visual[id],
            corners,
            corner_smoothing,
            border: styles.painted_border(id, direction),
            border_colors: styles.resolved_border_colors(id, direction),
            decoration: styles.decoration(id),
            ring_offset: None,
            defer_ring: false,
            backdrop_blur: styles.backdrop_blur(id).copied().unwrap_or_default(),
        }
    }

    fn has_inset_ring(&self) -> bool {
        self.decoration.is_some_and(|decoration| {
            let ring_offset = self.ring_offset.unwrap_or(decoration.ring_offset);
            decoration.ring_width > 0.0
                && decoration.ring_color.a > 0.0
                && ring_offset < 0.0
                && ring_offset.is_finite()
                && decoration.ring_width.is_finite()
        })
    }

    fn deferred_inset_outline(
        &self,
        node: NodeId,
        bounds: Rect,
        opacity: f32,
    ) -> Option<DeferredOutline> {
        let decoration = self.decoration?;
        let ring_offset = self.ring_offset.unwrap_or(decoration.ring_offset);
        (decoration.ring_width > 0.0
            && decoration.ring_color.a > 0.0
            && ring_offset < 0.0
            && ring_offset.is_finite()
            && decoration.ring_width.is_finite())
        .then_some(DeferredOutline {
            node,
            bounds,
            corners: self.corners,
            corner_smoothing: self.corner_smoothing,
            ring_width: decoration.ring_width,
            ring_offset,
            ring_color: decoration.ring_color,
            opacity,
        })
    }

    fn decoration_view(&self) -> Option<QuadDecorationView<'a>> {
        if self.decoration.is_none() && self.border_colors.is_none() {
            return None;
        }
        let mut view = self
            .decoration
            .map_or_else(QuadDecorationView::default, QuadDecoration::as_view);
        view.border_colors = self.border_colors;
        if let Some(offset) = self.ring_offset {
            view.ring_offset = offset;
        }
        if self.defer_ring {
            view.ring_width = 0.0;
            view.ring_offset = 0.0;
            view.ring_color = Color::TRANSPARENT;
        }
        Some(view)
    }

    fn paints_border(&self) -> bool {
        self.decoration
            .is_some_and(|decoration| decoration.border_gradient.is_some())
            || self
                .border_colors
                .map_or(self.visual.border_color.a > 0.0, BorderColors::any_visible)
    }

    fn quad_outsets(&self) -> (f32, Option<f32>) {
        self.decoration.map_or((0.0, None), |decoration| {
            quad_outsets(
                [
                    decoration.ring_width,
                    self.ring_offset.unwrap_or(decoration.ring_offset),
                ],
                decoration.ring_color.a,
                &decoration.shadows,
            )
        })
    }
}

fn paints_quad(style: &PaintStyle<'_>) -> bool {
    style.visual.background.a > 0.0
        || style.paints_border()
        || style.decoration.is_some_and(|decoration| {
            if style.defer_ring {
                !decoration.shadows.is_empty()
                    || decoration.gradient.is_some()
                    || decoration.border_gradient.is_some()
                    || decoration.border_style != Default::default()
            } else {
                *decoration != Default::default()
            }
        })
}

fn paint_deferred_outline(outline: DeferredOutline, out: &mut DrawList) {
    let decoration = out.push_decoration_view(QuadDecorationView::default().with(|d| {
        d.ring_width = outline.ring_width;
        d.ring_offset = outline.ring_offset;
        d.ring_color = outline.ring_color;
    }));
    out.push_quad(
        outline.bounds,
        Color::TRANSPARENT,
        BorderWidths::default(),
        outline.opacity,
        QuadPaint::default().with(|paint| {
            paint.corners = outline.corners;
            paint.corner_smoothing = outline.corner_smoothing;
            paint.decoration = Some(decoration);
        }),
    );
}

fn paints_backdrop(tree: &UiTree, id: NodeId, radius: f32) -> bool {
    radius.is_finite()
        && radius > 0.0
        && tree
            .layers()
            .layer(id)
            .is_none_or(|layer| layer.backdrop_blur <= 0.0)
}

fn quad_outset(style: &PaintStyle<'_>) -> f32 {
    let (shadow, ring) = style.quad_outsets();
    shadow.max(ring.unwrap_or(0.0))
}

fn quad_outsets(ring: [f32; 2], ring_alpha: f32, shadows: &[BoxShadow]) -> (f32, Option<f32>) {
    let finite = |value: f32| {
        if (12.0 * value).is_finite() {
            value
        } else {
            0.0
        }
    };
    let [width, offset] = ring.map(finite);
    let ring = (ring_alpha > 0.0 && width > 0.0).then_some((offset + width).max(0.0));
    let shadow = shadows
        .iter()
        .take(fret_render::MAX_BOX_SHADOWS)
        .fold(0.0_f32, |outset, shadow| outset.max(shadow.outer_outset()));
    (shadow, ring)
}

#[inline]
pub(crate) fn mirror_rtl(tree: &UiTree, id: NodeId) -> bool {
    tree.styles.rtl_mirrors.contains_key(id) && tree.layout.direction(id).is_rtl()
}

fn icon_reflection(tree: &UiTree, id: NodeId, content: Rect) -> Option<Affine2d> {
    mirror_rtl(tree, id).then(|| {
        Affine2d::from_cols(
            [-1.0, 0.0],
            [0.0, 1.0],
            [2.0 * content.x + content.width, 0.0],
        )
    })
}

fn icon_paint_bounds(
    tree: &UiTree,
    id: NodeId,
    icon: &Icon,
    space: ProjectionSpace,
) -> Option<Rect> {
    let content = tree
        .content_bounds(id)
        .filter(|&rect| isolation::has_area(rect))?;
    let world = icon_reflection(tree, id, content).map_or(space.world, |mirror| {
        space.world.compose(TransformSpace::Affine(mirror))
    });
    let snap = (!space.preserve_pixel_edges)
        .then(|| tree.space_snap(id, world))
        .flatten();
    world.bounds(icon.paint_bounds(content, snap))
}

fn paint_node_background(
    tree: &UiTree,
    id: NodeId,
    style: &PaintStyle<'_>,
    bounds: Rect,
    opacity: f32,
    out: &mut DrawList,
    cache: Option<&mut RichCache>,
) {
    let background = tree.themed_background(id);
    let (gradient, image) = if background == Default::default() {
        (None, None)
    } else {
        let slots = tree.resolve_themed_background(id, background, out);
        if let Some(cache) = cache {
            cache.bind_theme(id, out.commands().len(), slots);
        }
        slots
    };
    let view = style.decoration_view().map(|mut view| {
        if gradient.is_some() {
            view.gradient = None;
        }
        view
    });
    let border = style.border.sanitized();
    let fill = style.visual.background;
    let corners = style.corners;
    let push_fill = |out: &mut DrawList, paint| {
        if let Some(gradient) = gradient {
            out.push_gradient_quad(bounds, gradient, border, opacity, paint);
        } else {
            out.push_quad(bounds, fill, border, opacity, paint);
        }
    };
    let Some(image) = image else {
        if gradient.is_some() || paints_quad(style) {
            let decoration = view.map(|view| out.push_decoration_view(view));
            push_fill(
                out,
                QuadPaint::default().with(|paint| {
                    paint.border_color = style.visual.border_color;
                    paint.corners = corners;
                    paint.corner_smoothing = style.corner_smoothing;
                    paint.decoration = decoration;
                }),
            );
        }
        return;
    };

    let mut outer = SmallVec::<[BoxShadow; fret_render::MAX_BOX_SHADOWS]>::new();
    let mut inset = SmallVec::<[BoxShadow; fret_render::MAX_BOX_SHADOWS]>::new();
    if let Some(view) = view {
        for &shadow in view.shadows.iter().take(fret_render::MAX_BOX_SHADOWS) {
            if shadow.inset() {
                inset.push(shadow);
            } else {
                outer.push(shadow);
            }
        }
    }
    if fill.a > 0.0
        || gradient.is_some()
        || !outer.is_empty()
        || view.is_some_and(|view| view.gradient.is_some())
    {
        let decoration = view.map(|view| {
            out.push_decoration_view(view.with(|decoration| {
                decoration.ring_width = 0.0;
                decoration.shadows = &outer;
                decoration.border_colors = None;
                decoration.border_gradient = None;
            }))
        });
        push_fill(
            out,
            QuadPaint::default().with(|paint| {
                paint.corners = corners;
                paint.corner_smoothing = style.corner_smoothing;
                paint.decoration = decoration;
            }),
        );
    }
    out.push_bg_image_paint(
        bounds,
        image,
        TexturePaint::default().with(|paint| {
            paint.corners = corners;
            paint.corner_smoothing = style.corner_smoothing;
        }),
        opacity,
        tree.layout.direction(id).is_rtl(),
    );
    if style.paints_border()
        || !inset.is_empty()
        || view.is_some_and(|view| view.ring_width > 0.0 && view.ring_color.a > 0.0)
    {
        let decoration = view.map(|view| {
            out.push_decoration_view(view.with(|decoration| {
                decoration.gradient = None;
                decoration.shadows = &inset;
            }))
        });
        out.push_quad(
            bounds,
            Color::TRANSPARENT,
            border,
            opacity,
            QuadPaint::default().with(|paint| {
                paint.border_color = style.visual.border_color;
                paint.corners = corners;
                paint.corner_smoothing = style.corner_smoothing;
                paint.decoration = decoration;
            }),
        );
    }
}

#[inline]
fn paint_node(
    tree: &UiTree,
    root: NodeId,
    id: NodeId,
    (style, bounds, text_bounds, opacity, visible, text_allowed): (
        &PaintStyle<'_>,
        Rect,
        Rect,
        f32,
        bool,
        bool,
    ),
    (text_cache, scale, root_font_size): (&mut TextLayoutCache, f32, f32),
    sample: Option<ProjectedBox>,
    (out, cache): (&mut DrawList, Option<&mut RichCache>),
) {
    if visible && paints_backdrop(tree, id, style.backdrop_blur) {
        let smoothed = style.corner_smoothing > 0.0 && style.corners != Corners::default();
        if smoothed {
            out.push(PushClip(ClipShape::Box(
                ClipBox::new(bounds, style.corners).with_corner_smoothing(style.corner_smoothing),
            )));
        }
        label_boundary(tree, id, "backdrop", out);
        out.push(DrawCmd::BackdropBlur {
            bounds,
            corners: if smoothed {
                Corners::default()
            } else {
                style.corners
            },
            radius: style.backdrop_blur,
            opacity,
            saturation: tree.backdrop_saturation(id),
        });
        if smoothed {
            out.push(PopClip);
        }
    }
    if visible {
        paint_node_background(tree, id, style, bounds, opacity, out, cache);
    }
    let tint = || style.visual.tint.modulate_alpha(opacity);
    let paint_fallback = |out: &mut DrawList| {
        if visible
            && let Some(fill) = tree
                .texture_resource(id)
                .and_then(|resource| resource.fallback_color)
            && fill.a > 0.0
        {
            out.push_quad(
                bounds,
                fill,
                BorderWidths::default(),
                opacity,
                QuadPaint::default().with(|paint| {
                    paint.corners = style.corners;
                    paint.corner_smoothing = style.corner_smoothing;
                }),
            );
        }
    };
    let kind = &tree.kinds[id];
    if text_allowed && let Some(content) = tree.shaping_text_content(id) {
        text_cache.paint(
            tree,
            root,
            (id, text_bounds, sample),
            (
                content,
                scale,
                root_font_size,
                sample.map_or_else(
                    || tree.clip_snap(root, Affine2d::IDENTITY),
                    |sample| sample.snap,
                ),
            ),
            opacity,
            out,
        );
        return;
    }
    match *kind {
        NodeKind::Box | NodeKind::Text(_) | NodeKind::RichText(_) => {}
        NodeKind::Icon(ref icon) => {
            let color = tree.node_foreground(id).modulate_alpha(opacity);
            if !icon.paths().is_empty()
                && color.a > 0.0
                && let Some(content) = tree.content_bounds(id)
                && content.width > 0.0
                && content.height > 0.0
            {
                let moving = sample.and_then(|sample| {
                    sample.glide.map(|glide| {
                        let fitted = |bounds| {
                            let content = tree.content_in_box(id, bounds);
                            let fit = icon.fit_rect(content);
                            let reflection = icon_reflection(tree, id, content);
                            (fit, reflection)
                        };
                        let reflect = |(fit, reflection): (Rect, Option<Affine2d>)| {
                            reflection.map_or(fit, |reflection| reflection.bounds(fit))
                        };
                        let local = fitted(sample.outer);
                        let edges = glide.rect(
                            reflect(local),
                            sample.endpoints.map(|bounds| reflect(fitted(bounds))),
                        );
                        (local, edges)
                    })
                });
                if let Some(((local, reflection), edges)) = moving {
                    if edges.width > 0.0
                        && edges.height > 0.0
                        && local.width > 0.0
                        && local.height > 0.0
                    {
                        let fit = reflection.map_or(local, |reflection| reflection.bounds(local));
                        let [sx, sy] = [edges.width / local.width, edges.height / local.height];
                        let map = Affine2d::from_cols(
                            [sx, 0.0],
                            [0.0, sy],
                            [edges.x - fit.x * sx, edges.y - fit.y * sy],
                        );
                        let map = reflection.map_or(map, |reflection| map.compose(reflection));
                        out.push_transform(map.matrix());
                        out.push_icon(icon, local, color);
                        out.push(PopTransform);
                    }
                } else {
                    let reflection = icon_reflection(tree, id, content);
                    if let Some(reflection) = reflection {
                        out.push_transform(reflection.matrix());
                    }
                    out.push_icon(icon, content, color);
                    if reflection.is_some() {
                        out.push(PopTransform);
                    }
                }
            }
        }
        NodeKind::Sprite {
            texture,
            mut uv,
            nine_slice,
        } => {
            let Some(texture) = tree.texture_for_paint(id, Some(texture)) else {
                paint_fallback(out);
                return;
            };
            let mirrored = mirror_rtl(tree, id);
            let fit = tree.sprite_fit(id);
            let mut paint = TexturePaint::default().with(|paint| {
                paint.corners = style.corners;
                paint.corner_smoothing = style.corner_smoothing;
                paint.nine_slice = nine_slice;
                paint.nine_slice_style = tree.nine_slice_style(id);
                paint.radial_fill = tree.sprite_radial_fill(id);
                paint.sampling = tree.texture_sampling(id);
            });
            if let Some(region) = tree.resolved_atlas_region(id) {
                if let Some(atlas) = AtlasSpritePaint::new(region, bounds, fit, mirrored, paint) {
                    atlas.push(out, texture, tint());
                }
                return;
            }
            if mirrored {
                std::mem::swap(&mut uv.u0, &mut uv.u1);
                if let Some(insets) = &mut paint.nine_slice {
                    std::mem::swap(&mut insets.left, &mut insets.right);
                }
            }
            paint.nine_slice = paint.nine_slice.filter(|insets| {
                insets.to_array() != [0.0; 4] || paint.nine_slice_style != Default::default()
            });
            out.push_fitted_sprite(bounds, texture, uv, tint(), paint, fit);
        }
        NodeKind::Viewport { texture, uv, .. } => {
            if let Some(texture) = tree.texture_for_paint(id, texture) {
                if let Some((visible, uv)) = tree.viewport_paint_geometry(id, bounds, uv) {
                    label_boundary(tree, id, "viewport", out);
                    out.push_external_texture_paint(
                        visible,
                        texture,
                        uv,
                        tint(),
                        TexturePaint::default().with(|paint| {
                            paint.corners = style.corners;
                            paint.corner_smoothing = style.corner_smoothing;
                            paint.sampling = tree.texture_sampling(id);
                        }),
                    );
                }
            } else {
                paint_fallback(out);
            }
        }
        NodeKind::RenderSlot { id: slot } if visible => {
            label_boundary(tree, id, "render-slot", out);
            out.push(DrawCmd::RenderSlot { id: slot, bounds });
        }
        NodeKind::Custom {
            material,
            vertex_count,
        } if material.0 != 0
            && tree
                .material_paint_leases
                .get(id)
                .is_none_or(|lease| lease.permits(material)) =>
        {
            let payload = tree
                .material_parameters
                .get(id)
                .map_or(&[][..], |p| &p.bytes[..usize::from(p.len)]);
            label_boundary(tree, id, "custom-material", out);
            out.push_material(bounds, material, payload, opacity, vertex_count);
        }
        NodeKind::RenderSlot { .. } | NodeKind::Custom { .. } => {}
    }
}

fn label_boundary(tree: &UiTree, id: NodeId, kind: &str, out: &mut DrawList) {
    if !out.debug_labels_enabled() {
        return;
    }
    let index = out.commands().len() as u32;
    if let Some(label) = tree.node_debug_label(id) {
        out.record_debug_label(index, label);
    } else if let Some(key) = tree.key(id).filter(|_| {
        !tree
            .semantic_flags(id)
            .contains(crate::semantics::SemanticsFlags::SECRET)
    }) {
        out.record_debug_label_fmt(index, format_args!("{kind} #{key}"));
    } else {
        out.record_debug_label_fmt(index, format_args!("{kind} #{}", id.semantics_id()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_render::{Color, QuadDecoration};

    fn painted_box(tree: &mut UiTree, parent: Option<NodeId>, background: Color) -> NodeId {
        let style = crate::NodeStyle::default().with(|style| style.background = background);
        let id = match parent {
            Some(parent) => tree.spawn_child(parent, NodeKind::Box, style).unwrap(),
            None => tree.spawn(NodeKind::Box, style),
        };
        tree.set_bounds(id, Rect::new(0.0, 0.0, 20.0, 20.0));
        id
    }

    #[test]
    fn window_focus_invalidates_retained_frame_without_a_focused_seat() {
        let mut tree = UiTree::new();
        let root = painted_box(&mut tree, None, Color::WHITE);
        let mut text = TextLayoutCache::new();
        let mut paint = PaintCache::new();
        let mut list = DrawList::new();
        for active in [true, false, true] {
            assert!(tree.focused_seats().next().is_none());
            let _ = tree.dispatch(
                root,
                crate::InputEvent::WindowFocus(active),
                Default::default(),
            );
            extract_draw_list_unobserved(&tree, root, &mut text, &mut paint, 1., &mut list);
            assert_eq!(paint.retained.unwrap().window_focused, active);
            assert!(paint.last_stats().visited_nodes() > 0);
            extract_draw_list_unobserved(&tree, root, &mut text, &mut paint, 1., &mut list);
            assert_eq!(paint.last_stats().visited_nodes(), 0);
        }
    }

    #[test]
    fn paint_order_reuses_alternating_roots_and_refreshes_their_revisions_independently() {
        let mut tree = UiTree::new();
        let mut foreign = UiTree::new();
        let first = painted_box(&mut tree, None, Color::WHITE);
        let second = painted_box(&mut tree, None, Color::BLACK);
        let foreign_root = painted_box(&mut foreign, None, Color::BLACK);
        assert_eq!(first, foreign_root);

        let mut text = TextLayoutCache::new();
        let mut paint = PaintCache::new();
        let mut list = DrawList::new();
        let mut extract = |tree: &UiTree, root, paint: &mut PaintCache| {
            extract_draw_list_unobserved(tree, root, &mut text, paint, 1.0, &mut list);
            list.commands()
                .iter()
                .filter_map(|command| match command {
                    DrawCmd::SdfQuad { fill, .. } => Some(*fill),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        let first_key = (tree.id(), first);
        let second_key = (tree.id(), second);
        let old_revision = Some(tree.paint_order_revision());
        assert_eq!(extract(&tree, first, &mut paint), [Color::WHITE]);
        let first_order = paint.orders[&first_key].nodes.as_ptr();
        assert_eq!(extract(&tree, second, &mut paint), [Color::BLACK]);
        let second_order = paint.orders[&second_key].nodes.as_ptr();
        assert_eq!(extract(&foreign, foreign_root, &mut paint), [Color::BLACK]);
        assert_eq!(extract(&tree, first, &mut paint), [Color::WHITE]);
        assert_eq!(extract(&tree, second, &mut paint), [Color::BLACK]);
        assert_eq!(paint.orders.len(), 3);
        assert_eq!(paint.orders[&first_key].nodes.as_ptr(), first_order);
        assert_eq!(paint.orders[&second_key].nodes.as_ptr(), second_order);

        let child = painted_box(&mut tree, Some(first), Color::BLACK);
        assert_eq!(
            extract(&tree, first, &mut paint),
            [Color::WHITE, Color::BLACK]
        );
        let revision = Some(tree.paint_order_revision());
        assert_ne!(revision, old_revision);
        assert_eq!(paint.orders[&first_key].revision, revision);
        assert_eq!(paint.orders[&second_key].revision, old_revision);
        assert_eq!(extract(&tree, second, &mut paint), [Color::BLACK]);
        assert_eq!(paint.orders[&second_key].revision, revision);

        let _ = tree.remove_subtree(child);
        assert_eq!(extract(&tree, first, &mut paint), [Color::WHITE]);
        let _ = tree.remove_subtree(first);
        assert!(extract(&tree, first, &mut paint).is_empty());
        assert!(!paint.orders.contains_key(&first_key));
    }

    #[test]
    fn invalid_shadow_and_ring_components_leave_finite_paint_bounds() {
        let style = crate::NodeStyle::default().with(|style| {
            style.decoration = Some(QuadDecoration::default().with(|decoration| {
                decoration.shadows = smallvec::smallvec![
                    fret_render::BoxShadow::new(
                        [f32::INFINITY, 4.0],
                        2.0,
                        f32::NAN,
                        Color::BLACK,
                        false
                    ),
                    fret_render::BoxShadow::new([-7.0, 1.0], 2.0, -2.0, Color::WHITE, false),
                    fret_render::BoxShadow::default()
                        .with_blur(50.0)
                        .with_color(Color::WHITE)
                        .with_inset(true),
                ];
                decoration.ring_width = 2.0;
                decoration.ring_offset = f32::INFINITY;
                decoration.ring_color = Color::WHITE;
            }));
        });
        let mut tree = UiTree::new();
        let id = tree.spawn(NodeKind::Box, style);
        assert_eq!(quad_outset(&PaintStyle::new(&tree, id)), 13.0);
    }

    #[test]
    fn container_inset_outline_paints_after_clipped_children() {
        let mut tree = UiTree::new();
        let container = tree.spawn(
            NodeKind::Box,
            crate::NodeStyle::default().with(|style| {
                style.overflow_x = crate::layout::Overflow::Clip;
                style.overflow_y = crate::layout::Overflow::Clip;
                style.corners = Corners::all(8.0);
                style.corner_smoothing = Some(0.6);
                style.decoration = Some(QuadDecoration::default().with(|decoration| {
                    decoration.ring_width = 2.0;
                    decoration.ring_offset = -2.0;
                    decoration.ring_color = Color::WHITE;
                }));
            }),
        );
        tree.set_bounds(container, Rect::new(0.0, 0.0, 100.0, 80.0));
        let child = tree
            .spawn_child(
                container,
                NodeKind::Box,
                crate::NodeStyle::default().with(|style| {
                    style.background = Color::from_srgb8(230, 199, 106, 255);
                }),
            )
            .unwrap();
        tree.set_bounds(child, Rect::new(0.0, 0.0, 100.0, 80.0));
        let mut text = TextLayoutCache::new();
        let mut paint = PaintCache::new();
        let mut list = DrawList::new();
        extract_draw_list_unobserved(&tree, container, &mut text, &mut paint, 1.0, &mut list);

        let child_pos = list
            .commands()
            .iter()
            .position(|cmd| {
                matches!(
                    cmd,
                    DrawCmd::SdfQuad { fill, .. } if *fill == Color::from_srgb8(230, 199, 106, 255)
                )
            })
            .expect("opaque child quad emitted");
        let pop_clip_pos = list
            .commands()
            .iter()
            .rposition(|cmd| matches!(cmd, DrawCmd::PopClip))
            .expect("overflow clip popped");
        let ring_pos = list
            .commands()
            .iter()
            .position(|cmd| {
                let DrawCmd::SdfQuad {
                    paint: Some(quad_id),
                    ..
                } = cmd
                else {
                    return false;
                };
                let Some(paint) = list.quad_paint(*quad_id) else {
                    return false;
                };
                let Some(dec_id) = paint.decoration else {
                    return false;
                };
                list.decoration(dec_id)
                    .is_some_and(|d| d.ring_width == 2.0 && d.ring_offset == -2.0)
            })
            .expect("inset focus ring emitted");
        assert!(
            child_pos < pop_clip_pos && pop_clip_pos < ring_pos,
            "inset outline must paint after clipped children: child={child_pos}, pop_clip={pop_clip_pos}, ring={ring_pos}"
        );
    }
}
