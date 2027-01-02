use std::{collections::VecDeque, iter::successors, num::NonZeroUsize};

use fret_core::{
    ClipPath, EffectiveWakeSource, NodeId, NodeStyle, OccupantId, PointerFilter, PseudoState,
    RoutingEvent, RoutingReason, RoutingTraceEntry, RoutingTraceSubscription, ScrollCandidate,
    ScrollDecision, UiTree, WakeDemand, WakeLeaseSnapshot, WakeReason,
    behaviors::LayerKind,
    layout::{Display, FlexDirection, Length, Overflow, Position},
};
use fret_data::UiValue;
use fret_render::{Homography2d, Rect};

use crate::{
    skin::{list, object},
    views::{enum_name, node_value},
};

mod reactive;

pub use reactive::{
    NodeDependencyTrace, ReactiveBinding, ReactiveEdge, ReactiveEdgeDiagnostic, ReactivePath,
};

/// A recorded route with context from the current tree. The route keeps the original
/// blocker identity even if the node has since been removed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InputDiagnostic<'a> {
    pub(crate) sequence: u64,
    pub(crate) route: &'a RoutingTraceEntry,
    pub(crate) explanation: &'static str,
    pub(crate) blocker_pointer_filter: Option<PointerFilter>,
    pub(crate) blocker_clip_axes: Option<[bool; 2]>,
    pub(crate) blocker_layer: Option<LayerKind>,
    pub(crate) blocker_exiting: bool,
}

impl<'a> InputDiagnostic<'a> {
    /// Sequence number locating this entry in the recorded input history.
    pub const fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Original hit test, routing decisions, and dispatch outcome.
    pub const fn route(&self) -> &'a RoutingTraceEntry {
        self.route
    }

    /// Human-readable reason for the recorded routing outcome.
    pub const fn explanation(&self) -> &'static str {
        self.explanation
    }

    /// Current pointer policy of the blocking node, when still available.
    pub const fn blocker_pointer_filter(&self) -> Option<PointerFilter> {
        self.blocker_pointer_filter
    }

    /// Horizontal and vertical clipping flags read from the live blocker.
    pub const fn blocker_clip_axes(&self) -> Option<[bool; 2]> {
        self.blocker_clip_axes
    }

    /// Layer category when the blocking node is a current layer root.
    pub const fn blocker_layer(&self) -> Option<LayerKind> {
        self.blocker_layer
    }

    /// A recorded blocker or skipped candidate belongs to a currently exiting branch.
    pub const fn blocker_exiting(&self) -> bool {
        self.blocker_exiting
    }

    fn new(sequence: u64, route: &'a RoutingTraceEntry, tree: &UiTree) -> Self {
        let blocker = route.blocked_by();
        let exiting = |node| exiting_in_route(tree, route.surface(), node);
        let blocked_by_exit = blocker.is_some_and(exiting);
        let skipped_exit = route.skipped_hits().iter().any(|hit| exiting(hit.node()));
        Self {
            sequence,
            route,
            explanation: explain_route(route),
            blocker_pointer_filter: blocker.and_then(|id| Some(tree.style(id)?.pointer_filter)),
            blocker_clip_axes: blocker
                .filter(|&id| tree.kind(id).is_some())
                .map(|id| tree.clip_axes(id)),
            blocker_layer: blocker
                .filter(|&id| tree.layers().contains(id))
                .and_then(|id| {
                    tree.layers()
                        .paint_order()
                        .find(|layer| layer.root == id)
                        .map(|layer| layer.kind)
                }),
            blocker_exiting: blocked_by_exit || skipped_exit,
        }
    }

    pub(crate) fn model(self) -> UiValue {
        let route = self.route;
        object([
            ("id", self.sequence.into()),
            ("event", enum_name(route.event())),
            ("surface", node_value(Some(route.surface()))),
            ("seat", route.seat().0.into()),
            ("hit_target", node_value(route.hit_target())),
            (
                "hit_path",
                list(route.hit_path().iter().map(|&id| node_value(Some(id)))),
            ),
            (
                "scroll_candidates",
                list(route.scroll_candidates().iter().map(scroll_model)),
            ),
            ("final_target", node_value(route.final_target())),
            ("gesture_owner", node_value(route.gesture_owner())),
            (
                "skipped_hits",
                list(route.skipped_hits().iter().map(|hit| {
                    object([
                        ("node", node_value(Some(hit.node()))),
                        ("reason", enum_name(hit.reason())),
                    ])
                })),
            ),
            ("outcome", enum_name(route.outcome())),
            ("blocked_by", node_value(route.blocked_by())),
            ("reason", enum_name(route.reason())),
            ("explanation", self.explanation.into()),
            ("blocker_exiting", self.blocker_exiting.into()),
            (
                "blocker_pointer_filter",
                self.blocker_pointer_filter.map_or(UiValue::Null, enum_name),
            ),
            (
                "blocker_clip_axes",
                self.blocker_clip_axes.map_or(UiValue::Null, axes_model),
            ),
            (
                "blocker_layer",
                self.blocker_layer.map_or(UiValue::Null, enum_name),
            ),
        ])
    }
}

fn exiting_in_route(tree: &UiTree, surface: NodeId, node: NodeId) -> bool {
    let mut next = Some(node);
    let mut exiting = false;
    while let Some(node) = next {
        exiting |= tree.pseudo_state(node).contains(PseudoState::EXITING);
        if node == surface {
            return exiting;
        }
        next = tree
            .portal_host(node)
            .map(|host| host.panel())
            .or_else(|| tree.layer_surface(node))
            .or_else(|| tree.parent(node));
    }
    false
}

fn explain_route(route: &RoutingTraceEntry) -> &'static str {
    use RoutingReason as R;
    if route.event() == RoutingEvent::Pointer
        && matches!(route.reason(), R::Routed | R::NoTarget | R::NoHandler)
        && let Some(explanation) = route
            .skipped_hits()
            .iter()
            .find_map(|hit| match hit.reason() {
                R::PointerFilter => {
                    Some("Hit-testing skipped a candidate rejected by a pointer filter.")
                }
                R::Clip => Some("Hit-testing skipped a candidate outside its clip."),
                _ => None,
            })
    {
        return explanation;
    }
    match route.reason() {
        R::Routed => "Input reached its target.",
        R::NoTarget => "No eligible target was found.",
        R::NoHandler | R::Chained if only_zero_scroll_ranges(route.scroll_candidates()) => {
            "The scroll candidates had no overflow on the requested axes."
        }
        R::NoHandler => "No handler or scroll container consumed the input.",
        R::NoScrollDelta => "The input supplied no usable scroll delta.",
        R::Scrolled => "A scroll container consumed the delta.",
        R::Contained => "Overscroll containment stopped the remaining delta from chaining.",
        R::LockedScrollBoundary => "The locked gesture target reached its scroll boundary.",
        R::Chained => "The scroll candidate passed the delta along the route.",
        R::WheelHandler => "A wheel handler consumed the input.",
        R::OverlayBoundary
            if matches!(
                route.event(),
                RoutingEvent::Wheel | RoutingEvent::TrackpadScroll(_)
            ) =>
        {
            "The overlay boundary stopped wheel input from reaching the underlying surface."
        }
        R::OverlayBoundary => "The overlay boundary shielded the underlying surface.",
        R::CtrlWheel => "Ctrl+Wheel bypasses default scrolling and is offered to wheel handlers.",
        R::SwallowingUntilEnded => {
            "The scroll owner retired. The gesture is swallowed until it ends."
        }
        R::PointerFilter => "A pointer filter rejected a hit or stopped input propagation.",
        R::Clip => "The hit point was outside the node's clip.",
        R::Capture => "A capture handler intercepted the input.",
        R::ModalTrap => "The active modal or focus scope trapped input inside its boundary.",
        R::ImePreedit => "The focused editor consumed the key during IME composition.",
        R::Ineligible => "The target was ineligible for this input.",
        R::WindowInactive => "The surface has no window focus.",
    }
}

fn only_zero_scroll_ranges(candidates: &[ScrollCandidate]) -> bool {
    let mut axes = candidates.iter().flat_map(|candidate| {
        candidate
            .axes()
            .into_iter()
            .zip(candidate.scroll_limit())
            .filter_map(|(decision, limit)| Some((decision?, limit)))
    });
    let has_no_overflow = |(decision, limit)| decision == ScrollDecision::Chained && limit == 0.0;
    axes.next().is_some_and(has_no_overflow) && axes.all(has_no_overflow)
}

fn scroll_model(candidate: &ScrollCandidate) -> UiValue {
    object([
        ("hit", node_value(Some(candidate.hit()))),
        ("scroll_target", node_value(Some(candidate.scroll_target()))),
        ("scroll_limit", numbers(candidate.scroll_limit())),
        (
            "overscroll_behavior",
            enum_name(candidate.overscroll_behavior()),
        ),
        (
            "axes",
            list(
                candidate
                    .axes()
                    .into_iter()
                    .map(|decision| decision.map_or(UiValue::Null, enum_name)),
            ),
        ),
    ])
}

#[derive(Default)]
pub(crate) struct InputTrace {
    entries: VecDeque<(u64, RoutingTraceEntry)>,
    sequence: u64,
}

impl InputTrace {
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn collect(&mut self, subscription: &RoutingTraceSubscription, capacity: NonZeroUsize) {
        for entry in subscription.drain() {
            if self.entries.len() == capacity.get() {
                self.entries.pop_front();
            }
            self.sequence = self.sequence.wrapping_add(1);
            self.entries.push_back((self.sequence, entry));
        }
    }

    pub fn diagnostics<'a>(
        &'a self,
        tree: &'a UiTree,
    ) -> impl DoubleEndedIterator<Item = InputDiagnostic<'a>> {
        self.entries
            .iter()
            .map(|(sequence, entry)| InputDiagnostic::new(*sequence, entry, tree))
    }
}

/// Geometry and style for one retained node, read after layout. Axes are horizontal and vertical.
#[derive(Debug, Clone, PartialEq)]
pub struct LayoutBlame {
    pub(crate) node: NodeId,
    pub(crate) bounds: Rect,
    pub(crate) parent: Option<NodeId>,
    pub(crate) parent_bounds: Option<Rect>,
    pub(crate) content_bounds: Option<Rect>,
    pub(crate) parent_content_bounds: Option<Rect>,
    pub(crate) layout_metrics: [f32; 4],
    pub(crate) available_size: Option<[f32; 2]>,
    pub(crate) overflow: [Overflow; 2],
    pub(crate) clip_axes: [bool; 2],
    pub(crate) display: Display,
    pub(crate) flex_shrink: f32,
    pub(crate) scroll_limit: [f32; 2],
    pub(crate) issues: Vec<LayoutIssue>,
}

impl LayoutBlame {
    /// Retained element whose settled layout was inspected.
    pub const fn node(&self) -> NodeId {
        self.node
    }

    /// Computed layout box of the inspected element.
    pub const fn bounds(&self) -> Rect {
        self.bounds
    }

    /// The nearest ancestor with a layout box. `Display::Contents` wrappers are skipped.
    pub const fn parent(&self) -> Option<NodeId> {
        self.parent
    }

    /// Layout box of the nearest box-generating ancestor, if present.
    pub const fn parent_bounds(&self) -> Option<Rect> {
        self.parent_bounds
    }

    /// Available content box before scrolling and visual transforms.
    pub const fn content_bounds(&self) -> Option<Rect> {
        self.content_bounds
    }

    /// Parent's available content area used to diagnose overflow.
    pub const fn parent_content_bounds(&self) -> Option<Rect> {
        self.parent_content_bounds
    }

    /// Settled `self.width`, `self.height`, `self.content-width` and `self.content-height`.
    pub const fn layout_metrics(&self) -> [f32; 4] {
        self.layout_metrics
    }

    /// Placement constraint for `self.available-width` and `self.available-height`, when present.
    pub const fn available_size(&self) -> Option<[f32; 2]> {
        self.available_size
    }

    /// Horizontal and vertical overflow policies on the inspected element.
    pub const fn overflow(&self) -> [Overflow; 2] {
        self.overflow
    }

    /// Axes on which this element clips descendants, horizontal first.
    pub const fn clip_axes(&self) -> [bool; 2] {
        self.clip_axes
    }

    /// Display mode determining whether this element generates a box.
    pub const fn display(&self) -> Display {
        self.display
    }

    /// Shrink factor used to diagnose collapse on a flex container's main axis.
    pub const fn flex_shrink(&self) -> f32 {
        self.flex_shrink
    }

    /// Signed far-edge offsets measured from the layout origin.
    pub const fn scroll_limit(&self) -> [f32; 2] {
        self.scroll_limit
    }

    /// Layout conditions that may explain missing or clipped content.
    pub fn issues(&self) -> &[LayoutIssue] {
        &self.issues
    }
}

/// Evidence from settled geometry and styles that can explain a visibility problem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LayoutIssue {
    /// The element contributes children to layout without generating its own box.
    DisplayContents,
    /// A display rule removes this branch from layout.
    DisplayNone {
        /// Node whose display mode suppresses the branch.
        by: NodeId,
    },
    /// The computed box has no positive extent on at least one axis.
    ZeroSize {
        /// Collapsed dimensions in horizontal, vertical order.
        axes: [bool; 2],
    },
    /// A positive size request collapsed with flex shrinking enabled.
    FlexShrink {
        /// Flex container establishing the affected main axis.
        parent: NodeId,
        /// Main axis index, zero for horizontal and one for vertical.
        axis: usize,
    },
    /// The computed box extends beyond the parent's content area.
    ParentOverflow {
        /// Container whose content bounds were exceeded.
        parent: NodeId,
        /// Overflowing dimensions in horizontal, vertical order.
        axes: [bool; 2],
    },
    /// The element's contents exceed the available space.
    ContentOverflow {
        /// Dimensions with excess content, horizontal first.
        axes: [bool; 2],
    },
    /// An ancestor's overflow clip cuts into the computed box.
    Clipped {
        /// Ancestor imposing the clip.
        by: NodeId,
        /// Clipped dimensions in horizontal, vertical order.
        axes: [bool; 2],
    },
    /// Part of the box lies outside a shaped clip.
    ClipPath {
        /// Node contributing the clip path.
        by: NodeId,
    },
}

impl LayoutIssue {
    /// Returns a displayable explanation of the detected layout condition.
    pub fn explanation(self) -> &'static str {
        match self {
            Self::DisplayContents => {
                "Display::Contents flattens the children into the parent layout and generates no box."
            }
            Self::DisplayNone { .. } => "Display::None suppresses layout for this branch.",
            Self::ZeroSize { .. } => "The computed box has zero extent on the indicated axes.",
            Self::FlexShrink { .. } => {
                "The item's positive requested size collapsed on the parent's main axis with flex-shrink enabled."
            }
            Self::ParentOverflow { .. } => {
                "The computed box extends outside the parent's content box."
            }
            Self::ContentOverflow { .. } => {
                "Content extends beyond this container's available area."
            }
            Self::Clipped { .. } => "The box extends past the indicated ancestor's overflow clip.",
            Self::ClipPath { .. } => "The box extends outside the indicated node's clip path.",
        }
    }

    fn model(self) -> UiValue {
        let (kind, by, axes) = match self {
            Self::DisplayContents => ("DisplayContents", None, [false; 2]),
            Self::DisplayNone { by } => ("DisplayNone", Some(by), [false; 2]),
            Self::ZeroSize { axes } => ("ZeroSize", None, axes),
            Self::FlexShrink { parent, axis } => {
                ("FlexShrink", Some(parent), [axis == 0, axis == 1])
            }
            Self::ParentOverflow { parent, axes } => ("ParentOverflow", Some(parent), axes),
            Self::ContentOverflow { axes } => ("ContentOverflow", None, axes),
            Self::Clipped { by, axes } => ("Clipped", Some(by), axes),
            Self::ClipPath { by } => ("ClipPath", Some(by), [false; 2]),
        };
        object([
            ("kind", kind.into()),
            ("node", node_value(by)),
            ("axes", axes_model(axes)),
            ("explanation", self.explanation().into()),
        ])
    }
}

struct ActiveClipper {
    node: NodeId,
    clip_axes: [bool; 2],
    inverse: Homography2d,
    clip_rect: Option<Rect>,
    clip_path: Option<(ClipPath, Rect)>,
}

impl ActiveClipper {
    fn from_node(tree: &UiTree, by: NodeId, style: &NodeStyle) -> Option<Self> {
        if style.display == Display::Contents {
            return None;
        }
        let clip_axes = tree.clip_axes(by);
        if !clip_axes.contains(&true) && style.clip_path.is_none() {
            return None;
        }
        let inverse = tree.world_homography(by)?.inverse()?;
        let clip_rect = if clip_axes.contains(&true) {
            tree.scroll_viewport_rect(by)
                .or_else(|| inverse.bounds(tree.box_model(by)?.padding()))
        } else {
            None
        };
        let clip_path = style.clip_path.clone().and_then(|path| {
            let clip = tree.local_bounds(by)?;
            Some((path, Rect::new(0.0, 0.0, clip.width, clip.height)))
        });
        Some(Self {
            node: by,
            clip_axes,
            inverse,
            clip_rect,
            clip_path,
        })
    }

    fn check(&self, world: Homography2d, local: Rect, issues: &mut Vec<LayoutIssue>) {
        let projection = self.inverse.compose(world);
        if self.clip_axes.contains(&true)
            && let Some(clip) = self.clip_rect
            && let Some(rect) = projection.bounds(local)
        {
            let outside = outside_axes(rect, clip);
            let axes = [
                outside[0] && self.clip_axes[0],
                outside[1] && self.clip_axes[1],
            ];
            if axes.contains(&true) {
                issues.push(LayoutIssue::Clipped {
                    by: self.node,
                    axes,
                });
            }
        }
        if let Some((ref path, clip_rect)) = self.clip_path
            && let Some(polygon) = path.resolve(clip_rect)
            && [
                [0.0, 0.0],
                [local.width, 0.0],
                [0.0, local.height],
                [local.width, local.height],
            ]
            .into_iter()
            .filter_map(|point| projection.point(point))
            .any(|point| !polygon.contour().contains(point))
        {
            issues.push(LayoutIssue::ClipPath { by: self.node });
        }
    }
}

fn collect_clippers_from(tree: &UiTree, start: Option<NodeId>, out: &mut Vec<ActiveClipper>) {
    out.clear();
    let Some(start) = start else {
        return;
    };
    let mut chain = Vec::new();
    let mut cursor = Some(start);
    while let Some(id) = cursor {
        chain.push(id);
        cursor = clip_parent(tree, id);
    }
    for id in chain.into_iter().rev() {
        if let Some(style) = tree.style(id)
            && let Some(clipper) = ActiveClipper::from_node(tree, id, &style)
        {
            out.push(clipper);
        }
    }
}

impl LayoutBlame {
    /// Inspects the node and each containing layout ancestor, nearest first. Each entry
    /// reports its own collapse and overflow issues and the clips affecting it.
    pub fn inspect_containers(tree: &UiTree, node: NodeId) -> impl Iterator<Item = Self> + '_ {
        let chain: Vec<NodeId> = successors(Some(node), |&id| tree.layout_parent(id)).collect();
        let mut results = Vec::with_capacity(chain.len());
        let mut nearest_none: Option<NodeId> = None;
        let mut nearest_box_parent: Option<(NodeId, NodeStyle)> = None;
        let mut active_clippers = Vec::new();

        for idx in (0..chain.len()).rev() {
            let id = chain[idx];
            let Some(style) = tree.style(id) else {
                active_clippers.clear();
                continue;
            };
            let parent_in_chain = chain.get(idx + 1).copied();
            let expected_clip_parent = clip_parent(tree, id);
            if expected_clip_parent != parent_in_chain {
                collect_clippers_from(tree, expected_clip_parent, &mut active_clippers);
            }
            if style.display == Display::None {
                nearest_none = Some(id);
            }
            if let Some(bounds) = tree.bounds(id) {
                results.push(Self::inspect_with_context(
                    tree,
                    id,
                    &style,
                    bounds,
                    nearest_none,
                    nearest_box_parent
                        .as_ref()
                        .map(|(pid, pstyle)| (*pid, pstyle)),
                    &active_clippers,
                ));
            }
            if style.display != Display::Contents {
                if let Some(clipper) = ActiveClipper::from_node(tree, id, &style) {
                    active_clippers.push(clipper);
                }
                nearest_box_parent = Some((id, style));
            }
        }
        results.reverse();
        results.into_iter()
    }

    /// Inspects the physical layout ancestry and the node's layer-local overflow clips.
    /// Clip issues compare bounds in the clipping ancestor's coordinate space.
    pub fn inspect(tree: &UiTree, node: NodeId) -> Option<Self> {
        let style = tree.style(node)?;
        let bounds = tree.bounds(node)?;
        let ancestors = successors(Some(node), |&id| tree.layout_parent(id))
            .filter_map(|id| Some((id, tree.style(id)?)));
        let parent = ancestors
            .clone()
            .skip(1)
            .find(|(_, style)| style.display != Display::Contents);
        let display_none = ancestors
            .clone()
            .find(|(_, style)| style.display == Display::None)
            .map(|(by, _)| by);
        let mut active_clippers = Vec::new();
        if display_none.is_none() && style.display != Display::Contents {
            collect_clippers_from(tree, clip_parent(tree, node), &mut active_clippers);
        }
        Some(Self::inspect_with_context(
            tree,
            node,
            &style,
            bounds,
            display_none,
            parent.as_ref().map(|(pid, pstyle)| (*pid, pstyle)),
            &active_clippers,
        ))
    }

    fn inspect_with_context(
        tree: &UiTree,
        node: NodeId,
        style: &NodeStyle,
        bounds: Rect,
        display_none: Option<NodeId>,
        parent: Option<(NodeId, &NodeStyle)>,
        active_clippers: &[ActiveClipper],
    ) -> Self {
        let parent_id = parent.map(|(id, _)| id);
        let parent_content_bounds = parent_id.and_then(|parent| tree.content_bounds(parent));
        let content_bounds = tree.content_bounds(node);
        let layout_metrics = tree.layout_metrics(node);
        let scroll_limit = tree.scroll_limit(node);
        let mut issues = Vec::new();
        if let Some(by) = display_none {
            issues.push(LayoutIssue::DisplayNone { by });
        } else if style.display == Display::Contents {
            issues.push(LayoutIssue::DisplayContents);
        } else {
            let zero = [bounds.width <= 0.0, bounds.height <= 0.0];
            if zero.contains(&true) {
                issues.push(LayoutIssue::ZeroSize { axes: zero });
            }
            if let Some((parent, parent_style)) = parent {
                let axis = usize::from(matches!(
                    parent_style.flex_direction,
                    FlexDirection::Column | FlexDirection::ColumnReverse
                ));
                let requested = if style.flex_basis == Length::Auto {
                    [style.width, style.height][axis]
                } else {
                    style.flex_basis
                };
                let max = [style.max_width, style.max_height][axis];
                let reveal = [style.reveal_width, style.reveal_height][axis];
                let positive_size = match requested {
                    Length::Px(px) => px > 0.0,
                    Length::Percent(fraction) => {
                        fraction > 0.0
                            && parent_content_bounds
                                .is_some_and(|content| [content.width, content.height][axis] > 0.0)
                    }
                    Length::Rem(rem) => rem > 0.0,
                    Length::Vw(vw) => vw > 0.0,
                    Length::Vh(vh) => vh > 0.0,
                    Length::Vmin(vmin) => vmin > 0.0,
                    Length::Vmax(vmax) => vmax > 0.0,
                    Length::Calc(_) => true,
                    _ => false,
                };
                let max_collapses = matches!(
                    max,
                    Length::Px(limit)
                        | Length::Percent(limit)
                        | Length::Rem(limit)
                        | Length::Vw(limit)
                        | Length::Vh(limit)
                        | Length::Vmin(limit)
                        | Length::Vmax(limit)
                        if limit <= 0.0
                );
                if zero[axis]
                    && parent_style.display == Display::Flex
                    && style.position != Position::Absolute
                    && style.flex_shrink > 0.0
                    && positive_size
                    && !max_collapses
                    && reveal != Some(0.0)
                {
                    issues.push(LayoutIssue::FlexShrink { parent, axis });
                }
                if let Some(content) = parent_content_bounds {
                    let axes = outside_axes(bounds, content);
                    if axes.contains(&true) {
                        issues.push(LayoutIssue::ParentOverflow { parent, axes });
                    }
                }
            }
            let overflow = content_bounds.map_or_else(
                || scroll_limit.map(|limit| limit != 0.0),
                |content| {
                    let [_, _, width, height] = layout_metrics;
                    [
                        width > content.width || scroll_limit[0] != 0.0,
                        height > content.height || scroll_limit[1] != 0.0,
                    ]
                },
            );
            let unintended_overflow = [
                overflow[0] && style.overflow_x != Overflow::Scroll,
                overflow[1] && style.overflow_y != Overflow::Scroll,
            ];
            if unintended_overflow.contains(&true) {
                issues.push(LayoutIssue::ContentOverflow {
                    axes: unintended_overflow,
                });
            }
            if let Some(world) = tree.world_homography(node) {
                let local = Rect::new(0.0, 0.0, bounds.width, bounds.height);
                if let Some(ref path) = style.clip_path
                    && let Some(clip) = tree.local_bounds(node)
                    && let Some(polygon) =
                        path.resolve(Rect::new(0.0, 0.0, clip.width, clip.height))
                    && [
                        [0.0, 0.0],
                        [local.width, 0.0],
                        [0.0, local.height],
                        [local.width, local.height],
                    ]
                    .into_iter()
                    .any(|point| !polygon.contour().contains(point))
                {
                    issues.push(LayoutIssue::ClipPath { by: node });
                }
                for clipper in active_clippers.iter().rev() {
                    clipper.check(world, local, &mut issues);
                }
            }
        }
        Self {
            node,
            bounds,
            parent: parent_id,
            parent_bounds: parent_id.and_then(|parent| tree.bounds(parent)),
            content_bounds,
            parent_content_bounds,
            layout_metrics,
            available_size: tree
                .layer_placement(node)
                .map(|placement| placement.available_size),
            overflow: [style.overflow_x, style.overflow_y],
            clip_axes: tree.clip_axes(node),
            display: style.display,
            flex_shrink: style.flex_shrink,
            scroll_limit,
            issues,
        }
    }

    pub(crate) fn model(self) -> UiValue {
        let rect = |rect: Rect| numbers([rect.x, rect.y, rect.width, rect.height]);
        object([
            ("node", node_value(Some(self.node))),
            ("bounds", rect(self.bounds)),
            ("parent", node_value(self.parent)),
            (
                "parent_bounds",
                self.parent_bounds.map_or(UiValue::Null, rect),
            ),
            (
                "content_bounds",
                self.content_bounds.map_or(UiValue::Null, rect),
            ),
            (
                "parent_content_bounds",
                self.parent_content_bounds.map_or(UiValue::Null, rect),
            ),
            ("layout_metrics", numbers(self.layout_metrics)),
            (
                "available_size",
                self.available_size.map_or(UiValue::Null, numbers),
            ),
            ("overflow", list(self.overflow.map(enum_name))),
            ("clip_axes", axes_model(self.clip_axes)),
            ("display", enum_name(self.display)),
            ("flex_shrink", number(self.flex_shrink)),
            ("scroll_limit", numbers(self.scroll_limit)),
            (
                "issues",
                list(self.issues.into_iter().map(LayoutIssue::model)),
            ),
        ])
    }
}

/// Why a host admitted one dock pane. Keys are local to that pane's store.
/// Resolve them with `DataStore::resolve_path` before comparing different panes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PaneWakeReason {
    /// The pane needs its first frame after attachment.
    InitialMount,
    /// The host explicitly requested a redraw of this pane.
    ExplicitRedraw,
    /// Another pane's redraw caused this pane to be admitted.
    SiblingRedraw,
    /// Input targeting the pane requires processing.
    Input,
    /// A write to the pane's store triggered admission.
    StoreWrite {
        /// Changed path in the pane's local path table.
        key: fret_data::PathId,
    },
    /// A shared fallback value changed for the pane.
    SharedFallback {
        /// Local path through which the pane observes the fallback.
        key: fret_data::PathId,
    },
    /// Pane geometry or surface environment changed.
    GeometryOrEnvironment,
    /// An animation or timer requires a new frame.
    AnimationOrTimer,
    /// Previously queued pane work remains unsettled.
    PendingWork,
    /// The host requests its before-frame hook on every frame.
    AlwaysBeforeFrame,
}

/// Cumulative dock frame decisions since the last reset. Wake leases and
/// deadlines are reported separately by [`WakeDiagnostics`].
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct PaneWakeStats {
    wake_count: u64,
    wake_reason: Option<PaneWakeReason>,
    skipped_frames: u64,
    rebuilt_slots: u64,
}

impl PaneWakeStats {
    /// Counts pane admissions since the last reset.
    pub fn wake_count(&self) -> u64 {
        self.wake_count
    }

    /// Last admission, retained across idle frames.
    pub fn wake_reason(&self) -> Option<PaneWakeReason> {
        self.wake_reason
    }

    /// Counts frames served by reuse instead of admitting the pane.
    pub fn skipped_frames(&self) -> u64 {
        self.skipped_frames
    }

    /// Paint nodes visited after culling and cached subtree replay.
    pub fn rebuilt_slots(&self) -> u64 {
        self.rebuilt_slots
    }

    /// Records the latest admission reason and adds its rebuilt paint slots to the total.
    pub fn record_wake(&mut self, reason: PaneWakeReason, rebuilt_slots: usize) {
        self.wake_count = self.wake_count.saturating_add(1);
        self.wake_reason = Some(reason);
        self.rebuilt_slots = self.rebuilt_slots.saturating_add(rebuilt_slots as u64);
    }

    /// Counts a reused frame without changing the last admission reason.
    pub fn record_reuse(&mut self) {
        self.skipped_frames = self.skipped_frames.saturating_add(1);
    }
}

/// Effective scheduling demand and its producers for the inspected surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WakeDiagnostics {
    pub(crate) surface: NodeId,
    pub(crate) monotonic_ns: u64,
    pub(crate) demand: WakeDemand,
    pub(crate) sources: Vec<EffectiveWakeSource>,
    pub(crate) leases: Vec<WakeLeaseSnapshot>,
}

impl WakeDiagnostics {
    /// Root node of the surface whose scheduling state was sampled.
    pub const fn surface(&self) -> NodeId {
        self.surface
    }

    /// Monotonic sample time in nanoseconds.
    pub const fn monotonic_ns(&self) -> u64 {
        self.monotonic_ns
    }

    /// Combined wake requirement presented to the host scheduler.
    pub const fn demand(&self) -> WakeDemand {
        self.demand
    }

    /// Producers contributing to the effective wake requirement.
    pub fn sources(&self) -> &[EffectiveWakeSource] {
        &self.sources
    }

    /// Snapshot of wake leases associated with the surface.
    pub fn leases(&self) -> &[WakeLeaseSnapshot] {
        &self.leases
    }

    /// Samples wake demand and its producers at the supplied monotonic time, if available.
    pub fn inspect(tree: &UiTree, surface: NodeId, monotonic_ns: u64) -> Option<Self> {
        let snapshot = tree.surface_wake_snapshot(surface, monotonic_ns)?;
        Some(Self {
            surface,
            monotonic_ns: snapshot.monotonic_ns,
            demand: snapshot.wake.demand(),
            sources: snapshot.sources,
            leases: snapshot.leases,
        })
    }

    pub(crate) fn model(&self) -> UiValue {
        let (kind, deadline) = wake_demand_fields(self.demand);
        object([
            ("surface", node_value(Some(self.surface))),
            ("monotonic_ns", UiValue::U64(self.monotonic_ns)),
            ("demand", kind.into()),
            ("deadline_ns", deadline),
            (
                "sources",
                list(
                    self.sources.iter().map(|source| {
                        wake_source_model(source.owner, source.reason, source.demand)
                    }),
                ),
            ),
            (
                "leases",
                list(self.leases.iter().map(|snapshot| {
                    let lease = snapshot.lease();
                    wake_source_model(lease.owner(), lease.reason(), lease.demand())
                })),
            ),
        ])
    }
}

fn wake_source_model(owner: Option<OccupantId>, reason: WakeReason, demand: WakeDemand) -> UiValue {
    let (kind, deadline) = wake_demand_fields(demand);
    object([
        ("owner", node_value(owner.map(|owner| owner.node()))),
        ("reason", wake_reason_name(reason).into()),
        ("demand", kind.into()),
        ("deadline_ns", deadline),
    ])
}

fn wake_demand_fields(demand: WakeDemand) -> (&'static str, UiValue) {
    match demand {
        WakeDemand::Parked => ("Parked", UiValue::Null),
        WakeDemand::ContinuousFrame => ("ContinuousFrame", UiValue::Null),
        WakeDemand::OneShotDeadline { deadline_ns } => {
            ("OneShotDeadline", UiValue::U64(deadline_ns))
        }
    }
}

fn wake_reason_name(reason: WakeReason) -> &'static str {
    match reason {
        WakeReason::Animation => "Animation",
        WakeReason::Transition => "Transition",
        WakeReason::Entrance => "Entrance",
        WakeReason::Exit => "Exit",
        WakeReason::Flip => "Flip",
        WakeReason::Scroll => "Scroll",
        WakeReason::Toast => "Toast",
        WakeReason::Tooltip => "Tooltip",
        WakeReason::Caret => "Caret",
        WakeReason::ShortcutChord => "ShortcutChord",
        WakeReason::PointerWork => "PointerWork",
        WakeReason::TextEffect => "TextEffect",
        WakeReason::TextSelectionScroll => "TextSelectionScroll",
        WakeReason::ExternalFrameRequest => "ExternalFrameRequest",
        WakeReason::TransferRevocation => "TransferRevocation",
        WakeReason::Controller => "Controller",
        WakeReason::Custom(name) => name,
        _ => "Unknown",
    }
}

fn clip_parent(tree: &UiTree, node: NodeId) -> Option<NodeId> {
    (!tree.layers().is_layer_root(node))
        .then(|| tree.parent(node))
        .flatten()
}

fn outside_axes(bounds: Rect, container: Rect) -> [bool; 2] {
    const EPSILON: f32 = 0.001;
    [
        bounds.x < container.x - EPSILON
            || bounds.x + bounds.width > container.x + container.width + EPSILON,
        bounds.y < container.y - EPSILON
            || bounds.y + bounds.height > container.y + container.height + EPSILON,
    ]
}

fn axes_model(axes: [bool; 2]) -> UiValue {
    list(axes.map(UiValue::from))
}

fn numbers<const N: usize>(values: [f32; N]) -> UiValue {
    list(values.map(number))
}

fn number(value: f32) -> UiValue {
    if value.is_finite() {
        f64::from(value).into()
    } else {
        UiValue::Null
    }
}
