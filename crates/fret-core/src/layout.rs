//! Incremental layout with a persistent Taffy mirror and per-solve leaf measurements.

use std::{cell::Cell, sync::Arc};

use bitflags::bitflags;
use fret_render::{FontScope, Rect, UiSurface};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use slotmap::{SlotMap, SparseSecondaryMap};
use solve::style::{GridTracks, SolverStyle};
use taffy::CoreStyle;
use taffy::geometry::{Point, Rect as SolverEdges, Size as SolverSize};
use taffy::prelude::{Style, auto, length};
use taffy::style::{CalcHandle, Contain, Dimension, LengthPercentage, LengthPercentageAuto};
use taffy::{AvailableSpace as SolverSpace, FlexDirection as SolverFlexDirection};
use taffy::{MaybeResolve, compute_leaf_layout, compute_root_layout};

pub use crate::runtime::{AxisSizing, ContainerTopology, DisplayMode, LayoutAxis};
use crate::runtime::{
    LayoutNodeFlags, SplitScopeConfig, finalize_child_placement, finite_non_negative,
    project_axis_to_taffy,
};
use crate::semantics::{A11yChanges, ControlSemantics, SemanticsNode, SemanticsRole};
use crate::text::{
    FirstLine, ResolvedTextStyle, TextBlock, TextContent, TextDecorationOverride, TextEditState,
    TextLayoutCache, TextPresentation, TextStyle, TextVerticalAlign,
};
use crate::tree::{
    DirtyFlags, KindColumn, NodeId, NodeKind, NodeLinks, UiTree, accessors, records,
    release_column, style::StyleColumns, text_scratch::resolve_text_decoration_in,
    theme_scope::ThemeScopes,
};
use crate::{
    OccupantId, SurfaceMapping,
    behaviors::{
        FitPlan, LayerGeometry, LayerStack, PlacementMeasure, PlacementMeasurement, PlacementSide,
        PlacementStatus,
    },
};
#[cfg(any(test, feature = "test-support"))]
use crate::{spatial::SpatialCache, tree::LayerProjection};
pub use alignment::{
    AlignContent, AlignItems, AlignSelf, FlexDirection, FlexWrap, GridAutoFlow, JustifyContent,
    JustifyItems, JustifySelf,
};
pub(crate) use calc::StyleCalcs;
pub use calc::{CalcId, CalcLengths, Op as CalcOp, Operator as CalcOperator, PercentBasis};
pub use geometry::{AvailableSpace, Edges, Line, Size};
pub use grid::{
    FitTolerance, GridLanesDirection, GridMax, GridMin, GridPlacement, GridTrack, RepetitionCount,
    TrackSize,
};
pub use scroll::RevealAlignment;

/// Inline base writing direction (`Ltr` or `Rtl`).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum Direction {
    /// Left-to-right inline progression.
    #[default]
    Ltr = 0,
    /// Right-to-left inline progression.
    Rtl = 1,
}

impl Direction {
    /// Returns whether inline progression starts at the right edge.
    pub const fn is_rtl(self) -> bool {
        matches!(self, Self::Rtl)
    }

    pub(crate) const fn to_taffy(self) -> taffy::style::Direction {
        match self {
            Self::Ltr => taffy::style::Direction::Ltr,
            Self::Rtl => taffy::style::Direction::Rtl,
        }
    }

    pub(crate) const fn from_taffy(direction: taffy::style::Direction) -> Self {
        match direction {
            taffy::style::Direction::Ltr => Self::Ltr,
            taffy::style::Direction::Rtl => Self::Rtl,
        }
    }
}

/// The point where an anchored popup's arrow meets its border box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ArrowLayout {
    /// Logical pixels along the edge, measured from the left or top of the popup.
    pub offset: f32,
    /// The popup edge facing the anchor. `Above` is the top edge and `Below` is the bottom.
    pub edge: PlacementSide,
}

/// Resolved CSS boxes in surface coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxModel {
    /// Outer rectangle including margins.
    pub margin: Rect,
    /// Rectangle extending to the outside edge of the border.
    pub border: Rect,
    /// Rectangle inside the border, including padding.
    pub padding: Rect,
    /// Rectangle available for content inside padding.
    pub content: Rect,
}

impl BoxModel {
    /// Returns the boxes from outermost to innermost.
    pub fn rects(self) -> [Rect; 4] {
        [self.margin, self.border, self.padding, self.content]
    }
}

mod alignment;
mod cache;
mod calc;
use calc::LengthContext;
mod geometry;
mod grid;
pub(crate) use grid::{parse_auto_tracks, parse_grid_placement, parse_grid_tracks};
pub mod logical_axis;
mod node;
use node::ParentPlacement;
pub(crate) use node::SizingSlots;
mod query;
use query::ContainerQueries;
pub use query::{
    ContainerBreakpoint, ContainerComparison, ContainerPredicate, ContainerQueryLayout,
    ContainerQueryRule, ContainerQueryScope,
};
mod overlay;
use overlay::PlacementGraph;
pub use overlay::{AnchorPlacement, AnchorPlacementSpec};
pub(crate) use overlay::{PlacementDependencies, normalize_anchor_offset};
mod presentation;
pub(crate) mod scroll;
mod solve;
use solve::{
    Children, LayoutCaches, LayoutFlags, LayoutNode, LayoutNodes, PostState, ResolvedStyles,
    RevealBox, ScrollGeometry, Solve, cap_sizes, children_of, gutters, has_enclosing_solve,
    taffy_id,
};
mod split;
use split::SplitState;

records! {
    #[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
    /// The retained node's box generation and child layout.
    pub enum Display {
        /// Generates a box and lays out children along a flex axis.
        #[default]
        Flex,
        /// Generates a box and places children on grid tracks.
        Grid,
        /// Removes the node and descendants from presentation and layout.
        None,
        /// Lets children participate in the ancestor's layout without generating a box.
        Contents,
        /// Generates a box with masonry packing along one axis.
        GridLanes,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
    /// Overflow policy for one axis. `Auto` reserves a gutter only when needed.
    pub enum Overflow {
        /// Allows paint outside the box on this axis.
        #[default]
        Visible,
        /// Clips overflow without establishing a scroll container on this axis.
        Clip,
        /// Clips overflow and allows programmatic scrolling, without user scroll routing.
        Hidden,
        /// Clips overflow and admits user scrolling when the content exceeds the viewport.
        Scroll,
        /// Admits scrolling and a gutter when content overflows.
        Auto,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Positions a node relative to its parent or the viewport for a root.
    pub enum Position {
        /// Participates in parent layout, with optional offsets.
        #[default]
        Relative,
        /// Positions the node by its insets outside normal flow.
        Absolute,
        /// Participates in layout and clamps presentation against the scroll viewport.
        Sticky,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Whether an exhausted scroll view passes motion to outer scroll views.
    pub enum OverscrollBehavior {
        /// Allows an ancestor to use unconsumed displacement.
        #[default]
        Auto,
        /// Stops chaining at the edge of an axis with a positive scroll range.
        Contain,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Controls scroll availability and whether the layout reserves scrollbar space.
    pub enum ScrollMode {
        /// Lets the per-axis overflow policy determine scrollbar space.
        #[default]
        Auto,
        /// Reserves scrollbar space even before overflow is measured.
        Always,
        /// Disables routed scrolling and suppresses the scrollbar gutter.
        Never,
        /// Reserves a stable scrollbar gutter for scroll-capable axes.
        Reserve,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Controls preservation of the visible content when a scroll view relayouts.
    pub enum OverflowAnchor {
        /// Preserves the visible anchor across eligible relayouts.
        #[default]
        Auto,
        /// Leaves the scroll offset unadjusted for anchor movement.
        None,
    }
    #[derive(Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
    /// A logical length. `Percent` and viewport-relative units use CSS percentages.
    pub enum Length {
        /// Uses the layout algorithm's automatic size or inset.
        #[default]
        Auto,
        /// Absolute length in logical pixels.
        Px(f32),
        /// Percentage of the applicable containing size, where `100.0` is the full size.
        Percent(f32),
        /// Percentage of the presenting viewport's width.
        Vw(f32),
        /// Percentage of the presenting viewport's height.
        Vh(f32),
        /// Percentage of the smaller viewport dimension.
        Vmin(f32),
        /// Percentage of the larger viewport dimension.
        Vmax(f32),
        /// Multiple of the viewport's root font size.
        Rem(f32),
        /// Safe-area inset plus an offset in logical pixels.
        SafeInset(SafeEdge, f32),
        /// Minimum intrinsic content size.
        MinContent,
        /// Maximum intrinsic content size.
        MaxContent,
        /// Expression handle local to the [`crate::NodeStyle`] that allocated it.
        Calc(CalcId),
    }
    #[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
    /// Edge selected when resolving a safe-area length.
    pub enum SafeEdge {
        /// Physical top edge.
        Top,
        /// Physical right edge.
        Right,
        /// Physical bottom edge.
        Bottom,
        /// Physical left edge.
        Left,
        /// Left in left-to-right layout and right in right-to-left layout.
        InlineStart,
        /// Right in left-to-right layout and left in right-to-left layout.
        InlineEnd,
    }
    #[derive(Clone, Copy, PartialEq)]
    /// Host-supplied logical viewport data for unit resolution during layout.
    pub struct ViewportMetrics {
        /// Width and height of the presenting viewport in logical pixels.
        pub size: [f32; 2],
        /// Insets from the four viewport edges in logical pixels.
        pub safe_area: Edges<f32>,
        /// Reference font size in logical pixels used to resolve `rem`.
        pub root_font_size: f32,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Authored direction used to resolve logical horizontal edges.
    pub enum LayoutDirection {
        /// Uses the parent's resolved direction or the tree default at the root.
        #[default]
        Inherit,
        /// Places inline start at the left edge.
        Ltr,
        /// Places inline start at the right edge.
        Rtl,
    }
    #[derive(Clone, Copy, PartialEq, Default)]
    /// Logical horizontal edges with optional physical overrides.
    pub struct EdgeInsets {
        /// Leading horizontal inset in the resolved layout direction.
        pub start: Length,
        /// Trailing horizontal inset in the resolved layout direction.
        pub end: Length,
        /// Inset at the top edge.
        pub top: Length,
        /// Inset at the bottom edge.
        pub bottom: Length,
        /// Physical left override, subject to authored cascade precedence.
        pub left: Option<Length>,
        /// Physical right override, subject to authored cascade precedence.
        pub right: Option<Length>,
    }
    #[derive(Clone, Copy, PartialEq, Eq, Default)]
    /// Cascade precedence between physical and logical horizontal insets.
    pub struct InlineEdgePrecedence(u8);
}

impl ViewportMetrics {
    pub(crate) fn sanitized(self) -> Self {
        let root_font_size = if self.root_font_size.is_finite() && self.root_font_size > 0.0 {
            self.root_font_size
        } else {
            DEFAULT_ROOT_FONT_SIZE
        };
        Self {
            size: self.size.map(finite_non_negative),
            safe_area: Edges {
                left: finite_non_negative(self.safe_area.left),
                right: finite_non_negative(self.safe_area.right),
                top: finite_non_negative(self.safe_area.top),
                bottom: finite_non_negative(self.safe_area.bottom),
            },
            root_font_size,
        }
    }
}

impl Display {
    /// Default display mode for an authored node.
    pub const DEFAULT: Self = Self::Flex;
}

/// Root font used before the first surface metrics are available.
pub const DEFAULT_ROOT_FONT_SIZE: f32 = 16.0;

/// Constraints for a presented root or a slot within an existing layout.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub enum RootSizing {
    /// Uses the full supplied surface extent as the root's definite size.
    #[default]
    Surface,
    /// Resolves authored dimensions against the pane's definite content extent.
    Pane,
    /// Fills the cross axis and measures an auto main axis from content.
    IntrinsicCrossFill {
        /// Main axis along which the root can measure its intrinsic extent.
        axis: FlexDirection,
    },
    /// Measures content, with an optional cap in logical pixels. An infinite axis is uncapped.
    Intrinsic {
        /// Optional maximum width and height in logical pixels.
        max: Option<[f32; 2]>,
    },
}

impl RootSizing {
    fn apply(
        self,
        style: &mut Style,
        viewport: ViewportMetrics,
        embedded: bool,
        calc: impl Fn(CalcHandle, f32) -> f32,
    ) -> UnitFlags {
        let basis = match self {
            Self::IntrinsicCrossFill { axis } => {
                if axis.is_row() {
                    style.size.height = Dimension::percent(1.0);
                } else {
                    style.size.width = Dimension::percent(1.0);
                }
                style.contain = Contain::NONE;
                return UnitFlags::empty();
            }
            Self::Surface if embedded => {
                let [width, height] = viewport.size;
                SolverSize {
                    width: Some(width),
                    height: Some(height),
                }
            }
            Self::Intrinsic { max } if embedded => {
                let caps = intrinsic_caps(max);
                (style.min_size, style.max_size) =
                    cap_sizes(style.min_size, style.max_size, caps, &calc);
                // An intrinsic child keeps its measured size even in a stretching parent.
                if style
                    .align_self
                    .is_none_or(|a| a == taffy::AlignSelf::STRETCH)
                {
                    style.align_self = Some(taffy::AlignSelf::START);
                }
                if style
                    .justify_self
                    .is_none_or(|a| a == taffy::AlignSelf::STRETCH)
                {
                    style.justify_self = Some(taffy::AlignSelf::START);
                }
                caps
            }
            _ => return UnitFlags::empty(),
        };
        // Resolve the embedded root's dimensions before Taffy places it in the parent.
        style.size = style.size.zip_map(basis, |dimension, available| {
            dimension.maybe_resolve(available, &calc).map_or_else(
                || {
                    if dimension.is_sizing_keyword() {
                        dimension
                    } else {
                        Dimension::auto()
                    }
                },
                |px| Dimension::length(node::solver_length(px, true)),
            )
        });
        let resolve_limit = |limit: LengthPercentageAuto, available: Option<f32>| {
            limit
                .maybe_resolve(available, &calc)
                .map_or_else(LengthPercentageAuto::auto, |px| {
                    LengthPercentageAuto::length(node::solver_length(px, true))
                })
        };
        style.min_size = style.min_size.zip_map(basis, resolve_limit);
        style.max_size = style.max_size.zip_map(basis, resolve_limit);
        style.flex_grow = 0.0;
        style.flex_shrink = 0.0;
        if self == Self::Surface {
            UnitFlags::VIEWPORT
        } else {
            UnitFlags::empty()
        }
    }
}

fn horizontal(axis: SolverFlexDirection) -> bool {
    matches!(
        axis,
        SolverFlexDirection::Row | SolverFlexDirection::RowReverse
    )
}

impl ViewportMetrics {
    accessors! {
        /// Creates metrics with no safe-area insets and a 16-pixel root font.
        /// Negative or non-finite extents are replaced with zero.
        pub fn new(size: [f32; 2]) -> Self = Self { size, safe_area: Edges::default(), root_font_size: DEFAULT_ROOT_FONT_SIZE }.normalized();
    }
}

impl From<SurfaceMapping> for ViewportMetrics {
    fn from(mapping: SurfaceMapping) -> Self {
        let [left, right, top, bottom] = mapping.logical_safe_insets();
        Self {
            size: mapping.logical_size(),
            safe_area: Edges {
                left,
                right,
                top,
                bottom,
            },
            root_font_size: DEFAULT_ROOT_FONT_SIZE,
        }
        .normalized()
    }
}

impl ViewportMetrics {
    fn normalized(self) -> Self {
        let extent = |value: f32| {
            if value.is_finite() {
                value.max(0.0)
            } else {
                0.0
            }
        };
        Self {
            size: self.size.map(extent),
            safe_area: self.safe_area.map(extent),
            root_font_size: if self.root_font_size.is_finite() && self.root_font_size > 0.0 {
                self.root_font_size
            } else {
                DEFAULT_ROOT_FONT_SIZE
            },
        }
    }
}

impl LayoutDirection {
    accessors! {
        pub(crate) fn resolve(self, inherited: Direction) -> Direction =
            match self { Self::Inherit => inherited, Self::Ltr => Direction::Ltr, Self::Rtl => Direction::Rtl };
    }
}

impl From<Direction> for LayoutDirection {
    fn from(direction: Direction) -> Self {
        match direction {
            Direction::Ltr => Self::Ltr,
            Direction::Rtl => Self::Rtl,
        }
    }
}

impl EdgeInsets {
    /// Zero logical insets on all sides, with no physical overrides.
    pub const ZERO: Self = Self::all(Length::Px(0.0));

    /// Applies a length to all four edges without adding physical overrides.
    pub const fn all(value: Length) -> Self {
        Self {
            start: value,
            end: value,
            top: value,
            bottom: value,
            left: None,
            right: None,
        }
    }

    accessors! {
        fn physical(self, direction: Direction, precedence: InlineEdgePrecedence) -> Edges<Length> = {
            let (left, right) = if direction.is_rtl() { (self.end, self.start) } else { (self.start, self.end) };
            let (left_bit, right_bit) = if direction.is_rtl() { (2, 1) } else { (0, 3) };
            let choose = |bit: u8, physical: Option<Length>, logical| if (precedence.0 & (1_u8 << bit)) != 0_u8 {
                logical
            } else { physical.unwrap_or(logical) };
            Edges { left: choose(left_bit, self.left, left), right: choose(right_bit, self.right, right), top: self.top, bottom: self.bottom }
        };
    }
}

impl InlineEdgePrecedence {
    /// Compares cascade order so newer logical edges override their mapped physical edges in either direction.
    pub fn from_order([start, end, left, right]: [usize; 4]) -> Self {
        let wins = [start > left, start > right, end > left, end > right];
        Self(
            wins.into_iter()
                .enumerate()
                .fold(0, |bits, (index, wins)| bits | (u8::from(wins) << index)),
        )
    }

    pub(crate) fn resolve_overrides<T: Copy>(
        self,
        physical: &mut [Option<T>; 4],
        [start, end]: [Option<T>; 2],
        direction: Direction,
    ) {
        let overrides = if direction.is_rtl() {
            [(end, 2), (start, 1)]
        } else {
            [(start, 0), (end, 3)]
        };
        for (side, (logical, bit)) in physical.iter_mut().zip(overrides) {
            if logical.is_some() && (side.is_none() || self.0 & (1 << bit) != 0) {
                *side = logical;
            }
        }
    }
}

impl UiTree {
    /// Returns the main axis used by layout, including active container queries.
    pub fn effective_flow_axis(&self, node: NodeId) -> Option<LayoutAxis> {
        let authored = self.authored_flow_axis(node)?;
        Some(
            self.layout
                .queries
                .value(node)
                .flow_axis
                .unwrap_or(authored),
        )
    }

    /// Returns the container's resolved `[column_gap, row_gap]` in logical pixels,
    /// honoring active container queries and surface viewport metrics.
    pub fn effective_layout_gap(&self, node: NodeId) -> Option<[f32; 2]> {
        self.kind(node)?;
        let layout = &self.styles.layout[node];
        let query = self.layout.queries.value(node);
        let direction = layout.direction.resolve(self.layout.direction(node));
        let viewport = self
            .layout_view(node)
            .unwrap_or_else(|| ViewportMetrics::new([0.0, 0.0]));
        let size = self.local_bounds(node).unwrap_or_default();
        let units = Cell::default();
        let resolve = |axis: Option<Length>, extent: f32| {
            let len = axis.unwrap_or(query.gap.unwrap_or(layout.gap));
            self.resolve_length(node, len, viewport, direction, &units, extent)
                .filter(|value| value.is_finite())
                .unwrap_or(0.0)
                .max(0.0)
        };
        let col_gap = resolve(
            query
                .column_gap
                .or(query.gap)
                .or_else(|| self.styles.column_gap(node).copied()),
            size.width,
        );
        let row_gap = resolve(
            query
                .row_gap
                .or(query.gap)
                .or_else(|| self.styles.row_gap(node).copied()),
            size.height,
        );
        Some([col_gap, row_gap])
    }

    /// Resolves the current lexical direction using the presenting surface's default.
    pub fn resolved_layout_direction(&self, node: NodeId) -> Direction {
        self.layout_direction_for(node, self.root_direction)
    }

    /// Resolves authored overrides against a candidate presenting direction before layout.
    #[doc(hidden)]
    pub fn layout_direction_for(&self, node: NodeId, default: Direction) -> Direction {
        self.lexical_layout_direction(Some(node))
            .unwrap_or_else(|| {
                let surface = layout_surface_of(&self.layout.nodes, &self.layers, node);
                self.layout
                    .surface(Some(surface))
                    .direction_override
                    .unwrap_or(default)
            })
    }

    pub(crate) fn lexical_layout_direction(&self, node: Option<NodeId>) -> Option<Direction> {
        std::iter::successors(node, |&node| self.parent(node)).find_map(|node| {
            match self.authored_layout_direction(node)? {
                LayoutDirection::Inherit => None,
                LayoutDirection::Ltr => Some(Direction::Ltr),
                LayoutDirection::Rtl => Some(Direction::Rtl),
            }
        })
    }

    /// Re-solves the surface in empty Taffy scratch storage for testing. Placed layers
    /// derive their constraints from the scratch geometry. An open sized layer whose anchor
    /// is unavailable can retain a historical fit, so that subtree has no fresh comparison.
    /// Pass a separate text cache with the same fonts. This leaves the live layout untouched.
    #[cfg(any(test, feature = "test-support"))]
    pub fn clean_layout_rects(
        &mut self,
        root: Option<NodeId>,
        metrics: ViewportMetrics,
        text: &mut TextLayoutCache,
        scale: f32,
    ) -> Vec<(NodeId, Rect)> {
        let metrics = metrics.normalized();
        let scope = LayoutScope::new(self, root);
        let presented = self.layout.surface(scope.surface);
        let direction = presented.direction_override.unwrap_or(self.root_direction);
        let mut spatial = SpatialCache::default();
        let mut scratch = LayoutState {
            queries: self.layout.queries.clone(),
            surfaces: self.layout.surfaces.clone(),
            sticky_nodes: self.layout.sticky_nodes.clone(),
            reveal_start_extents: self.layout.reveal_start_extents.clone(),
            ..LayoutState::default()
        };
        scratch.default_surface = self.layout.default_surface;
        scratch.caches.reference_flex = true;
        for (_, offset) in &mut scratch.sticky_nodes {
            *offset = [0.0; 2];
        }
        for node in self.node_ids() {
            spatial.insert(node);
            scratch.spawn(node, self.layout.parent(node));
            let live = &self.layout.nodes[node];
            let exiting = live.flags.contains(LayoutFlags::EXITING);
            if exiting || !scope.includes(&self.layout.nodes, &self.layers, node) {
                let entry = &mut scratch.nodes[node];
                entry.measured = live.measured;
                if let Some(bounds) = self.local_bounds(node) {
                    spatial.write(node, bounds);
                }
                entry.contents = live.contents;
                entry.direction = live.direction;
                if exiting {
                    entry.flags.insert(LayoutFlags::EXITING);
                    scratch.roots.remove(&node);
                }
            } else {
                if self.styles.flags[node].auto_scroll_axes().contains(&true) {
                    scratch.nodes[node].measured.scrollbar_size = live.measured.scrollbar_size;
                }
                scratch.invalidate(node, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
            }
        }
        for parent in self.node_ids() {
            scratch.reorder_children(
                parent,
                self.children(parent)
                    .iter()
                    .copied()
                    .filter(|node| scratch.nodes[*node].parent == Some(parent))
                    .collect::<smallvec::SmallVec<[_; 4]>>(),
            );
        }
        scratch.root_sizing = self.layout.root_sizing.clone();
        self.layout
            .split
            .copy_config(&mut scratch.split, &scratch.nodes);
        scratch.sync(LayoutSyncArgs {
            styles: &self.styles,
            layers: &self.layers,
            lexical: (&self.links, &self.child_lists),
            text_units: |id| {
                text_relative_units(id, &self.text_styles, &self.theme_scopes, &self.links)
            },
            viewport: metrics,
            scope: &scope,
            previous: None,
            direction_changed: false,
            root_direction: direction,
        });
        scratch.surface_mut(&scope).viewport = Some(metrics);
        if scope.all_roots {
            for (_, surface) in &mut scratch.surfaces {
                surface.viewport = Some(metrics);
            }
        }
        let mut changes = A11yChanges::default();
        let scale = layout_scale(scale);
        text.bind_tree(self, scale);
        let mut measure =
            text_leaf_measure(text, self.id(), scale, |_, _, _, _, _| SolverSize::ZERO);
        let mut graph = PlacementGraph::default();
        self.order_layer_placements(&mut graph, false, |root| {
            scope.includes(&self.layout.nodes, &self.layers, root)
        });
        graph.visit_ready(|root| !self.retain_detached_placement(root));
        let initial: Vec<_> = graph
            .roots()
            .filter_map(|root| Some((root, self.stored_placement_status(root)?)))
            .collect();
        let mut projection = self.layer_projections.clone();
        for &(root, _) in &initial {
            projection.remove(root);
        }
        let clean = CleanLayout {
            layout: std::mem::replace(&mut self.layout, scratch),
            spatial: std::mem::replace(&mut self.spatial, spatial),
            projections: std::mem::replace(&mut self.layer_projections, projection),
            placements: initial,
            tree: self,
        };
        let tree = &mut *clean.tree;
        for &(root, _) in &clean.placements {
            tree.set_clean_placement(root, None);
        }
        for candidate in std::mem::take(&mut tree.layout.roots) {
            if !tree.layers.is_positioned(candidate)
                && scope.includes(&tree.layout.nodes, &tree.layers, candidate)
            {
                solve_layout_root(
                    tree,
                    (candidate, None),
                    metrics,
                    &mut measure,
                    Some(&mut changes),
                );
            }
        }
        publish_clean_bounds(tree);
        tree.refresh_sticky_offsets_in(|tree, root| !tree.layers.is_positioned(root), |_, _| {});
        for root in graph.ready() {
            let geometry = tree.layer_geometry(root);
            let (_, plan, size) = measure_overlay(geometry, None, [0.0; 2], |placement| {
                solve_layout_root(
                    tree,
                    (root, Some(placement)),
                    metrics,
                    &mut measure,
                    Some(&mut changes),
                );
                root_size(tree, root)
            });
            publish_clean_bounds(tree);
            let plan = tree.measured_arrow_plan(root, plan);
            tree.set_clean_placement(
                root,
                geometry.and_then(|geometry| geometry.place(plan, size)),
            );
            tree.refresh_sticky_offsets_in(|_, candidate| root == candidate, |_, _| {});
        }
        // A clean solve is an independent oracle even in external test binaries.
        let caches = &tree.layout.caches;
        assert_eq!((caches.style_reuses, caches.fast_flex), (0, 0));
        tree.layout
            .nodes
            .keys()
            .filter(|&node| {
                scope.includes(&tree.layout.nodes, &tree.layers, node)
                    && !graph.is_unavailable(tree.layout.root_of(node))
            })
            .map(|node| (node, layout_rect(tree.layout.nodes[node].measured)))
            .collect()
    }

    pub(crate) fn resolve_hit_slop(&self, id: NodeId, slop: EdgeInsets, size: Rect) -> Edges<f32> {
        self.resolve_signed_insets(id, slop, size)
            .map(|edge| edge.max(0.0))
    }

    pub(crate) fn resolve_signed_insets(
        &self,
        id: NodeId,
        insets: EdgeInsets,
        size: Rect,
    ) -> Edges<f32> {
        let direction = self.styles.layout[id]
            .direction
            .resolve(self.layout.direction(id));
        let viewport = self
            .layout_view(id)
            .unwrap_or_else(|| ViewportMetrics::new([0.0, 0.0]));
        let units = Cell::default();
        let resolve = |edge: Length, extent| {
            self.resolve_length(id, edge, viewport, direction, &units, extent)
                .filter(|value| value.is_finite())
                .unwrap_or(0.0)
        };
        let Edges {
            left,
            right,
            top,
            bottom,
        } = insets.physical(direction, InlineEdgePrecedence::default());
        Edges {
            left: resolve(left, size.width),
            right: resolve(right, size.width),
            top: resolve(top, size.height),
            bottom: resolve(bottom, size.height),
        }
    }

    fn resolve_length(
        &self,
        id: NodeId,
        edge: Length,
        viewport: ViewportMetrics,
        direction: Direction,
        units: &Cell<UnitFlags>,
        basis: f32,
    ) -> Option<f32> {
        if let Length::Calc(calc) = edge {
            return Some(self.styles.calcs.get(id)?.resolve(calc, viewport, basis));
        }
        edge.to_taffy(
            LengthContext {
                viewport,
                direction,
                units,
                calcs: None,
            },
            LengthPercentageAuto::auto(),
        )
        .resolve_to_option(basis, |_, _| 0.0)
    }
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    struct UnitFlags: u8 {
        const VIEWPORT = 1;
        const SAFE_AREA = 2;
        const ROOT_FONT = 4;
        const TEXT_REM = 8;
        const TEXT_VIEWPORT = 16;
    }
}

impl Length {
    /// Resolves pixels or percentages against a finite basis without a layout context.
    pub fn resolve_px_or_percent(self, basis: f32) -> Option<f32> {
        let value = match self {
            Self::Px(value) => value,
            Self::Percent(percent) => basis * (percent / 100.0),
            _ => return None,
        };
        value.is_finite().then_some(value)
    }

    pub(crate) fn is_finite(self) -> bool {
        match self {
            Self::Auto | Self::MinContent | Self::MaxContent | Self::Calc(_) => true,
            Self::Px(value)
            | Self::Percent(value)
            | Self::Vw(value)
            | Self::Vh(value)
            | Self::Vmin(value)
            | Self::Vmax(value)
            | Self::Rem(value)
            | Self::SafeInset(_, value) => value.is_finite(),
        }
    }

    fn absolute(self) -> bool {
        !matches!(
            self,
            Self::Auto | Self::Percent(_) | Self::MinContent | Self::MaxContent | Self::Calc(_)
        ) && self.is_finite()
    }

    fn to_taffy_clamped<T: From<LengthPercentage>>(
        self,
        context: LengthContext<'_>,
        automatic: T,
        non_negative: bool,
    ) -> T {
        use Direction::{Ltr, Rtl};
        use SafeEdge::*;
        if !self.is_finite() {
            return automatic;
        }
        let clamp = |value: f32| node::solver_length(value, non_negative);
        let LengthContext {
            viewport: view,
            direction,
            units,
            ..
        } = context;
        let [width, height] = view.size;
        let (px, flags) = match self {
            Self::Auto | Self::MinContent | Self::MaxContent => return automatic,
            Self::Calc(id) => return context.calc(id, non_negative).into(),
            Self::Px(px) => return LengthPercentage::length(clamp(px)).into(),
            Self::Percent(percent) => {
                return LengthPercentage::percent(clamp(percent / 100.0)).into();
            }
            Self::Vw(part) => (width * (part / 100.0), UnitFlags::VIEWPORT),
            Self::Vh(part) => (height * (part / 100.0), UnitFlags::VIEWPORT),
            Self::Vmin(part) => (width.min(height) * (part / 100.0), UnitFlags::VIEWPORT),
            Self::Vmax(part) => (width.max(height) * (part / 100.0), UnitFlags::VIEWPORT),
            Self::Rem(part) => (view.root_font_size * part, UnitFlags::ROOT_FONT),
            Self::SafeInset(edge, offset) => {
                let inset = match (edge, direction) {
                    (Top, _) => view.safe_area.top,
                    (Bottom, _) => view.safe_area.bottom,
                    (Left, _) | (InlineStart, Ltr) | (InlineEnd, Rtl) => view.safe_area.left,
                    (Right, _) | (InlineStart, Rtl) | (InlineEnd, Ltr) => view.safe_area.right,
                };
                (offset + inset, UnitFlags::SAFE_AREA)
            }
        };
        units.set(units.get() | flags);
        if px.is_finite() {
            LengthPercentage::length(clamp(px)).into()
        } else {
            automatic
        }
    }

    fn to_taffy<T: From<LengthPercentage>>(self, context: LengthContext<'_>, automatic: T) -> T {
        self.to_taffy_clamped(context, automatic, false)
    }

    fn to_taffy_non_negative<T: From<LengthPercentage>>(
        self,
        context: LengthContext<'_>,
        automatic: T,
    ) -> T {
        self.to_taffy_clamped(context, automatic, true)
    }

    fn dimension(self, context: LengthContext<'_>) -> Dimension {
        match self {
            Self::MinContent => Dimension::min_content(),
            Self::MaxContent => Dimension::max_content(),
            _ => self.to_taffy_non_negative(context, Dimension::auto()),
        }
    }
}

impl SolverStyle {
    fn from_layout(style: Style, shared_tracks: Option<Arc<GridTracks>>) -> Self {
        let mut solved = Self::from(style);
        if shared_tracks.is_some() {
            solved.grid = shared_tracks;
        }
        solved
    }
}

impl StyleColumns {
    pub(crate) fn layout_border(
        &self,
        id: NodeId,
        direction: Direction,
    ) -> fret_render::BorderWidths {
        let uniform = self.visual[id].border_width;
        let mut widths = self.border_width_overrides(id).copied().unwrap_or_default();
        if let Some(&inline) = self.border_inline_widths(id) {
            self.border_edge_precedence(id)
                .resolve_overrides(&mut widths, inline, direction);
        }
        fret_render::BorderWidths(widths.map(|width| width.unwrap_or(uniform)))
    }

    fn axis_sizing(&self, id: NodeId, query: ContainerQueryLayout) -> [Option<AxisSizing>; 2] {
        let axes = self.sizing.get(id);
        let control_width = self
            .control_widths
            .get(id)
            .copied()
            .map(|p| AxisSizing::Length(Length::Percent(p)));
        let axes = [control_width.or(query.w).or(axes[0]), query.h.or(axes[1])];
        if self.flags[id].topology.is_none() && axes == [None; 2] {
            return axes;
        }
        let legacy = self.rust_axis_lengths(id);
        std::array::from_fn(|axis| {
            axes[axis].or_else(|| (legacy[axis] == [Length::Auto; 3]).then_some(AxisSizing::Auto))
        })
    }

    fn layout_aspect_ratio(&self, id: NodeId) -> Option<f32> {
        self.aspect_ratio(id)
            .copied()
            .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
            .map(|ratio| ratio.clamp(node::LIMIT.recip(), node::LIMIT))
    }

    fn flex_axis(&self, id: NodeId, query: ContainerQueryLayout) -> FlexDirection {
        let authored = self.flex_direction(id).copied().unwrap_or_default();
        match self.flags[id].topology {
            Some(ContainerTopology::Row) => FlexDirection::Row,
            Some(ContainerTopology::Col) => FlexDirection::Column,
            Some(ContainerTopology::Flow) => {
                let layout = &self.layout[id];
                match (
                    query.flow_axis.unwrap_or(layout.flow_axis),
                    authored.is_reverse(),
                ) {
                    (LayoutAxis::X, false) => FlexDirection::Row,
                    (LayoutAxis::X, true) => FlexDirection::RowReverse,
                    (LayoutAxis::Y, false) => FlexDirection::Column,
                    (LayoutAxis::Y, true) => FlexDirection::ColumnReverse,
                }
            }
            _ => authored,
        }
    }

    fn parent_placement(
        &self,
        id: NodeId,
        direction: Direction,
        query: ContainerQueryLayout,
    ) -> ParentPlacement {
        let topology = self.flags[id].topology;
        let style = &self.layout[id];
        let stretch = |align: AlignItems| {
            align == AlignItems::STRETCH || topology.is_none() && align == AlignItems::NORMAL
        };
        let mut placement = ParentPlacement {
            topology,
            direction,
            ..ParentPlacement::default()
        };
        if topology.is_some_and(|topology| {
            matches!(
                topology,
                ContainerTopology::Grid
                    | ContainerTopology::GridLanes
                    | ContainerTopology::Frame
                    | ContainerTopology::Stack
            )
        }) || matches!(self.flags[id].display(), Display::Grid | Display::GridLanes)
        {
            placement.stretch = [
                stretch(
                    query
                        .justify_items
                        .or_else(|| self.justify_items(id).copied())
                        .unwrap_or_default(),
                ),
                stretch(query.align_items.unwrap_or(style.align_items)),
            ];
        } else if self.flex_axis(id, query).is_row() {
            placement.main_axis = Some(LayoutAxis::X);
            placement.stretch[1] = stretch(query.align_items.unwrap_or(style.align_items));
        } else {
            placement.main_axis = Some(LayoutAxis::Y);
            placement.stretch[0] = stretch(query.align_items.unwrap_or(style.align_items));
        }
        placement
    }

    fn to_taffy(
        &self,
        (id, previous): (NodeId, &SolverStyle),
        direction: Direction,
        viewport: ViewportMetrics,
        auto_gutters: [bool; 2],
        parent: ParentPlacement,
        query: ContainerQueryLayout,
    ) -> (Style, UnitFlags, Option<Arc<GridTracks>>) {
        let layout = &self.layout[id];
        let flags = &self.flags[id];
        if flags.display_for_query(query.display) == Display::Contents {
            return (
                Style {
                    direction: direction.to_taffy(),
                    ..Style::DEFAULT
                },
                UnitFlags::empty(),
                None,
            );
        }
        let units = Cell::default();
        let context = LengthContext {
            viewport,
            direction,
            units: &units,
            calcs: self.calc_lengths(id).map(|table| (id, table)),
        };
        let percentage = |value: Length| value.to_taffy_non_negative(context, length(0.0));
        let length_auto = |value: Length| value.to_taffy(context, LengthPercentageAuto::auto());
        let [
            [width, min_width, max_width],
            [height, min_height, max_height],
        ] = self.rust_axis_lengths(id);
        let size = SolverSize {
            width: width.dimension(context),
            height: height.dimension(context),
        };
        let contain = if flags.clip_axes() == [true; 2]
            && !flags.auto_scroll_axes().contains(&true)
            && self.reveal(id) == [None; 2]
            && width.absolute()
            && height.absolute()
        {
            Contain::LAYOUT
        } else {
            Contain::NONE
        };
        let limits = |width, height| {
            SolverSize { width, height }
                .map(|value: Length| value.to_taffy_non_negative(context, auto()))
        };
        let min_size = limits(min_width, min_height);
        let max_size = limits(max_width, max_height);
        let gap =
            |axis: Option<Length>| percentage(axis.unwrap_or(query.gap.unwrap_or(layout.gap)));
        let topology = flags.topology;
        let cell = matches!(
            topology,
            Some(ContainerTopology::Frame | ContainerTopology::Stack)
        );
        let lanes =
            topology == Some(ContainerTopology::GridLanes) || flags.display() == Display::GridLanes;
        let explicit_grid = topology == Some(ContainerTopology::Grid) || lanes;
        let tracks = |tracks: &[GridTrack]| {
            grid::admitted_grid_tracks(tracks, explicit_grid, lanes)
                .map(|track| track.resolve(context, explicit_grid))
                .collect()
        };
        let auto_tracks = |tracks: &[TrackSize]| {
            tracks
                .iter()
                .map(|track| track.resolve(context, explicit_grid))
                .collect()
        };
        let grid = if cell { None } else { self.grid_style(id) };
        let shared_tracks = previous.grid.as_ref().filter(|tracks| {
            grid.is_some_and(|grid| grid::tracks_match(grid, tracks, context, explicit_grid, lanes))
        });
        let grid = grid.filter(|_| shared_tracks.is_none());
        let normal_to_start = |alignment: AlignItems| {
            if topology.is_some() && alignment == AlignItems::NORMAL {
                AlignItems::START
            } else {
                alignment
            }
        };
        let [padding_order, margin_order, inset_order, _] =
            self.inline_edge_precedence(id).copied().unwrap_or_default();
        let [left, right, top, bottom] = self
            .layout_border(id, direction)
            .0
            .map(|px| node::solver_length(px, true));
        let axes = self.axis_sizing(id, query);
        let ratio = self.layout_aspect_ratio(id);
        let ratio_axis = [0, 1].map(|axis| {
            ratio.is_some()
                && axes[axis] == Some(AxisSizing::Auto)
                && axes[1 - axis].is_some_and(|sizing| sizing.is_extrinsic(true, |_| false))
        });
        let mut style = Style {
            size,
            direction: direction.to_taffy(),
            min_size,
            max_size,
            // Flex and grid read the child's ratio before calling compute_child_layout.
            // Let that callback supply the clamped size of an aspect-ratio-derived axis.
            aspect_ratio: ratio.filter(|_| !ratio_axis.contains(&true)),
            contain,
            display: match flags.display_for_query(query.display) {
                Display::None => taffy::Display::None,
                Display::Grid => taffy::Display::Grid,
                Display::GridLanes => taffy::Display::GridLanes,
                Display::Flex | Display::Contents => taffy::Display::Flex,
            },
            flex_direction: self.flex_axis(id, query).to_taffy(),
            flex_wrap: query
                .wrap
                .or_else(|| self.flex_wrap(id).copied())
                .unwrap_or_default()
                .to_taffy(topology == Some(ContainerTopology::Flow)),
            flex_line_count: query
                .flex_line_count
                .or_else(|| self.flex_line_count(id).copied())
                .unwrap_or_default(),
            grid_lanes_direction: query
                .grid_lanes_direction
                .or_else(|| self.grid_lanes_direction(id).copied())
                .unwrap_or_default()
                .to_solver(),
            fit_tolerance: query
                .fit_tolerance
                .or_else(|| self.fit_tolerance(id).copied())
                .unwrap_or_default()
                .resolve(context),
            flex_grow: node::solver_length(self.flex_grow(id).copied().unwrap_or_default(), true),
            flex_shrink: node::solver_length(
                self.flex_shrink(id)
                    .copied()
                    .filter(|value| value.is_finite())
                    .unwrap_or(1.0),
                true,
            ),
            flex_basis: self
                .flex_basis(id)
                .copied()
                .unwrap_or_default()
                .dimension(context),
            grid_template_rows: grid.map_or_else(Vec::new, |grid| tracks(&grid.grid_template_rows)),
            grid_template_columns: grid
                .map_or_else(Vec::new, |grid| tracks(&grid.grid_template_columns)),
            grid_auto_rows: grid.map_or_else(Vec::new, |grid| auto_tracks(&grid.grid_auto_rows)),
            grid_auto_columns: grid
                .map_or_else(Vec::new, |grid| auto_tracks(&grid.grid_auto_columns)),
            grid_auto_flow: match query.dense {
                Some(true) => taffy::GridAutoFlow::RowDense,
                Some(false) => taffy::GridAutoFlow::Row,
                None => self
                    .grid_auto_flow(id)
                    .copied()
                    .unwrap_or_default()
                    .to_taffy(),
            },
            grid_row: self
                .grid_row(id)
                .map_or_else(Default::default, Line::to_taffy),
            grid_column: self
                .grid_column(id)
                .map_or_else(Default::default, Line::to_taffy),
            align_items: normal_to_start(query.align_items.unwrap_or(layout.align_items))
                .to_taffy(),
            align_self: layout.align_self.map(AlignSelf::to_taffy),
            align_content: self
                .align_content(id)
                .copied()
                .unwrap_or_default()
                .to_taffy(),
            justify_content: query
                .justify_content
                .unwrap_or(layout.justify_content)
                .to_taffy(),
            justify_items: normal_to_start(
                query
                    .justify_items
                    .or_else(|| self.justify_items(id).copied())
                    .unwrap_or_default(),
            )
            .to_taffy(),
            justify_self: self.justify_self(id).copied().map(JustifySelf::to_taffy),
            position: match layout.position {
                Position::Relative | Position::Sticky => taffy::Position::Relative,
                Position::Absolute => taffy::Position::Absolute,
            },
            inset: if layout.position == Position::Sticky {
                Style::<String>::DEFAULT.inset
            } else {
                self.inset(id)
                    .copied()
                    .unwrap_or_default()
                    .physical(direction, inset_order)
                    .map(length_auto)
                    .into_solver()
            },
            padding: query
                .padding
                .or_else(|| self.padding(id).copied())
                .unwrap_or(EdgeInsets::ZERO)
                .physical(direction, padding_order)
                .map(percentage)
                .into_solver(),
            margin: self
                .margin(id)
                .copied()
                .unwrap_or(EdgeInsets::ZERO)
                .physical(direction, margin_order)
                .map(length_auto)
                .into_solver(),
            border: SolverEdges {
                left,
                right,
                top,
                bottom,
            }
            .map(length),
            gap: SolverSize {
                width: gap(query
                    .column_gap
                    .or(query.gap)
                    .or_else(|| self.column_gap(id).copied())),
                height: gap(query
                    .row_gap
                    .or(query.gap)
                    .or_else(|| self.row_gap(id).copied())),
            },
            ..Style::DEFAULT
        };
        if cell {
            style.align_content = taffy::AlignContent::STRETCH;
            style.justify_content = taffy::JustifyContent::STRETCH;
        }
        for (index, (axis, sizing)) in [LayoutAxis::X, LayoutAxis::Y]
            .into_iter()
            .zip(axes)
            .enumerate()
        {
            if let Some(sizing) = sizing {
                project_axis_to_taffy(
                    axis,
                    sizing,
                    parent.main_axis,
                    parent.stretch[index],
                    |len| len.to_taffy_non_negative(context, LengthPercentageAuto::auto()),
                    &mut style,
                );
            }
            if ratio_axis[index] {
                let zero = LengthPercentageAuto::length(0.0);
                if axis == LayoutAxis::X {
                    style.min_size.width = zero;
                } else {
                    style.min_size.height = zero;
                }
                if parent.main_axis != Some(axis) {
                    let align = if parent.main_axis.is_none() && axis == LayoutAxis::X {
                        &mut style.justify_self
                    } else {
                        &mut style.align_self
                    };
                    if align.is_none_or(|align| {
                        matches!(align, taffy::AlignSelf::NORMAL | taffy::AlignSelf::STRETCH)
                    }) {
                        *align = Some(taffy::AlignSelf::START);
                    }
                }
            }
        }
        style.flex_grow = node::solver_length(style.flex_grow, true);
        if let Some(place) = parent.topology.and_then(|topology| {
            finalize_child_placement(
                topology,
                parent.direction,
                self.offset_x(id).copied(),
                self.offset_y(id).copied(),
            )
        }) {
            use taffy::prelude::TaffyGridLine;
            style.grid_row = taffy::geometry::Line::from_line_index(place.row as i16);
            style.grid_column = taffy::geometry::Line::from_line_index(place.column as i16);
            if place.is_relative() {
                style.position = taffy::Position::Relative;
                style.inset = SolverEdges {
                    left: place
                        .left
                        .map_or_else(LengthPercentageAuto::auto, length_auto),
                    right: place
                        .right
                        .map_or_else(LengthPercentageAuto::auto, length_auto),
                    top: place
                        .top
                        .map_or_else(LengthPercentageAuto::auto, length_auto),
                    bottom: LengthPercentageAuto::auto(),
                };
            }
        }
        (style.overflow, style.scrollbar_width) = self.solver_overflow(id, auto_gutters);
        (style, units.get(), shared_tracks.cloned())
    }

    fn solver_overflow(
        &self,
        id: NodeId,
        auto_gutters: [bool; 2],
    ) -> (Point<taffy::Overflow>, f32) {
        let flags = self.flags[id];
        let scroll_mode = self.scroll_mode(id).copied().unwrap_or_default();
        let reserved = matches!(scroll_mode, ScrollMode::Always | ScrollMode::Reserve);
        let [auto_x, auto_y] = flags.auto_scroll_axes();
        let auto_gutters = [auto_x && auto_gutters[0], auto_y && auto_gutters[1]];
        let use_gutter = auto_gutters.contains(&true);
        let overflow = |axis, gutter| match axis {
            Overflow::Visible if flags.clip_children() => taffy::Overflow::Clip,
            Overflow::Visible if auto_x || auto_y => taffy::Overflow::Clip,
            Overflow::Visible => taffy::Overflow::Visible,
            Overflow::Clip => taffy::Overflow::Clip,
            Overflow::Hidden => taffy::Overflow::Hidden,
            Overflow::Scroll if scroll_mode == ScrollMode::Never || use_gutter && !reserved => {
                taffy::Overflow::Hidden
            }
            Overflow::Scroll => taffy::Overflow::Scroll,
            Overflow::Auto if scroll_mode != ScrollMode::Never && (reserved || gutter) => {
                taffy::Overflow::Scroll
            }
            Overflow::Auto => taffy::Overflow::Hidden,
        };
        let axes = Point {
            x: overflow(flags.overflow_x, auto_gutters[0]),
            y: overflow(flags.overflow_y, auto_gutters[1]),
        };
        (axes, if reserved || use_gutter { 12.0 } else { 0.0 })
    }
}

type MeasureKey = (NodeId, [Option<u32>; 2], [u64; 2]);
type LeafMeasurement = (SolverSize<f32>, Option<FirstLine>);
// PerformLayout can reuse a size query without resolving the style a second time.
type LeafMeasurements = FxHashMap<MeasureKey, (LeafMeasurement, Option<f32>)>;

// Only plain, unedited text with default presentation and bounded ink is retained.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MeasuredTextEnvelope {
    content_width_bits: u32,
    pub(crate) block: TextBlock,
    pub(crate) margin: f32,
}

const _: () = assert!(size_of::<MeasuredTextEnvelope>() == 16);

// A leaf can replay either of its last two final layouts without invoking
// the measure callback. Keep both widths so reversing a resize stays bounded.
#[derive(Debug)]
struct TextEnvelopes([MeasuredTextEnvelope; 2]);

impl TextEnvelopes {
    fn at_width(&self, width: f32) -> Option<MeasuredTextEnvelope> {
        self.0
            .into_iter()
            .find(|entry| entry.content_width_bits == width.to_bits())
    }
}

struct LeafMeasureInput<'a> {
    id: NodeId,
    kind: &'a NodeKind,
    text: Option<TextContent<'a>>,
    style: ResolvedTextStyle<'a>,
    known: SolverSize<Option<f32>>,
    available: SolverSize<SolverSpace>,
    presentation: TextPresentation,
    placeholder: Option<&'a str>,
    has_editor: bool,
    has_overlay: bool,
    single_lines: Option<&'a mut SparseSecondaryMap<NodeId, LeafMeasurement>>,
}

struct LeafProbe<'a> {
    id: NodeId,
    flags: LayoutFlags,
    validating: bool,
    envelope_slot: usize,
    single_lines: &'a mut SparseSecondaryMap<NodeId, LeafMeasurement>,
}

// Restrict the width shortcut to plain LTR runs without mandatory breaks,
// bidi controls, glyph displacement, truncation or negative spacing. The live
// source includes retained scratch strings even when the authored kind is stale.
fn single_line_candidate(text: Option<TextContent<'_>>, style: ResolvedTextStyle<'_>) -> bool {
    matches!(text, Some(TextContent::Plain(value)) if value.bytes().all(|c| (32..=126).contains(&c)))
        && style.direction == crate::text::TextDirection::Ltr
        && style.max_lines.is_none()
        && style.text_overflow == crate::text::TextOverflow::Clip
        && style.text_modifier_range.is_none()
        && style.shadow.is_none()
        && style.stroke.is_none()
        && style.letter_spacing >= 0.
        && style.word_spacing >= 0.
        && style.reveal == crate::text::RevealLimit::All
}

struct LeafSources<'a> {
    envelopes: &'a mut FxHashMap<NodeId, TextEnvelopes>,
    native_text: bool,
    kinds: &'a KindColumn,
    links: &'a SlotMap<NodeId, NodeLinks>,
    styles: &'a SparseSecondaryMap<NodeId, TextStyle>,
    decorations: &'a SparseSecondaryMap<NodeId, TextDecorationOverride>,
    theme: &'a ThemeScopes,
    alignment: &'a SparseSecondaryMap<NodeId, TextVerticalAlign>,
    edits: &'a SparseSecondaryMap<NodeId, TextEditState>,
    overlays: &'a SparseSecondaryMap<NodeId, crate::text::TextDecorationOverlay>,
    semantics: &'a SparseSecondaryMap<NodeId, SemanticsNode>,
    controls: &'a SparseSecondaryMap<NodeId, ControlSemantics>,
    locale: Option<&'a smol_str::SmolStr>,
    viewport: ViewportMetrics,
}

impl LeafSources<'_> {
    fn layout(
        &mut self,
        input: taffy::LayoutInput,
        probe: LeafProbe<'_>,
        style: &SolverStyle,
        calc: &dyn Fn(CalcHandle, f32) -> f32,
        measures: &mut LeafMeasurements,
        measure: &mut impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement,
    ) -> taffy::LayoutOutput {
        let id = probe.id;
        let kind = &self.kinds[id];
        let edit = self.edits.get(id);
        let text = if matches!(kind, NodeKind::Text(_))
            && let Some(edit) = edit
        {
            Some(crate::text::TextContent::Plain(edit.draft()))
        } else {
            self.kinds.text_content(id)
        };
        let is_text = text.is_some();
        let (edit, semantic) = if is_text {
            (edit, self.semantics.get(id))
        } else {
            (None, None)
        };
        let mut first_line = None;
        let mut measured_ink = None;
        let intrinsic = |known: SolverSize<Option<f32>>, mut space: SolverSize<SolverSpace>| {
            let plain = self.native_text && matches!(kind, NodeKind::Text(_));
            if plain
                && !probe.flags.contains(LayoutFlags::PARENT_HEIGHT)
                && input.known_dimensions.height.is_none()
            {
                space.height = SolverSpace::MaxContent;
            }
            let bits = [known.width, known.height].map(|value| value.map(f32::to_bits));
            let key = (id, bits, [space.width, space.height].map(space_key));
            let ((size, line), margin) = *measures.entry(key).or_insert_with(|| {
                // Keep the unconstrained content measurement, never a stretched
                // border box. Taffy still computes padding and clamps each probe.
                let authored = TextStyle::defaulted(self.styles.get(id));
                let style = authored.resolve(
                    Direction::from_taffy(style.direction),
                    self.locale,
                    self.viewport.root_font_size,
                );
                let style = if is_text {
                    let style = self
                        .theme
                        .resolve_text_style(id, self.links, self.viewport, style);
                    let mut style = self.kinds.resolve_text_leaf(id, style);
                    style.decoration = resolve_text_decoration_in(
                        id,
                        style.decoration,
                        self.decorations,
                        self.theme,
                        self.links,
                    );
                    style
                } else {
                    style
                };
                let presentation = if is_text {
                    TextPresentation::resolve(
                        id,
                        self.links,
                        self.semantics,
                        self.controls,
                        semantic,
                        edit,
                        || false,
                    )
                } else {
                    TextPresentation::default()
                };
                let safe = plain
                    && edit.is_none()
                    && known.height.is_none()
                    && presentation == TextPresentation::default()
                    && style.text_effect.is_none()
                    && style.decoration == Default::default()
                    && !self.kinds.has_leaf_ink_effects(id);
                let margin = safe
                    .then(|| {
                        // Match run paint. Even finite components can overflow in sum.
                        let shadow = style
                            .shadow
                            .filter(|s| s.offset.into_iter().all(f32::is_finite))
                            .map_or(0., |s| s.offset[1].abs());
                        let stroke = style
                            .stroke
                            .filter(|s| s.width.is_finite() && s.width > 0.)
                            .map_or(0., |s| s.width);
                        2. * style.font_size.max(DEFAULT_ROOT_FONT_SIZE) + shadow + stroke
                    })
                    .filter(|margin| margin.is_finite());
                let reusable = safe && !probe.validating && single_line_candidate(text, style);
                if reusable
                    && let SolverSpace::Definite(width) = space.width
                    && let Some(&(mut natural, line)) = probe.single_lines.get(id)
                    && width >= natural.width
                    && known.width.is_none_or(|w| w >= natural.width)
                {
                    natural.width = known.width.unwrap_or(natural.width);
                    return ((natural, line), margin);
                }
                let measured = measure(LeafMeasureInput {
                    id,
                    kind,
                    text,
                    style,
                    known,
                    available: space,
                    presentation,
                    placeholder: presentation.layout_placeholder(edit, semantic),
                    has_editor: edit.is_some(),
                    has_overlay: crate::text::TextDecorationOverlay::active_in(self.overlays, id),
                    single_lines: reusable.then_some(&mut *probe.single_lines),
                });
                (measured, margin)
            });
            measured_ink = margin.map(|margin| (known.width, space.width, margin));
            first_line = line;
            size.map(|extent| node::solver_length(extent, true))
        };
        let mut output = compute_leaf_layout(input, style, calc, intrinsic);
        if input.run_mode == taffy::RunMode::PerformLayout {
            let Some(line) = first_line else {
                if matches!(kind, NodeKind::Text(_)) {
                    self.envelopes.remove(&id);
                }
                return output;
            };
            use taffy::ResolveOrZero;
            let edges = style
                .padding()
                .resolve_or_zero(input.parent_size.width, calc)
                + style
                    .border()
                    .resolve_or_zero(input.parent_size.width, calc);
            let content = inset_rect(
                Rect::new(0.0, 0.0, output.size.width, output.size.height),
                Edges::from_solver(edges),
            );
            if let Some((known, available, margin)) = measured_ink
                && (known == Some(content.width)
                    || available == SolverSpace::Definite(content.width)
                    || probe.single_lines.get(id).is_some_and(|(natural, _)| {
                        content.width >= natural.width
                            && known.is_none_or(|w| w >= natural.width)
                            && matches!(available, SolverSpace::Definite(w) if w >= natural.width)
                    }))
            {
                let next = MeasuredTextEnvelope {
                    content_width_bits: content.width.to_bits(),
                    block: line.block,
                    margin,
                };
                self.envelopes
                    .entry(id)
                    .or_insert(TextEnvelopes([next; 2]))
                    .0[probe.envelope_slot] = next;
            } else {
                self.envelopes.remove(&id);
            }
            let align = TextVerticalAlign::resolve(self.alignment.get(id), edit, || {
                SemanticsRole::effective(semantic, self.controls.get(id)).optical_scope()
                    == Some(true)
            });
            // Paint snaps the final origin after placement.
            let clamp_center =
                edit.is_some_and(|edit| edit.config().is_none_or(|config| config.multiline));
            output.baselines.first = Some(
                align.origin(content, [0.0; 2], None, line.block, clamp_center)[1] + line.baseline,
            );
        }
        output
    }
}

const WARM_SCRATCH_CAPACITY: usize = 64;
const RESIZE_SCRATCH_CAPACITY: usize = 8_192;

#[derive(Debug, Default)]
pub(crate) struct LayoutState {
    nodes: LayoutNodes,
    children: Children,
    flattened: Children,
    caches: LayoutCaches,
    styles: ResolvedStyles,
    split: SplitState,
    queries: ContainerQueries,
    placement_graph: PlacementGraph,
    placing: Option<bool>,
    placement_scope: Option<NodeId>,
    placement_work: FxHashMap<NodeId, PlacementWork>,
    publication: Option<presentation::LayoutPublication>,
    solve_counts: Option<FxHashMap<NodeId, usize>>,
    gutter_changes: FxHashMap<NodeId, [bool; 2]>,
    roots: FxHashSet<NodeId>,
    pending: FxHashMap<NodeId, PendingLayout>,
    default_surface: SurfaceLayout,
    surfaces: SparseSecondaryMap<NodeId, SurfaceLayout>,
    surface_geometry: SparseSecondaryMap<NodeId, u64>,
    surface_layout: SparseSecondaryMap<NodeId, u64>,
    surface_layout_epoch: u64,
    root_sizing: SparseSecondaryMap<NodeId, RootSizing>,
    reveal_natural_boxes: SparseSecondaryMap<NodeId, RevealBox>,
    reveal_start_extents: SparseSecondaryMap<NodeId, [Option<f32>; 2]>,
    sticky_nodes: SparseSecondaryMap<NodeId, [f32; 2]>,
    sticky_order: Vec<(usize, NodeId)>,
    resize_observers: SparseSecondaryMap<NodeId, Option<Rect>>,
    resized_nodes: Vec<(NodeId, Rect)>,
    pending_layer_reveals: FxHashMap<NodeId, (u64, OccupantId)>,
    applying_feedback: bool,
    deferring_sticky_offsets: bool,
    feedback_revision: u64,
    settled_revision: u64,
    layout_passes: u64,
    geometry_revision: u64,
    placement_metrics_revision: u64,
    relative: FxHashMap<NodeId, UnitFlags>,
    parent_placements: SparseSecondaryMap<NodeId, ParentPlacement>,
    root_direction: Direction,
    stack: Vec<NodeId>,
    changed: Vec<NodeId>,
    flip_pre_pass: Vec<(NodeId, usize, Rect, Option<[f32; 2]>)>,
    provisional_layout_nodes: Vec<NodeId>,
    overlay_posts: Vec<presentation::DeferredLayoutPost>,
    overlay_scroll_geometry: FxHashMap<NodeId, ScrollGeometry>,
    solve_roots: FxHashSet<NodeId>,
    contents_refresh: FxHashSet<NodeId>,
    measures: LeafMeasurements,
    measured_text_envelopes: FxHashMap<NodeId, TextEnvelopes>,
}

#[derive(Debug, Default)]
struct PendingLayout {
    style: bool,
    external: bool,
    stable_measure: bool,
}

#[derive(Debug, Default, Clone, Copy)]
struct PlacementWork {
    refresh: bool,
    remeasure: bool,
    external: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct MeasuredScrollOverflow {
    pub(crate) rect: [f32; 4],
    pub(crate) reversed: [bool; 2],
    pub(crate) raw_signed: [f32; 2],
}

#[derive(Debug, Default, Clone, Copy)]
struct SurfaceLayout {
    viewport: Option<ViewportMetrics>,
    snap: Option<(f32, [f32; 2])>,
    overflow_scale: Option<f32>,
    mapping: Option<SurfaceMapping>,
    text_input: Option<(FontScope, f32, Option<f32>)>,
    direction: Direction,
    direction_override: Option<Direction>,
    dirty_visuals: bool,
}

// Valid for one immutable view of StyleColumns and one viewport. Only
// newly interned nodes become representatives, so no entry can be released
// or redirected to a scratch style during this pass.
#[derive(Clone, Copy)]
struct Projection {
    source: NodeId,
    direction: Direction,
    parent: ParentPlacement,
    style: solve::StyleId,
    units: UnitFlags,
}

struct LayoutSyncArgs<'a, TextUnits> {
    styles: &'a StyleColumns,
    layers: &'a LayerStack,
    lexical: (&'a SlotMap<NodeId, NodeLinks>, &'a Children),
    text_units: TextUnits,
    viewport: ViewportMetrics,
    scope: &'a LayoutScope,
    previous: Option<ViewportMetrics>,
    direction_changed: bool,
    root_direction: Direction,
}

#[derive(Debug)]
struct LayoutScope {
    surface: Option<NodeId>,
    all_roots: bool,
}

struct LayoutPassGuard<'a> {
    tree: &'a mut UiTree,
    scope: &'a LayoutScope,
    previous_scope: Option<NodeId>,
    finished: bool,
}

impl Drop for LayoutPassGuard<'_> {
    fn drop(&mut self) {
        let layout = &mut self.tree.layout;
        layout.placement_scope = self.previous_scope;
        if self.finished {
            return;
        }
        // A leaf callback can unwind after the base geometry has been published.
        // Schedule a fresh solve even if that publication already drained pending work.
        layout.resume_overlay_posts(None);
        layout.measures.clear();
        layout.surface_mut(self.scope).viewport = None;
        if self.scope.all_roots {
            for (_, surface) in &mut layout.surfaces {
                surface.viewport = None;
            }
        }
    }
}

fn flattened_children(
    children: &Children,
    styles: &StyleColumns,
    parent: NodeId,
) -> impl Iterator<Item = NodeId> {
    let mut branches: smallvec::SmallVec<[_; 4]> =
        smallvec::smallvec![children_of(children, parent).iter()];
    std::iter::from_fn(move || {
        while let Some(branch) = branches.last_mut() {
            let Some(&child) = branch.next() else {
                branches.pop();
                continue;
            };
            if styles.flags[child].display() != Display::Contents {
                return Some(child);
            }
            branches.push(children_of(children, child).iter());
        }
        None
    })
}

impl LayoutScope {
    fn new(tree: &UiTree, root: Option<NodeId>) -> Self {
        Self::for_layout(&tree.layout, &tree.layers, root)
    }

    fn for_layout(layout: &LayoutState, layers: &LayerStack, root: Option<NodeId>) -> Self {
        let surface = root.map(|id| layout_surface_of(&layout.nodes, layers, id));
        Self {
            surface,
            all_roots: surface.is_none(),
        }
    }

    fn includes(&self, nodes: &LayoutNodes, layers: &LayerStack, id: NodeId) -> bool {
        self.surface
            .is_none_or(|surface| layout_surface_of(nodes, layers, id) == surface)
    }
}

fn layout_surface_of(nodes: &LayoutNodes, layers: &LayerStack, id: NodeId) -> NodeId {
    let mut root = layout_root_of(nodes, id);
    for _ in 0..layers.len() {
        let Some(surface) = layers.surface(root) else {
            break;
        };
        let next = layout_root_of(nodes, surface);
        if next == root {
            break;
        }
        root = next;
    }
    root
}

fn layout_root_of(nodes: &LayoutNodes, mut id: NodeId) -> NodeId {
    while let Some(parent) = nodes.get(id).and_then(|node| node.parent) {
        id = parent;
    }
    id
}

impl LayoutState {
    fn next_geometry_revision(&mut self) -> u64 {
        self.geometry_revision = self.geometry_revision.wrapping_add(1);
        self.geometry_revision
    }

    pub(crate) fn release_heap_columns(
        self,
        record: &mut dyn FnMut(&'static str, &mut dyn FnMut()),
    ) {
        self.caches.release_heap_columns(record);
        self.styles.release_heap_columns(record);
        self.split.release_heap_columns(record);
        self.queries.release_heap_columns(record);
        self.placement_graph.release_heap_columns(record);
        release_column(record, "layout.placement_work", self.placement_work);
        release_column(record, "layout.solve_counts", self.solve_counts);
        release_column(record, "layout.gutter_changes", self.gutter_changes);
        release_column(record, "layout.nodes", self.nodes);
        release_column(record, "layout.children", self.children);
        release_column(record, "layout.flattened", self.flattened);
        release_column(record, "layout.roots", self.roots);
        release_column(record, "layout.pending", self.pending);
        release_column(record, "layout.surfaces", self.surfaces);
        release_column(record, "layout.surface_geometry", self.surface_geometry);
        release_column(record, "layout.surface_layout", self.surface_layout);
        release_column(record, "layout.root_sizing", self.root_sizing);
        release_column(
            record,
            "layout.reveal_natural_boxes",
            self.reveal_natural_boxes,
        );
        release_column(
            record,
            "layout.reveal_start_extents",
            self.reveal_start_extents,
        );
        release_column(record, "layout.sticky_nodes", self.sticky_nodes);
        release_column(record, "layout.sticky_order", self.sticky_order);
        release_column(record, "layout.resize_observers", self.resize_observers);
        release_column(record, "layout.resized_nodes", self.resized_nodes);
        release_column(
            record,
            "layout.pending_layer_reveals",
            self.pending_layer_reveals,
        );
        release_column(record, "layout.relative", self.relative);
        release_column(record, "layout.parent_placements", self.parent_placements);
        release_column(record, "layout.stack", self.stack);
        release_column(record, "layout.changed", self.changed);
        release_column(record, "layout.flip_pre_pass", self.flip_pre_pass);
        release_column(
            record,
            "layout.provisional_layout_nodes",
            self.provisional_layout_nodes,
        );
        release_column(record, "layout.overlay_posts", self.overlay_posts);
        release_column(
            record,
            "layout.overlay_scroll_geometry",
            self.overlay_scroll_geometry,
        );
        release_column(record, "layout.solve_roots", self.solve_roots);
        release_column(record, "layout.measures", self.measures);
        release_column(
            record,
            "layout.measured_text_envelopes",
            self.measured_text_envelopes,
        );
    }

    accessors! {
        pub(crate) fn parent(&self, id: NodeId) -> Option<NodeId> = self.nodes.get(id)?.parent;
        pub(crate) fn root_ids(&self) -> impl Iterator<Item = NodeId> + '_ = self.roots.iter().copied();
        pub(crate) fn direction(&self, node: NodeId) -> Direction =
            self.nodes.get(node).and_then(|node| node.direction).unwrap_or(self.root_direction);
        pub(crate) fn invalidate(&mut self, id: NodeId, flags: DirtyFlags) -> () = {
            if flags.contains(DirtyFlags::LAYOUT) && !self.is_exiting(id) {
                self.invalidate_text_envelope(id);
                self.nodes.mark_pending_path(id, true);
                let pending = self.pending.entry(id).or_default();
                pending.style |= flags.contains(DirtyFlags::STYLE);
                pending.external |= !self.applying_feedback;
                pending.stable_measure = false;
            }
        };
        pub(crate) fn measured_scroll_overflow(&self, id: NodeId, bounds: Rect) -> Option<MeasuredScrollOverflow> = {
            let layout = self.nodes.get(id)?.measured;
            if (layout.size.width, layout.size.height) != (bounds.width, bounds.height) {
                return None;
            }
            let overflow = layout.scrollable_overflow_rect;
            let rect = overflow.rect();
            let reversed = overflow.is_reversed();
            let raw_signed = scroll::layout_signed_raw_scroll_overflow(&layout);
            Some(MeasuredScrollOverflow {
                rect: [rect.left, rect.right, rect.top, rect.bottom],
                reversed: [reversed.x, reversed.y],
                raw_signed,
            })
        };
        pub(crate) fn scroll_limit(&self, id: NodeId, bounds: Rect, scale_factor: f32) -> Option<[f32; 2]> = {
            let layout = self.nodes.get(id)?.measured;
            if (layout.size.width, layout.size.height) != (bounds.width, bounds.height) { return None; }
            Some(scroll::layout_scroll_limit(&layout, scale_factor))
        };
    }

    pub(crate) fn text_baseline_dependency(&self, id: NodeId) -> bool {
        self.nodes.baseline_dependency(id)
    }

    pub(crate) fn fixed_text_minimum_is_independent(&self, id: NodeId) -> bool {
        if self.styles.has_reveal(id) {
            return false;
        }
        let Some(parent) = self.box_parent(id) else {
            return true;
        };
        let container = self.styles.style(self.nodes[parent].style);
        let item = self.styles.style(self.nodes[id].style);
        if solve::flex_minimum_is_independent(item, container) {
            return true;
        }
        let row = horizontal(container.flex_direction);
        let size = if row {
            item.size.width
        } else {
            item.size.height
        };
        let Some(preferred) = size.into_option() else {
            return false;
        };
        if !item.flex_basis.is_auto() {
            return false;
        }
        // A lone item that fits its root has no negative free space to share.
        // This proof is local to this allocation, so discard probes on edit.
        let layout = self.nodes[parent].measured;
        let margins = self.nodes[id].measured.margin;
        self.box_parent(parent).is_none()
            && solve::solver_children(&self.children, &self.flattened, parent) == [id]
            && if row {
                layout.content_box_width() >= preferred + margins.horizontal_axis_sum()
            } else {
                layout.content_box_height() >= preferred + margins.vertical_axis_sum()
            }
    }

    pub(crate) fn invalidate_fixed_text(&mut self, id: NodeId) {
        self.invalidate_text_envelope(id);
        self.caches.clear(id, &mut self.nodes[id]);
    }

    pub(crate) fn invalidate_text_envelope(&mut self, id: NodeId) {
        self.measured_text_envelopes.remove(&id);
    }

    fn is_exiting(&self, id: NodeId) -> bool {
        self.nodes
            .get(id)
            .is_some_and(|entry| entry.flags.contains(LayoutFlags::EXITING))
    }

    fn exclude_from_layout(&mut self, id: NodeId) -> Option<NodeId> {
        let entry = self.nodes.get_mut(id)?;
        if entry.flags.contains(LayoutFlags::EXITING) {
            return None;
        }
        let before = self.split.contribution(id, entry);
        entry.flags.insert(LayoutFlags::EXITING);
        let parent = entry.parent;
        self.split
            .update_parents(&self.nodes, parent, before, Default::default());
        self.roots.remove(&id);
        self.pending.remove(&id);
        self.nodes[id].flags.remove(LayoutFlags::PENDING_SUBTREE);
        self.relative.remove(&id);
        self.parent_placements.remove(id);
        if let Some(parent) = parent {
            self.detach_child(parent, id);
        }
        parent.filter(|&parent| !self.is_exiting(parent))
    }

    fn restore_exiting(&mut self, id: NodeId) -> Option<NodeId> {
        let entry = self.nodes.get_mut(id)?;
        if !entry.flags.contains(LayoutFlags::EXITING) {
            return None;
        }
        entry.flags.remove(LayoutFlags::EXITING);
        let parent = entry.parent;
        let contribution = self.split.contribution(id, entry);
        if let Some(parent) = parent {
            self.attach_child(parent, id);
        } else {
            self.roots.insert(id);
        }
        self.split
            .update_parents(&self.nodes, parent, Default::default(), contribution);
        Some(parent.unwrap_or(id))
    }

    fn root_of(&self, id: NodeId) -> NodeId {
        layout_root_of(&self.nodes, id)
    }

    fn box_parent(&self, id: NodeId) -> Option<NodeId> {
        std::iter::successors(self.parent(id), |&node| self.parent(node))
            .find(|&node| !self.nodes[node].contents)
    }

    fn surface(&self, root: Option<NodeId>) -> &SurfaceLayout {
        root.and_then(|id| self.surfaces.get(id))
            .unwrap_or(&self.default_surface)
    }

    fn surface_mut(&mut self, scope: &LayoutScope) -> &mut SurfaceLayout {
        let default = self.default_surface;
        scope
            .surface
            .and_then(|id| self.surfaces.entry(id))
            .map_or(&mut self.default_surface, |entry| entry.or_insert(default))
    }

    fn has_pending(&self, scope: &LayoutScope, layers: &LayerStack) -> bool {
        self.pending
            .keys()
            .any(|&node| scope.includes(&self.nodes, layers, node))
    }

    fn has_placement_work(&self, scope: &LayoutScope, remeasure: bool) -> bool {
        let pending = |work: &PlacementWork| work.refresh || remeasure && work.remeasure;
        if let Some(surface) = scope.surface {
            self.placement_work.get(&surface).is_some_and(pending)
        } else {
            self.placement_work.values().any(pending)
        }
    }

    pub(crate) fn dirty_surface(&mut self, id: NodeId, layers: &crate::behaviors::LayerStack) {
        if !self.surfaces.is_empty() {
            let root = layout_surface_of(&self.nodes, layers, id);
            if let Some(surface) = self.surfaces.get_mut(root) {
                surface.dirty_visuals = true;
            }
        }
    }

    pub(crate) fn dirty_all_surfaces(&mut self) {
        for (_, surface) in &mut self.surfaces {
            surface.dirty_visuals = true;
        }
    }

    pub(crate) fn retire_surface(&mut self, root: NodeId) -> bool {
        if !self.placement_work.is_empty() {
            self.placement_work.remove(&root);
        }
        if !self.surface_geometry.is_empty() {
            self.surface_geometry.remove(root);
        }
        if !self.surface_layout.is_empty() {
            self.surface_layout.remove(root);
        }
        !self.surfaces.is_empty() && self.surfaces.remove(root).is_some()
    }

    pub(crate) fn spawn(&mut self, id: NodeId, parent: Option<NodeId>) {
        self.nodes.insert(
            id,
            LayoutNode {
                parent,
                ..LayoutNode::default()
            },
        );
        if let Some(parent) = parent {
            self.attach_child(parent, id);
        } else {
            self.roots.insert(id);
        }
    }

    pub(crate) fn remove(&mut self, id: NodeId) {
        if let Some(mut node) = self.nodes.remove(id) {
            if let Some(parent) = node.parent {
                self.detach_child(parent, id);
                let before = self.split.contribution(id, &node);
                self.split
                    .update_parents(&self.nodes, Some(parent), before, Default::default());
            }
            if !self.split.is_empty() {
                self.split.remove(id);
            }
            self.queries.remove(id);
            self.styles.remove(id, node.style);
            self.caches.remove(id, &mut node);
        }
        if !self.measured_text_envelopes.is_empty() {
            self.measured_text_envelopes.remove(&id);
        }
        if !self.children.is_empty() {
            self.children.remove(id);
        }
        if !self.flattened.is_empty() {
            self.flattened.remove(id);
        }
        if !self.roots.is_empty() {
            self.roots.remove(&id);
        }
        if !self.pending.is_empty() {
            self.pending.remove(&id);
        }
        if !self.relative.is_empty() {
            self.relative.remove(&id);
        }
        if !self.parent_placements.is_empty() {
            self.parent_placements.remove(id);
        }
        self.retire_surface(id);
        if !self.root_sizing.is_empty() {
            self.root_sizing.remove(id);
        }
        if !self.reveal_natural_boxes.is_empty() {
            self.reveal_natural_boxes.remove(id);
        }
        if !self.reveal_start_extents.is_empty() {
            self.reveal_start_extents.remove(id);
        }
        if !self.sticky_nodes.is_empty() {
            self.sticky_nodes.remove(id);
        }
        if !self.resize_observers.is_empty() && self.resize_observers.remove(id).is_some() {
            self.resized_nodes.retain(|(node, _)| *node != id);
        }
    }

    pub(crate) fn clear_text_envelopes(&mut self) {
        self.measured_text_envelopes.clear();
    }

    pub(crate) fn reparent(&mut self, child: NodeId, parent: Option<NodeId>) {
        let exiting = self.is_exiting(child);
        let crosses_surface = !exiting
            && !self.relative.is_empty()
            && self.root_of(child) != parent.map_or(child, |id| self.root_of(id));
        let old = std::mem::replace(&mut self.nodes[child].parent, parent);
        if old != parent {
            let contribution = self.split.contribution(child, &self.nodes[child]);
            self.split
                .update_parents(&self.nodes, old, contribution, Default::default());
            self.split
                .update_parents(&self.nodes, parent, Default::default(), contribution);
        }
        self.caches.contained.remove(child);
        if let Some(old) = old {
            self.detach_child(old, child);
        }
        if exiting {
            return;
        }
        if let Some(parent) = parent {
            self.retire_surface(child);
            self.attach_child(parent, child);
            self.roots.remove(&child);
        } else {
            self.roots.insert(child);
        }
        let mut stack = std::mem::take(&mut self.stack);
        stack.push(child);
        while let Some(id) = stack.pop() {
            self.nodes.mark_pending_path(id, true);
            self.pending.entry(id).or_default().style = true;
            if self.nodes[id].contents {
                stack.extend_from_slice(children_of(&self.children, id));
            }
        }
        self.stack = stack;
        for parent in [old, parent].into_iter().flatten() {
            self.parent_placements.remove(parent);
            self.nodes.mark_pending_path(parent, true);
            self.pending.entry(parent).or_default().style = true;
        }
        if crosses_surface || old != parent && self.queries.has_scopes() {
            let mut stack = std::mem::take(&mut self.stack);
            stack.push(child);
            while let Some(id) = stack.pop() {
                if self.queries.refresh(&self.nodes, id)
                    || crosses_surface && self.relative.contains_key(&id)
                {
                    self.invalidate(id, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
                }
                stack.extend_from_slice(children_of(&self.children, id));
            }
            self.stack = stack;
        }
    }

    pub(crate) fn reorder_children(
        &mut self,
        parent: NodeId,
        children: impl IntoIterator<Item = NodeId>,
    ) {
        let nodes = &self.nodes;
        let mut children = children
            .into_iter()
            .filter(|&child| !nodes[child].flags.contains(LayoutFlags::EXITING))
            .peekable();
        if children.peek().is_none() {
            self.children.remove(parent);
        } else if let Some(entry) = self.children.entry(parent) {
            let existing = entry.or_default();
            existing.clear();
            existing.extend(children);
        }
    }

    fn attach_child(&mut self, parent: NodeId, child: NodeId) {
        if let Some(entry) = self.children.entry(parent) {
            entry.or_default().push(child);
        }
    }

    fn detach_child(&mut self, parent: NodeId, child: NodeId) {
        if let Some(children) = self.children.get_mut(parent) {
            children.retain(|id| *id != child);
            if children.is_empty() {
                self.children.remove(parent);
            }
        }
    }

    fn sync_contents(&mut self, styles: &StyleColumns, layers: &LayerStack, scope: &LayoutScope) {
        let mut refresh = std::mem::take(&mut self.contents_refresh);
        refresh.clear();
        for (&id, work) in &self.pending {
            if self.is_exiting(id) || !scope.includes(&self.nodes, layers, id) {
                continue;
            }
            let display = styles.flags[id].display_for_query(self.queries.value(id).display);
            let contents = display == Display::Contents;
            let previous = self.nodes[id].contents;
            let hidden = display == Display::None;
            if work.style {
                self.split.set_sizing_lead(
                    &self.nodes,
                    id,
                    styles.axis_sizing(id, self.queries.value(id))[0]
                        == Some(AxisSizing::SplitLead),
                );
            }
            let entry = &mut self.nodes[id];
            if work.style
                && (contents != previous || hidden != entry.flags.contains(LayoutFlags::HIDDEN))
            {
                let before = self.split.contribution(id, entry);
                entry.contents = contents;
                entry.flags.set(LayoutFlags::HIDDEN, hidden);
                if contents != previous {
                    if contents {
                        entry.measured = taffy::Layout::new();
                        self.reveal_natural_boxes.remove(id);
                    } else {
                        refresh.insert(id);
                    }
                }
                let parent = entry.parent;
                let next = self.split.contribution(id, entry);
                self.split.update_parents(&self.nodes, parent, before, next);
            }
            if contents || previous {
                let mut parent = id;
                while let Some(next) = self.nodes[parent].parent {
                    parent = next;
                    if styles.flags[parent].display() != Display::Contents {
                        break;
                    }
                }
                refresh.insert(parent);
            } else if !self.flattened.is_empty() && self.flattened.contains_key(id) {
                refresh.insert(id);
            }
        }
        for parent in refresh.drain() {
            let children = children_of(&self.children, parent);
            if !children
                .iter()
                .any(|&child| styles.flags[child].display() == Display::Contents)
            {
                self.flattened.remove(parent);
                continue;
            }
            let Some(entry) = self.flattened.entry(parent) else {
                continue;
            };
            let flattened = entry.or_default();
            flattened.clear();
            flattened.extend(flattened_children(&self.children, styles, parent));
        }
        self.contents_refresh = refresh;
    }

    fn sync<TextUnits>(&mut self, args: LayoutSyncArgs<'_, TextUnits>) -> bool
    where
        TextUnits: Fn(NodeId) -> UnitFlags,
    {
        let LayoutSyncArgs {
            styles,
            layers,
            lexical,
            text_units,
            viewport,
            scope,
            previous,
            direction_changed,
            root_direction,
        } = args;
        let mut changed_units = UnitFlags::all();
        if let Some(last) = previous {
            changed_units.set(
                UnitFlags::VIEWPORT | UnitFlags::TEXT_VIEWPORT,
                last.size != viewport.size,
            );
            changed_units.set(UnitFlags::SAFE_AREA, last.safe_area != viewport.safe_area);
            let font_changed = last.root_font_size != viewport.root_font_size;
            changed_units.set(UnitFlags::ROOT_FONT | UnitFlags::TEXT_REM, font_changed);
        }
        if !changed_units.is_empty() {
            for (&node, &units) in &self.relative {
                let changed = units & changed_units;
                if !changed.is_empty() && scope.includes(&self.nodes, layers, node) {
                    self.pending.entry(node).or_default().style |=
                        !(changed - (UnitFlags::TEXT_REM | UnitFlags::TEXT_VIEWPORT)).is_empty();
                }
            }
        }
        self.sync_contents(styles, layers, scope);
        let resolved = &mut self.styles;
        let nodes = &mut self.nodes;
        let stack = &mut self.stack;
        stack.clear();
        let pending = &mut self.pending;
        stack.extend(pending.iter().filter_map(|(&node, work)| {
            (work.style && scope.includes(nodes, layers, node)).then_some(node)
        }));
        self.root_direction = root_direction;
        if direction_changed {
            stack.extend(
                self.roots
                    .iter()
                    .copied()
                    .filter(|&node| scope.includes(nodes, layers, node)),
            );
        }
        while let Some(node) = stack.pop() {
            if nodes[node].flags.contains(LayoutFlags::EXITING) {
                continue;
            }
            let previous = nodes[node].direction;
            let inherited =
                std::iter::successors(lexical.0.get(node).and_then(|link| link.parent), |&id| {
                    lexical.0.get(id).and_then(|link| link.parent)
                })
                .find_map(|id| {
                    let authored = styles.layout[id].direction;
                    (authored != LayoutDirection::Inherit).then(|| authored.resolve(root_direction))
                });
            let direction = styles.layout[node]
                .direction
                .resolve(inherited.unwrap_or(root_direction));
            if previous != Some(direction) {
                nodes[node].direction = Some(direction);
                nodes[node].queue_post(node, &mut self.changed);
                pending.entry(node).or_default().style = true;
                // Pending style roots already resolve from authored ancestors,
                // independently of the order in which the stack is drained.
                stack.extend(
                    children_of(lexical.1, node)
                        .iter()
                        .copied()
                        .filter(|&child| {
                            styles.layout[child].direction == LayoutDirection::Inherit
                                && !pending.get(&child).is_some_and(|work| work.style)
                                && scope.includes(nodes, layers, child)
                        }),
                );
            }
        }
        if styles.has_topology_or_axis_sizing() || !self.parent_placements.is_empty() {
            stack.extend(pending.iter().filter_map(|(&node, work)| {
                (work.style && scope.includes(nodes, layers, node)).then_some(node)
            }));
            for node in stack.drain(..) {
                let effective = solve::solver_children(&self.children, &self.flattened, node);
                if effective.is_empty()
                    || nodes[node].contents
                    || nodes[node].flags.contains(LayoutFlags::EXITING)
                {
                    continue;
                }
                let placement = styles.parent_placement(
                    node,
                    nodes[node].direction.unwrap_or(root_direction),
                    self.queries.value(node),
                );
                if self.parent_placements.get(node) != Some(&placement) {
                    let old = self.parent_placements.insert(node, placement);
                    for &child in effective {
                        if styles.flags[child].display() != Display::None
                            && (placement.is_cell()
                                || old.is_some_and(ParentPlacement::is_cell)
                                || styles.axis_sizing(child, self.queries.value(child))
                                    != [None; 2])
                        {
                            pending.entry(child).or_default().style = true;
                        }
                    }
                }
            }
        }
        let solve_roots = &mut self.solve_roots;
        solve_roots.clear();
        let resize = changed_units.contains(UnitFlags::VIEWPORT);
        let mut projections = [None::<Projection>; 128];
        let bulk = pending.len() >= 16;
        #[cfg(any(test, feature = "test-support"))]
        let bulk = bulk && !self.caches.reference_flex;
        for (&node, work) in &*pending {
            if !scope.includes(nodes, layers, node) {
                continue;
            }
            let mut units = if work.style {
                let parent = std::iter::successors(nodes[node].parent, |&id| nodes[id].parent)
                    .find(|&id| !nodes[id].contents)
                    .map(|id| {
                        styles.parent_placement(
                            id,
                            nodes[id].direction.unwrap_or(root_direction),
                            self.queries.value(id),
                        )
                    })
                    .or_else(|| {
                        layers.overlay_panel(node).map(|panel| ParentPlacement {
                            topology: Some(ContainerTopology::Stack),
                            direction: nodes[panel].direction.unwrap_or(root_direction),
                            ..ParentPlacement::default()
                        })
                    })
                    .unwrap_or_default();
                let entry = &mut nodes[node];
                let direction = entry.direction.unwrap_or(root_direction);
                let reset_auto_gutters = entry.flags.contains(LayoutFlags::RESET_AUTO_GUTTERS);
                entry.flags.remove(LayoutFlags::RESET_AUTO_GUTTERS);
                let active_gutters = if reset_auto_gutters {
                    [false; 2]
                } else {
                    gutters(entry.measured)
                };
                let had_style = entry.style != Default::default();
                let bucket = (bulk
                    && !had_style
                    && !entry.contents
                    && !self.root_sizing.contains_key(node)
                    && !self.queries.has_value(node)
                    && !styles.control_widths.contains_key(node)
                    && styles.calc_lengths(node).is_none()
                    && styles.grid_style(node).is_none()
                    && active_gutters == [false; 2])
                    .then(|| styles.layout_bucket(node) % projections.len());
                let cached = bucket.and_then(|i| projections[i]).filter(|p| {
                    p.direction == direction
                        && p.parent == parent
                        && styles.same_layout_columns(node, p.source)
                });
                let (id, changed, units) = if let Some(p) = cached {
                    resolved.retain_interned(p.style);
                    #[cfg(any(test, feature = "test-support"))]
                    {
                        self.caches.style_reuses += 1;
                    }
                    (p.style, true, p.units)
                } else {
                    let (mut style, mut units, shared_tracks) = styles.to_taffy(
                        (node, resolved.style(entry.style)),
                        direction,
                        viewport,
                        active_gutters,
                        parent,
                        self.queries.value(node),
                    );
                    resolved.sync_calc_view(node, styles.calc_lengths(node).is_some(), viewport);
                    if !entry.contents
                        && let Some(&sizing) = self.root_sizing.get(node)
                    {
                        units |= sizing.apply(
                            &mut style,
                            viewport,
                            entry.parent.is_some(),
                            |handle, basis| resolved.calc(&styles.calcs, handle, basis),
                        );
                    }
                    let style = SolverStyle::from_layout(style, shared_tracks);

                    let (id, changed) = resolved.sync(
                        node,
                        entry.style,
                        style,
                        entry.flags.contains(LayoutFlags::STYLE_EDITED),
                    );
                    if let Some(i) = bucket {
                        projections[i] = Some(Projection {
                            source: node,
                            direction,
                            parent,
                            style: id,
                            units,
                        });
                    }
                    (id, changed, units)
                };
                entry.sync_dependencies(resolved.style(id));
                entry.style = id;
                resolved.sync_split_lead(node, id, self.split.is_lead(node), changed);
                if had_style && changed {
                    entry.flags.insert(LayoutFlags::STYLE_EDITED);
                }
                if entry.contents || styles.reveal(node) == [None; 2] {
                    resolved.remove_reveal(node);
                }
                self.caches.contained.remove(node);
                units
            } else {
                self.relative.get(&node).copied().unwrap_or_default()
            };
            units.remove(UnitFlags::TEXT_REM | UnitFlags::TEXT_VIEWPORT);
            units |= text_units(node);
            if units.is_empty() {
                self.relative.remove(&node);
            } else {
                self.relative.insert(node, units);
            }
            nodes[node].queue_post(node, &mut self.changed);
        }
        let reveal_nodes = styles.reveal_widths.keys().chain(
            styles
                .reveal_heights
                .keys()
                .filter(|&id| !styles.reveal_widths.contains_key(id)),
        );
        for id in reveal_nodes {
            if nodes[id].contents
                || nodes[id].flags.contains(LayoutFlags::EXITING)
                || !scope.includes(nodes, layers, id)
            {
                continue;
            }
            let parent_axis =
                std::iter::successors(nodes[id].parent, |&parent| nodes[parent].parent)
                    .find(|&parent| !nodes[parent].contents)
                    .filter(|&parent| styles.flags[parent].display() == Display::Flex)
                    .map(|parent| {
                        styles
                            .flex_axis(parent, self.queries.value(parent))
                            .is_row()
                    });
            let start = self
                .reveal_start_extents
                .get(id)
                .copied()
                .unwrap_or_default();
            if resolved.sync_reveal(id, nodes[id].style, styles.reveal(id), start, parent_axis) {
                self.measured_text_envelopes.remove(&id);
                self.caches.clear(id, &mut nodes[id]);
            }
        }
        for (&node, work) in &*pending {
            if !scope.includes(nodes, layers, node) || work.stable_measure && !work.style {
                continue;
            }
            let mut next = Some(node);
            let positioned = layers.len() != 0
                && layers.is_positioned(
                    std::iter::successors(Some(node), |&id| nodes[id].parent)
                        .last()
                        .unwrap_or(node),
                );
            while let Some(node) = next {
                let depends = !resize
                    && self.caches.contained.contains_key(node)
                    && nodes.baseline_dependency(node);
                let entry = &mut nodes[node];
                self.measured_text_envelopes.remove(&node);
                self.caches.clear(node, entry);
                next = entry.parent;
                if !resize
                    && (next.is_none()
                        || !positioned
                            && self.caches.contained.contains_key(node)
                            && !self.split.contains(node)
                            && (!depends || resolved.style(entry.style).contain == Contain::LAYOUT)
                            && !pending.get(&node).is_some_and(|work| work.style)
                            && entry.measured.size != SolverSize::ZERO)
                {
                    solve_roots.insert(node);
                    break;
                }
                // A pending parent belongs to the same layout surface and
                // will clear its own path, independent of iteration order.
                // Stable probes, however, do not propagate invalidation.
                if next.is_some_and(|parent| {
                    pending
                        .get(&parent)
                        .is_some_and(|work| work.style || !work.stable_measure)
                }) {
                    break;
                }
            }
        }
        // Multiple edits can schedule both a boundary and an enclosing solve. Make
        // the enclosing walk descend to the local invalidation through cached parents.
        for &local in &*solve_roots {
            if !has_enclosing_solve(nodes, local, solve_roots) {
                continue;
            }
            let mut parent = nodes[local].parent;
            while let Some(id) = parent.filter(|id| !solve_roots.contains(id)) {
                let entry = &mut nodes[id];
                self.measured_text_envelopes.remove(&id);
                self.caches.clear(id, entry);
                parent = entry.parent;
            }
        }
        resize
    }
}

#[cfg(any(test, feature = "test-support"))]
struct CleanLayout<'a> {
    tree: &'a mut UiTree,
    layout: LayoutState,
    spatial: SpatialCache,
    projections: SparseSecondaryMap<NodeId, LayerProjection>,
    placements: Vec<(NodeId, PlacementStatus)>,
}

#[cfg(any(test, feature = "test-support"))]
impl Drop for CleanLayout<'_> {
    fn drop(&mut self) {
        self.tree.layout = std::mem::take(&mut self.layout);
        self.tree.spatial = std::mem::take(&mut self.spatial);
        self.tree.layer_projections = std::mem::take(&mut self.projections);
        for (root, status) in self.placements.drain(..) {
            self.tree.write_placement_status(root, status);
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
fn publish_clean_bounds(tree: &mut UiTree) {
    for node in tree.layout.changed.drain(..) {
        let entry = &mut tree.layout.nodes[node];
        entry.post = PostState::Clean;
        if !entry.flags.contains(LayoutFlags::EXITING) {
            tree.links[node].note(crate::tree::NodeCapabilities::LAID_OUT);
            tree.spatial.write(node, layout_rect(entry.measured));
        }
    }
}

impl UiTree {
    pub(crate) fn sync_root_direction(&mut self, direction: Direction) {
        self.layout.root_direction = direction;
        let mut stack = std::mem::take(&mut self.layout.stack);
        stack.extend(
            self.layout
                .root_ids()
                .filter(|&id| self.styles.layout[id].direction == LayoutDirection::Inherit),
        );
        while let Some(id) = stack.pop() {
            if self.layout.is_exiting(id) {
                continue;
            }
            if let Some(entry) = self.layout.nodes.get_mut(id) {
                entry.direction = None;
            }
            for &child in self.children(id) {
                if self.styles.layout[child].direction == LayoutDirection::Inherit {
                    stack.push(child);
                }
            }
        }
        self.layout.stack = stack;
    }

    pub(crate) fn invalidate_authored_direction(&mut self, root: NodeId) {
        let authored = self.styles.layout[root].direction;
        let Some(node) = self.layout.nodes.get_mut(root) else {
            return;
        };
        if std::mem::replace(&mut node.authored_direction, authored) == authored {
            return;
        }
        self.invalidate_inheriting_direction_descendants(root);
    }

    pub(crate) fn invalidate_inheriting_direction_descendants(&mut self, root: NodeId) {
        let mut stack = std::mem::take(&mut self.layout.stack);
        stack.extend_from_slice(self.children(root));
        while let Some(child) = stack.pop() {
            if self.styles.layout[child].direction == LayoutDirection::Inherit
                && !self.layout.is_exiting(child)
            {
                self.layout
                    .invalidate(child, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
                self.layout.dirty_surface(child, &self.layers);
                stack.extend_from_slice(self.children(child));
            }
        }
        self.layout.stack = stack;
    }

    /// Sets or removes the split scope established by this node's content box.
    pub fn set_split_scope(
        &mut self,
        id: NodeId,
        config: Option<SplitScopeConfig>,
    ) -> Result<(), crate::TreeError> {
        self.kind(id).ok_or(crate::TreeError::MissingNode)?;
        if self.layout.split.set_scope(id, config) {
            self.mark_dirty(id, DirtyFlags::LAYOUT);
        }
        Ok(())
    }

    /// Selects whether this node takes its width from the nearest effective split scope.
    pub fn set_split_lead(&mut self, id: NodeId, enabled: bool) -> Result<(), crate::TreeError> {
        self.kind(id).ok_or(crate::TreeError::MissingNode)?;
        if self.layout.split.set_lead(&self.layout.nodes, id, enabled) {
            self.mark_dirty(id, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
        }
        Ok(())
    }

    pub(crate) fn layout_split_flags(&self, id: NodeId) -> LayoutNodeFlags {
        self.layout
            .nodes
            .get(id)
            .map_or_else(LayoutNodeFlags::empty, |entry| {
                self.layout.split.flags(id, entry)
            })
    }

    /// Freezes the layout mirror at the last published geometry for this exiting node.
    /// Call during the lifecycle's parent-first snapshot traversal.
    pub(crate) fn exclude_exiting_snapshot_from_layout(&mut self, id: NodeId) {
        if let Some(parent) = self.layout.exclude_from_layout(id) {
            self.mark_dirty(parent, DirtyFlags::LAYOUT);
        }
    }

    pub(crate) fn restore_exiting_snapshot_to_layout(&mut self, id: NodeId) {
        if let Some(parent) = self.layout.restore_exiting(id) {
            if self.layout.queries.refresh(&self.layout.nodes, id) {
                self.mark_dirty(id, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
            }
            if parent != id {
                self.sync_layout_child_order(parent);
            }
            self.mark_dirty(id, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
            if parent != id {
                self.mark_dirty(parent, DirtyFlags::LAYOUT);
            }
        }
    }

    fn presented_layout(&self, id: NodeId) -> &SurfaceLayout {
        let state = &self.layout;
        if state.surfaces.is_empty() {
            return &state.default_surface;
        }
        state.surface(Some(self.layout_surface_root(id)))
    }

    pub(crate) fn layout_surface_root(&self, id: NodeId) -> NodeId {
        layout_surface_of(&self.layout.nodes, &self.layers, id)
    }

    /// Returns the resolved maximum border-box extent along `[width, height]`, when bounded.
    pub fn resolved_max_size(&self, id: NodeId) -> [Option<f32>; 2] {
        let Some(node) = self.layout.nodes.get(id) else {
            return [None; 2];
        };
        let style = self
            .layout
            .styles
            .popup_style(id)
            .unwrap_or_else(|| self.layout.styles.style(node.style));
        let parent_content = self
            .layout
            .parent(id)
            .and_then(|parent| self.content_bounds(parent))
            .map(|rect| [Some(rect.width), Some(rect.height)])
            .unwrap_or([None; 2]);
        let calc = |handle, basis| self.layout.styles.calc(&self.styles.calcs, handle, basis);
        let max = style.max_size();
        [
            max.width
                .maybe_resolve(parent_content[0], calc)
                .filter(|v| v.is_finite()),
            max.height
                .maybe_resolve(parent_content[1], calc)
                .filter(|v| v.is_finite()),
        ]
    }

    /// Last layout metrics of the surface presenting this node.
    pub fn layout_view(&self, id: NodeId) -> Option<ViewportMetrics> {
        self.presented_layout(id).viewport
    }

    pub(crate) fn layout_font_size(&self, id: NodeId) -> f32 {
        self.layout_view(id)
            .map_or(DEFAULT_ROOT_FONT_SIZE, |v| v.root_font_size)
    }

    pub(crate) fn has_layout_children(&self, id: NodeId) -> bool {
        self.layout.children.contains_key(id)
    }

    pub(crate) fn screen_snap(&self, id: NodeId) -> Option<(f32, [f32; 2])> {
        self.presented_layout(id).snap
    }

    /// Sets the physical pixel grid for caller-managed screen bounds, before extraction and input.
    /// The origin is measured in physical pixels. Use the same density for extraction and rendering.
    /// A subsequent layout pass replaces this grid.
    /// Returns false for a missing surface or an invalid density or origin.
    pub fn set_screen_pixel_grid(&mut self, surface: NodeId, scale: f32, origin: [f32; 2]) -> bool {
        if self.kind(surface).is_none()
            || !scale.is_finite()
            || scale <= 0.0
            || !origin.into_iter().all(f32::is_finite)
        {
            return false;
        }
        let scope = LayoutScope {
            surface: Some(surface),
            all_roots: false,
        };
        self.set_layout_mapping(
            &scope,
            Some((scale, origin)),
            self.surface_mapping(surface),
            layout_scale(scale),
        );
        self.mark_dirty(surface, DirtyFlags::PAINT | DirtyFlags::HIT);
        true
    }

    /// Returns the mapping last laid out for this surface, if it was mapped explicitly.
    pub fn surface_mapping(&self, id: NodeId) -> Option<SurfaceMapping> {
        self.presented_layout(id).mapping
    }

    /// Reports visual changes since this surface was last extracted.
    pub fn has_dirty_surface_visuals(&self, root: NodeId) -> bool {
        self.layout
            .surfaces
            .get(root)
            .map_or(self.dirty_visuals, |surface| surface.dirty_visuals)
    }

    /// Marks this surface's draw list current without clearing sibling surfaces' changes.
    pub fn clear_surface_visuals(&mut self, root: NodeId) {
        if let Some(surface) = self.layout.surfaces.get_mut(root) {
            surface.dirty_visuals = false;
        }
    }

    /// Sets the layout constraints for this node when it acts as a root or an intrinsic row.
    pub fn set_root_sizing(
        &mut self,
        id: NodeId,
        sizing: RootSizing,
    ) -> Result<(), crate::TreeError> {
        self.kind(id).ok_or(crate::TreeError::MissingNode)?;
        if crate::tree::update_sparse(&mut self.layout.root_sizing, id, Some(sizing)) {
            self.mark_dirty(id, DirtyFlags::STYLE | DirtyFlags::LAYOUT);
        }
        Ok(())
    }

    pub(crate) fn text_raster_scale(&self, id: NodeId) -> Option<f32> {
        self.presented_layout(id)
            .text_input
            .map(|(_, scale, _)| scale)
    }

    pub(crate) fn text_layout_inputs(&self, id: NodeId) -> (Rect, ResolvedTextStyle<'_>) {
        self.text_layout_inputs_at(
            id,
            self.bounds(id).unwrap_or_default(),
            self.layout_font_size(id),
        )
    }

    pub(crate) fn text_layout_inputs_at(
        &self,
        id: NodeId,
        outer: Rect,
        font_size: f32,
    ) -> (Rect, ResolvedTextStyle<'_>) {
        let bounds = self.text_content_bounds_in(id, outer);
        let style = TextStyle::defaulted(self.text_style(id)).resolve(
            self.layout.direction(id),
            self.root_locale.as_ref(),
            font_size,
        );
        let mut viewport = self
            .layout_view(id)
            .unwrap_or_else(|| ViewportMetrics::new([0.0; 2]));
        viewport.root_font_size = font_size;
        let style = self
            .theme_scopes
            .resolve_text_style(id, &self.links, viewport, style);
        let style = self.kinds.resolve_text_leaf(id, style);
        let style = self.resolve_text_paint(id, style);
        (bounds, style)
    }

    pub(crate) fn text_content_bounds_in(&self, id: NodeId, outer: Rect) -> Rect {
        let outer = self
            .layout
            .reveal_natural_boxes
            .get(id)
            .map_or(outer, |natural| {
                Rect::new(outer.x, outer.y, natural.size.width, natural.size.height)
            });
        self.content_in_box(id, outer)
    }

    pub(crate) fn measured_text_envelope(
        &self,
        root: NodeId,
        id: NodeId,
        width: f32,
        scale: f32,
        fonts: FontScope,
    ) -> Option<MeasuredTextEnvelope> {
        let (measured_fonts, raster, _) = self.layout.surface(Some(root)).text_input?;
        if measured_fonts != fonts || raster.to_bits() != scale.to_bits() {
            return None;
        }
        self.layout
            .measured_text_envelopes
            .get(&id)?
            .at_width(width)
    }

    /// Content box in layout coordinates before visual transforms and scrolling.
    pub fn content_bounds(&self, id: NodeId) -> Option<Rect> {
        self.content_bounds_in(id, self.bounds(id)?)
    }

    pub(crate) fn content_bounds_in(&self, id: NodeId, outer: Rect) -> Option<Rect> {
        let entry = self.layout.nodes.get(id)?;
        if entry.contents {
            return None;
        }
        let layout = entry.measured;
        Some(inset_rect(
            outer,
            Edges::from_solver(layout.padding) + self.viewport_insets(id),
        ))
    }

    /// Content box relative to the node's own outer layout box, independent of translation.
    pub(crate) fn local_content_bounds(&self, id: NodeId) -> Option<Rect> {
        let entry = self.layout.nodes.get(id)?;
        if entry.contents {
            return None;
        }
        let outer = self.bounds(id)?;
        let (width, height) = self
            .layout
            .reveal_natural_boxes
            .get(id)
            .map_or((outer.width, outer.height), |natural| {
                (natural.size.width, natural.size.height)
            });
        let layout = entry.measured;
        Some(inset_rect(
            Rect::new(0.0, 0.0, width, height),
            Edges::from_solver(layout.padding) + self.viewport_insets(id),
        ))
    }

    pub(crate) fn text_content_clip(
        &self,
        id: NodeId,
        outer: Rect,
        axes: [bool; 2],
    ) -> Option<fret_render::ClipBox> {
        let layout = self.layout.nodes.get(id)?.measured;
        let content = Edges::from_solver(layout.padding) + self.viewport_insets(id);
        let border = self
            .styles
            .painted_border(id, self.layout.direction(id))
            .sanitized();
        let insets = [content.left, content.right, content.top, content.bottom];
        let edges = fret_render::BorderWidths(std::array::from_fn(|i| insets[i].max(border.0[i])));
        (edges != border)
            .then(|| fret_render::ClipBox::padding_box(outer, Default::default(), edges, axes))
    }

    pub(crate) fn content_in_box(&self, id: NodeId, outer: Rect) -> Rect {
        let padding = self
            .layout
            .nodes
            .get(id)
            .map_or_else(Edges::default, |node| {
                Edges::from_solver(node.measured.padding)
            });
        inset_rect(outer, padding + self.viewport_insets(id))
    }

    pub(crate) fn resolved_padding_insets(&self, id: NodeId) -> Edges<f32> {
        if let Some(entry) = self.layout.nodes.get(id)
            && self.layout_view(id).is_some()
        {
            return Edges::from_solver(entry.measured.padding);
        }
        let Some(&insets) = self.styles.padding(id) else {
            return Edges::zero();
        };
        let direction = self.layout.direction(id);
        let order = self
            .styles
            .inline_edge_precedence(id)
            .map_or_else(InlineEdgePrecedence::default, |orders| orders[0]);
        let bounds = self.bounds(id).unwrap_or_default();
        let resolve = |length: Length, axis: f32| match length {
            Length::Px(px) if px.is_finite() => px.max(0.0),
            Length::Percent(pct) if pct.is_finite() && axis.is_finite() => {
                (axis * pct * 0.01).max(0.0)
            }
            _ => 0.0,
        };
        let physical = insets.physical(direction, order);
        Edges {
            left: resolve(physical.left, bounds.width),
            right: resolve(physical.right, bounds.width),
            top: resolve(physical.top, bounds.height),
            bottom: resolve(physical.bottom, bounds.height),
        }
    }

    /// Margin, border, padding, and content boxes in surface coordinates.
    pub fn box_model(&self, id: NodeId) -> Option<BoxModel> {
        let boxes = self.layout_box_model(id)?.rects();
        let world = self.node_to_surface(id)?;
        let [margin, border, padding, content] = boxes.map(|rect| world.bounds(rect));
        Some(BoxModel {
            margin: margin?,
            border: border?,
            padding: padding?,
            content: content?,
        })
    }

    /// The box model in untransformed layout coordinates.
    pub fn layout_box_model(&self, id: NodeId) -> Option<BoxModel> {
        let state = &self.layout;
        let entry = state.nodes.get(id)?;
        if entry.contents {
            return None;
        }
        let layout = entry.measured;
        let border = self.bounds(id)?;
        let padding = inset_rect(border, self.viewport_insets(id));
        Some(BoxModel {
            margin: inset_rect(border, Edges::from_solver(layout.margin.map(|v| -v))),
            border,
            padding,
            content: inset_rect(padding, Edges::from_solver(layout.padding)),
        })
    }
}

type MeasureLeaf<'a> = dyn FnMut(
        NodeId,
        &NodeKind,
        ResolvedTextStyle<'_>,
        Size<Option<f32>>,
        Size<AvailableSpace>,
    ) -> Size<f32>
    + 'a;

/// Options for an incremental layout pass in logical pixels.
pub struct LayoutPass<'a> {
    metrics: ViewportMetrics,
    direction: Option<Direction>,
    text: Option<(&'a mut TextLayoutCache, f32)>,
    snap: LayoutSnap,
    overflow_scale: LayoutOverflowScale,
    mapping: Option<SurfaceMapping>,
    root: Option<(NodeId, RootSizing)>,
    measure: Option<&'a mut MeasureLeaf<'a>>,
}

enum LayoutSnap {
    TextScale,
    Surface(Option<f32>),
}

#[derive(Clone, Copy)]
enum LayoutOverflowScale {
    TextScale,
    Explicit(f32),
}

impl std::fmt::Debug for LayoutPass<'_> {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("LayoutPass")
            .field("metrics", &self.metrics)
            .field("root", &self.root)
            .field("scale", &self.text.as_ref().map(|(_, scale)| scale))
            .finish_non_exhaustive()
    }
}

impl<'a> LayoutPass<'a> {
    /// Begins a layout pass using the supplied viewport metrics.
    pub fn new(metrics: ViewportMetrics) -> Self {
        Self {
            metrics,
            direction: None,
            text: None,
            snap: LayoutSnap::TextScale,
            overflow_scale: LayoutOverflowScale::TextScale,
            mapping: None,
            root: None,
            measure: None,
        }
    }

    /// Uses the caller's text cache and physical pixels per logical pixel for text measurement.
    #[must_use]
    pub fn with_text(mut self, cache: &'a mut TextLayoutCache, scale: f32) -> Self {
        self.text = Some((cache, scale));
        self
    }

    /// Match the surface's geometric pixel snapping independently of the text raster scale.
    /// Without a surface, layout assumes a screen overlay with the scale passed to `with_text`.
    ///
    /// Scroll overflow normalization uses the surface's density:
    /// - [`UiSurface::ScreenOverlay`] and [`UiSurface::Offscreen`] use their `scale_factor`
    ///   (while keeping geometric pixel snapping disabled for offscreen surfaces).
    /// - [`UiSurface::WorldSpace3D`] uses `1.0` logical unit density because perspective
    ///   projection has no uniform screen pixel grid.
    #[must_use]
    pub fn for_surface(mut self, surface: UiSurface) -> Self {
        self.mapping = None;
        match surface {
            UiSurface::ScreenOverlay { scale_factor, .. } => {
                self.snap = LayoutSnap::Surface(Some(scale_factor));
                self.overflow_scale = LayoutOverflowScale::Explicit(scale_factor);
            }
            UiSurface::Offscreen { scale_factor, .. } => {
                self.snap = LayoutSnap::Surface(None);
                self.overflow_scale = LayoutOverflowScale::Explicit(scale_factor);
            }
            UiSurface::WorldSpace3D { .. } => {
                self.snap = LayoutSnap::Surface(None);
                self.overflow_scale = LayoutOverflowScale::Explicit(1.0);
            }
        }
        self
    }

    /// Connects geometry to the same mapping used by the renderer and input adapter.
    #[must_use]
    pub fn with_mapping(mut self, mapping: SurfaceMapping) -> Self {
        self.snap = LayoutSnap::Surface(Some(mapping.scale()));
        self.overflow_scale = LayoutOverflowScale::Explicit(mapping.scale());
        self.metrics = ViewportMetrics {
            root_font_size: self.metrics.root_font_size,
            ..mapping.into()
        };
        self.mapping = Some(mapping);
        self
    }

    /// Overrides the inherited writing direction for this presenting surface.
    #[must_use]
    pub fn with_direction(mut self, direction: Direction) -> Self {
        self.direction = Some(direction);
        self
    }

    /// Solves the presenting surface and overlays, applying `sizing` to the selected node.
    #[must_use]
    pub fn for_root(mut self, root: NodeId, sizing: RootSizing) -> Self {
        self.root = Some((root, sizing));
        self
    }

    /// Measures leaves not handled by native text layout. Mark the leaf with
    /// [`DirtyFlags::LAYOUT`] when external measurement inputs change.
    #[must_use]
    pub fn with_measure(mut self, measure: &'a mut MeasureLeaf<'a>) -> Self {
        self.measure = Some(measure);
        self
    }

    fn pixel_snap(&self) -> Option<(f32, [f32; 2])> {
        let clip_scale = match self.snap {
            LayoutSnap::TextScale => Some(self.text.as_ref().map_or(1.0, |(_, scale)| *scale)),
            LayoutSnap::Surface(scale) => scale,
        };
        clip_scale.map(|scale| {
            (
                layout_scale(scale),
                self.mapping
                    .map_or([0.0; 2], |mapping| mapping.physical_point([0.0; 2])),
            )
        })
    }

    fn overflow_scale(&self) -> f32 {
        let scale = match self.overflow_scale {
            LayoutOverflowScale::TextScale => self.text.as_ref().map_or(1.0, |(_, scale)| *scale),
            LayoutOverflowScale::Explicit(scale) => scale,
        };
        layout_scale(scale)
    }
}

fn layout_scale(scale: f32) -> f32 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

impl UiTree {
    /// Interpolates a reveal from a visible logical-pixel extent to the natural extent.
    /// Axis 0 is width and axis 1 is height. `None` restores the zero origin.
    pub fn set_reveal_start_extent(&mut self, node: NodeId, axis: usize, extent: Option<f32>) {
        if axis >= 2 || self.kind(node).is_none() {
            return;
        }
        let mut start = self
            .layout
            .reveal_start_extents
            .get(node)
            .copied()
            .unwrap_or_default();
        let extent = extent.filter(|value| value.is_finite() && *value >= 0.0);
        if start[axis] == extent {
            return;
        }
        start[axis] = extent;
        if start == [None; 2] {
            self.clear_reveal_start_extents(node);
        } else {
            self.layout.reveal_start_extents.insert(node, start);
            self.mark_dirty(node, DirtyFlags::LAYOUT);
        }
    }

    pub(crate) fn clear_provisional_layout_nodes(&mut self) {
        if self.layout.provisional_layout_nodes.is_empty() {
            return;
        }
        let mut nodes = std::mem::take(&mut self.layout.provisional_layout_nodes);
        for id in nodes.drain(..) {
            if let Some(entry) = self.layout.nodes.get_mut(id) {
                entry.flags.remove(LayoutFlags::PROVISIONAL_LAYOUT);
            }
        }
        nodes.shrink_to(WARM_SCRATCH_CAPACITY);
        self.layout.provisional_layout_nodes = nodes;
    }

    /// Returns the last measured natural extent along `axis` (0 = width, 1 = height)
    /// recorded during an active reveal pass.
    pub fn reveal_natural_extent(&self, node: NodeId, axis: usize) -> Option<f32> {
        let natural = self.layout.reveal_natural_boxes.get(node)?;
        let extent = match axis {
            0 => natural.size.width,
            1 => natural.size.height,
            _ => return None,
        };
        (extent.is_finite() && extent > 0.0).then_some(extent)
    }

    pub(crate) fn clear_reveal_start_extents(&mut self, node: NodeId) {
        if !self.layout.reveal_start_extents.is_empty()
            && self.layout.reveal_start_extents.remove(node).is_some()
        {
            self.mark_dirty(node, DirtyFlags::LAYOUT);
        }
    }

    /// Reports whether this pass would update the surface's layout or coordinate mapping.
    /// Includes floating refreshes that can change measurement or retire a presentation.
    /// This does not track editor reveal or application-owned virtual rows.
    pub fn needs_layout(&self, pass: &LayoutPass<'_>) -> bool {
        let layout = &self.layout;
        let scope = LayoutScope::new(self, pass.root.map(|(root, _)| root));
        if let Some((root, sizing)) = pass.root {
            if self.kind(root).is_none() || layout.is_exiting(root) {
                return false;
            }
            if layout.root_sizing.get(root) != Some(&sizing) {
                return true;
            }
        }
        let snap = pass.pixel_snap();
        let overflow_scale = Some(pass.overflow_scale());
        let text_input = pass.text.as_ref().map(|(cache, scale)| {
            (
                cache.font_scope(),
                layout_scale(pass.mapping.map_or(*scale, SurfaceMapping::scale)),
                snap.map(|(scale, _)| scale),
            )
        });
        let viewport = Some(pass.metrics.normalized());
        let direction = pass.direction.unwrap_or(self.root_direction);
        let differs = |previous: &SurfaceLayout| {
            previous.viewport != viewport
                || previous.direction_override != pass.direction
                || previous.direction != direction
                || (
                    previous.snap,
                    previous.overflow_scale,
                    previous.mapping,
                    previous.text_input,
                ) != (snap, overflow_scale, pass.mapping, text_input)
        };
        differs(layout.surface(scope.surface))
            || scope.all_roots && layout.surfaces.iter().any(|(_, surface)| differs(surface))
            || layout.has_pending(&scope, &self.layers)
            || self.needs_placement_layout(&scope)
            || self
                .has_pending_shared_arrivals(|id| scope.includes(&layout.nodes, &self.layers, id))
    }

    fn needs_placement_layout(&self, scope: &LayoutScope) -> bool {
        let layout = &self.layout;
        if !scope.all_roots {
            return layout.has_placement_work(scope, true);
        }
        if layout.placement_work.values().any(|work| work.remeasure) {
            return true;
        }
        if !layout.has_placement_work(scope, false) {
            return false;
        }
        self.layer_placement_dependencies(true)
            .any(|(root, dependencies)| {
                let surface = self.layout_surface_root(root);
                if !layout
                    .placement_work
                    .get(&surface)
                    .is_some_and(|work| work.refresh)
                {
                    return false;
                }
                // A dependent can only confirm reuse after its upstream projections settle.
                self.layer_reference_visibility(root)
                    == crate::behaviors::ReferenceVisibilityPolicy::Retire
                    || !self.retain_detached_placement(root)
                        && (dependencies
                            .nodes()
                            .any(|node| self.layers.is_positioned(self.routed_root(node)))
                            || reusable_overlay_plan(
                                self.layer_geometry(root),
                                self.placement_measurement(root),
                            )
                            .is_none())
            })
    }

    /// Enables or resets per-root counts of calls into the layout solver.
    /// Tracking allocates storage only while enabled. Pass `false` to discard the counts.
    pub fn track_layout_solves(&mut self, enabled: bool) {
        if enabled {
            self.layout
                .solve_counts
                .get_or_insert_with(FxHashMap::default)
                .clear();
        } else {
            self.layout.solve_counts = None;
        }
    }

    /// Number of solves of this root since tracking was enabled or reset.
    pub fn layout_root_solve_count(&self, root: NodeId) -> usize {
        self.layout
            .solve_counts
            .as_ref()
            .and_then(|counts| counts.get(&root).copied())
            .unwrap_or(0)
    }

    /// Total number of solves since tracking was enabled or reset.
    pub fn layout_solve_count(&self) -> usize {
        self.layout
            .solve_counts
            .as_ref()
            .map_or(0, |counts| counts.values().sum())
    }

    pub(crate) fn request_placement_refresh(&mut self, node: NodeId) {
        if self.layers.len() == 0 {
            return;
        }
        let surface = layout_surface_of(&self.layout.nodes, &self.layers, node);
        let work = self.layout.placement_work.entry(surface).or_default();
        work.refresh = true;
        work.external |= self.layout.placing.is_none() && !self.layout.applying_feedback;
    }

    pub(crate) fn placement_input_is_external(&self, surface: NodeId) -> bool {
        self.layout
            .placing
            .map_or(!self.layout.applying_feedback, |external| {
                let surface = layout_surface_of(&self.layout.nodes, &self.layers, surface);
                external
                    || self
                        .layout
                        .placement_work
                        .get(&surface)
                        .is_some_and(|work| work.external)
            })
    }

    pub(crate) fn request_layer_placement_update(&mut self, root: NodeId) {
        self.request_placement_refresh(self.layers.surface(root).unwrap_or(root));
        if self.layers.is_positioned(root)
            && !self.retain_detached_placement(root)
            && reusable_overlay_plan(self.layer_geometry(root), self.placement_measurement(root))
                .is_none()
        {
            let surface = layout_surface_of(&self.layout.nodes, &self.layers, root);
            self.layout
                .placement_work
                .entry(surface)
                .or_default()
                .remeasure = true;
        }
    }

    /// Whether the presenting surface has published geometry and has no pending layout work.
    pub fn has_settled_surface_layout(&self, surface: NodeId) -> bool {
        let scope = LayoutScope::new(self, Some(surface));
        self.kind(surface).is_some()
            && self.layout.surface(scope.surface).viewport.is_some()
            && !self.layout.has_pending(&scope, &self.layers)
            && !self.layout.has_placement_work(&scope, true)
    }

    /// Reveals the current row after placement has fit this opening to the viewport.
    pub fn reveal_after_layout(&mut self, layer: NodeId, row: NodeId) {
        if self.is_within(row, layer)
            && let Some(generation) = self.layer_open_generation(layer)
            && let Some(occupant) = self.occupant_id(row)
        {
            self.layout
                .pending_layer_reveals
                .insert(layer, (generation, occupant));
        }
    }

    fn settle_layer_reveals(&mut self, scope: &LayoutScope) {
        let mut ready = smallvec::SmallVec::<[_; 4]>::new();
        let mut pending = std::mem::take(&mut self.layout.pending_layer_reveals);
        pending.retain(|&layer, &mut (generation, row)| {
            if self.layer_open_generation(layer) != Some(generation)
                || !row.is_live_in(self)
                || self
                    .pseudo_state(layer)
                    .contains(crate::PseudoState::EXITING)
                || !self.is_within(row.node, layer)
            {
                return false;
            }
            if !scope.includes(&self.layout.nodes, &self.layers, layer) {
                return true;
            }
            if let Some(surface) = self.layer_surface(layer) {
                ready.push((surface, row.node));
            }
            false
        });
        self.layout.pending_layer_reveals = pending;
        for (surface, row) in ready {
            let _ = self.scroll_into_view(surface, row);
        }
    }

    /// Solves layout inside an optional profiling scope.
    pub fn layout_profiled(
        &mut self,
        pass: LayoutPass<'_>,
        profiler: Option<&mut dyn fret_render::ProfilerSink>,
    ) {
        let _guard = fret_render::ProfileGuard::new(profiler, fret_render::ProfileSpan::Layout);
        self.layout(pass)
    }

    /// Lays out pending branches and publishes the resulting input geometry.
    pub fn layout(&mut self, pass: LayoutPass<'_>) {
        self.with_layout_publication(|tree| tree.layout_pass(pass));
    }

    fn layout_pass(&mut self, pass: LayoutPass<'_>) {
        let snap = pass.pixel_snap();
        let overflow_scale = pass.overflow_scale();
        let LayoutPass {
            metrics,
            direction,
            root,
            text,
            mapping,
            mut measure,
            ..
        } = pass;
        let metrics = metrics.sanitized();
        if let Some((root, sizing)) = root
            && (self.layout.is_exiting(root) || self.set_root_sizing(root, sizing).is_err())
        {
            return;
        }
        let scope = LayoutScope::new(self, root.map(|(id, _)| id));
        let previous_scope = std::mem::replace(&mut self.layout.placement_scope, scope.surface);
        let mut guard = LayoutPassGuard {
            tree: self,
            scope: &scope,
            previous_scope,
            finished: false,
        };
        let tree = &mut *guard.tree;
        tree.set_layout_mapping(&scope, snap, mapping, overflow_scale);
        let measure = |id,
                       kind: &NodeKind,
                       style: ResolvedTextStyle<'_>,
                       known: SolverSize<Option<f32>>,
                       available: SolverSize<SolverSpace>| {
            measure.as_deref_mut().map_or(SolverSize::ZERO, |measure| {
                measure(
                    id,
                    kind,
                    style,
                    Size::from_solver(known),
                    Size::from_solver(available.map(AvailableSpace::from_solver)),
                )
                .into_solver()
            })
        };
        if let Some((cache, scale)) = text {
            let scale = layout_scale(mapping.map_or(scale, SurfaceMapping::scale));
            layout_with_text(tree, (metrics, direction), &scope, cache, scale, measure);
        } else {
            tree.set_layout_text_input(&scope, None);
            let mut measure = measure;
            layout_surface(
                tree,
                (metrics, direction),
                &scope,
                |input| {
                    (
                        measure(
                            input.id,
                            input.kind,
                            input.style,
                            input.known,
                            input.available,
                        ),
                        None,
                    )
                },
                |_, _| {},
            );
        }
        tree.settle_layer_reveals(&scope);
        tree.settle_nav_continuations(scope.surface);
        guard.finished = true;
    }

    fn set_layout_mapping(
        &mut self,
        scope: &LayoutScope,
        snap: Option<(f32, [f32; 2])>,
        mapping: Option<SurfaceMapping>,
        overflow_scale: f32,
    ) {
        let overflow_scale = layout_scale(overflow_scale);
        let next_overflow = Some(overflow_scale);
        let mut changed = false;
        let mut overflow_scale_changed = false;
        let mut update = |surface: &mut SurfaceLayout| {
            let prev_scale = surface
                .overflow_scale
                .or_else(|| surface.snap.map(|(scale, _)| scale));
            let had_layout = surface.viewport.is_some() || prev_scale.is_some();
            if (surface.snap, surface.mapping, surface.overflow_scale)
                == (snap, mapping, next_overflow)
            {
                return;
            }
            if had_layout && prev_scale.unwrap_or(1.0) != overflow_scale {
                overflow_scale_changed = true;
            }
            surface.snap = snap;
            surface.mapping = mapping;
            surface.overflow_scale = next_overflow;
            surface.dirty_visuals = true;
            changed = true;
        };
        update(self.layout.surface_mut(scope));
        if scope.all_roots {
            for (_, surface) in &mut self.layout.surfaces {
                update(surface);
            }
        }
        if overflow_scale_changed {
            self.sync_scroll_overflow_for_scale_change(scope);
        }
        if changed {
            self.dirty_visuals = true;
            self.invalidate_pointer_geometry();
            if let Some(surface) = scope.surface {
                self.request_placement_refresh(surface);
            } else if self.layers.len() != 0 {
                for root in self.layout.roots.iter().copied() {
                    let surface = layout_surface_of(&self.layout.nodes, &self.layers, root);
                    let work = self.layout.placement_work.entry(surface).or_default();
                    work.refresh = true;
                    work.external |= !self.layout.applying_feedback;
                }
            }
        }
    }

    /// Re-evaluates `Overflow::Auto` containers and re-publishes scroll limits, committed
    /// scroll offsets, and scroll motion leases when a surface's effective overflow scale
    /// changes (even when logical viewport dimensions and text measurements stay identical).
    fn sync_scroll_overflow_for_scale_change(&mut self, scope: &LayoutScope) {
        let scroll_nodes: Vec<NodeId> = self
            .links
            .keys()
            .filter(|&id| {
                self.layout.nodes.get(id).is_some()
                    && !self.layout.is_exiting(id)
                    && scope.includes(&self.layout.nodes, &self.layers, id)
                    && (self.node_scrolls(id)
                        || self.scroll_progress_limits.contains_key(id)
                        || self.scroll_offsets.contains_key(id)
                        || self.scroll_motion.has_track(id))
            })
            .collect();
        for id in scroll_nodes {
            if self
                .styles
                .flags
                .get(id)
                .is_some_and(|flags| flags.auto_scroll_axes().contains(&true))
            {
                if let Some(entry) = self.layout.nodes.get_mut(id) {
                    entry.flags.insert(LayoutFlags::RESET_AUTO_GUTTERS);
                }
                self.layout
                    .invalidate(id, DirtyFlags::LAYOUT | DirtyFlags::STYLE);
            }
            if self.publish_scroll_limit(id) {
                self.mark_semantic_geometry(id);
                self.mark_subtree_paint(id);
            }
            if self.scroll_offsets.contains_key(id) || self.scroll_motion.has_track(id) {
                self.reclamp_scroll(id);
            }
        }
    }

    fn set_layout_text_input(&mut self, scope: &LayoutScope, next: Option<(FontScope, f32)>) {
        let surface = self.layout.surface_mut(scope);
        // A geometric density change can move an editor's snapped text origin.
        let next =
            next.map(|(fonts, raster)| (fonts, raster, surface.snap.map(|(scale, _)| scale)));
        let update = |surface: &mut SurfaceLayout| {
            std::mem::replace(&mut surface.text_input, next) != next && surface.viewport.is_some()
        };
        let mut changed = update(surface);
        if scope.all_roots {
            for (_, surface) in &mut self.layout.surfaces {
                changed |= update(surface);
            }
        }
        if changed {
            if scope.all_roots {
                self.invalidate_text_measurements();
            } else {
                let mut nodes = smallvec::SmallVec::<[NodeId; 16]>::new();
                nodes.extend(
                    self.layout
                        .roots
                        .iter()
                        .copied()
                        .filter(|&root| scope.includes(&self.layout.nodes, &self.layers, root)),
                );
                while let Some(id) = nodes.pop() {
                    if self.layout.is_exiting(id) {
                        continue;
                    }
                    if self.kinds[id].text_content().is_some() {
                        self.mark_dirty(id, DirtyFlags::LAYOUT | DirtyFlags::A11Y);
                    }
                    nodes.extend_from_slice(children_of(&self.layout.children, id));
                }
            }
        }
    }
}

fn layout_with_text(
    tree: &mut UiTree,
    view: (ViewportMetrics, Option<Direction>),
    scope: &LayoutScope,
    text: &mut TextLayoutCache,
    scale: f32,
    measure: impl FnMut(
        NodeId,
        &NodeKind,
        ResolvedTextStyle<'_>,
        SolverSize<Option<f32>>,
        SolverSize<SolverSpace>,
    ) -> SolverSize<f32>,
) {
    let scale = layout_scale(scale);
    text.bind_tree(tree, scale);
    tree.set_layout_text_input(scope, Some((text.font_scope(), scale)));
    let mut editors = smallvec::SmallVec::<[NodeId; 8]>::new();
    layout_surface(
        tree,
        view,
        scope,
        text_leaf_measure(text, tree.id(), scale, measure),
        |tree, id| {
            if tree.text_edits.contains_key(id)
                && tree
                    .layout
                    .nodes
                    .get(id)
                    .is_some_and(|entry| !entry.contents)
            {
                editors.push(id);
            }
        },
    );
    for id in editors {
        if tree.focused() != Some(id) {
            let root = tree.interaction_root(id);
            let _ = text.refresh_editor(tree, root, id);
        }
    }
    if let Some(id) = tree
        .focused()
        .filter(|&id| scope.includes(&tree.layout.nodes, &tree.layers, id))
    {
        let root = tree
            .focus_surface(crate::SeatId::PRIMARY)
            .unwrap_or_else(|| tree.interaction_root(id));
        text.reveal_focused_editor(tree, root, id);
    }
}

fn text_leaf_measure<'a>(
    text: &'a mut TextLayoutCache,
    tree_id: crate::TreeId,
    scale: f32,
    mut measure: impl FnMut(
        NodeId,
        &NodeKind,
        ResolvedTextStyle<'_>,
        SolverSize<Option<f32>>,
        SolverSize<SolverSpace>,
    ) -> SolverSize<f32>
    + 'a,
) -> impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement + 'a {
    move |LeafMeasureInput {
              id,
              kind,
              text: content,
              style,
              known,
              available,
              presentation,
              placeholder,
              has_editor,
              has_overlay,
              single_lines,
          }| {
        if let (Some(width), Some(height)) = (known.width, known.height) {
            return (SolverSize { width, height }, None);
        }
        let (measured, first_line) = if let Some(content) = content {
            // Taffy derives this content width from the known border box and its insets.
            let mut probe = |width| {
                let ((width, height), first_line) = text.measure_leaf(
                    (tree_id, id),
                    content,
                    style,
                    (width, scale),
                    (presentation, placeholder, has_editor, has_overlay),
                );
                (SolverSize { width, height }, first_line)
            };
            let width = AvailableSpace::from_solver(available.width);
            if let Some(lines) = single_lines
                && !lines.contains_key(id)
                && width != AvailableSpace::MinContent
            {
                let natural = probe(AvailableSpace::MaxContent);
                // Printable ASCII without forced breaks has one line at MaxContent.
                // Reject empty, degenerate or inconsistent metrics.
                let valid = natural.0.width.is_finite()
                    && natural.0.width > 0.
                    && natural.0.height.is_finite()
                    && natural.0.height > 0.
                    && natural.0.height <= 2. * style.font_size
                    && natural
                        .1
                        .is_some_and(|line| line.block.height == natural.0.height);
                if valid {
                    lines.insert(id, natural);
                }
                if !valid
                    || matches!(width, AvailableSpace::Definite(w) if w < natural.0.width)
                    || known.width.is_some_and(|w| w < natural.0.width)
                {
                    probe(width)
                } else {
                    natural
                }
            } else {
                probe(width)
            }
        } else {
            (measure(id, kind, style, known, available), None)
        };
        (
            SolverSize {
                width: known.width.unwrap_or(measured.width),
                height: known.height.unwrap_or(measured.height),
            },
            first_line,
        )
    }
}

fn text_relative_units(
    id: NodeId,
    authored: &SparseSecondaryMap<NodeId, TextStyle>,
    theme: &ThemeScopes,
    links: &SlotMap<NodeId, NodeLinks>,
) -> UnitFlags {
    let [rem, viewport] = theme.text_relative_lengths(id, links);
    let mut units = UnitFlags::empty();
    units.set(
        UnitFlags::TEXT_REM,
        rem || authored
            .get(id)
            .is_some_and(|style| matches!(style.font_size, Length::Rem(_))),
    );
    units.set(UnitFlags::TEXT_VIEWPORT, viewport);
    units
}

fn check_leaf_measurements(
    tree: &mut UiTree,
    scope: &LayoutScope,
    metrics: ViewportMetrics,
    measure: &mut impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement,
) {
    let layout = &mut tree.layout;
    let resolved = &layout.styles;
    let mut leaves = LeafSources {
        native_text: layout.surface(scope.surface).text_input.is_some(),
        envelopes: &mut layout.measured_text_envelopes,
        kinds: &tree.kinds,
        links: &tree.links,
        styles: &tree.text_styles,
        decorations: &tree.text_decoration_overrides,
        theme: &tree.theme_scopes,
        alignment: &tree.text_alignments,
        edits: &tree.text_edits,
        overlays: &tree.text_decorations,
        semantics: &tree.semantics,
        controls: &tree.control_semantics,
        locale: tree.root_locale.as_ref(),
        viewport: metrics,
    };
    for (&id, work) in &mut layout.pending {
        if work.style || !scope.includes(&layout.nodes, &tree.layers, id) {
            continue;
        }
        let node = &layout.nodes[id];
        if !node.flags.contains(LayoutFlags::LEAF_PROBES)
            || node.contents
            || layout.split.scope(id).is_some()
            || tree.styles.flags[id].display() == Display::None
            || layout.children.contains_key(id)
            || tree.styles.reveal(id) != [None; 2]
            || resolved.popup_style(id).is_some()
        {
            continue;
        }
        let style = resolved
            .split_lead_style(id)
            .unwrap_or_else(|| resolved.style(node.style));
        let calc = |handle, basis| resolved.calc(&tree.styles.calcs, handle, basis);
        // A content edit may preserve the old probes while changing natural width.
        layout.caches.single_lines.remove(id);
        leaves.envelopes.remove(&id);
        // Validation replays finals in cache order without touching the clock.
        let mut final_slot = 0;
        work.stable_measure = layout.caches.measures_as_before(node, |input| {
            let envelope_slot = final_slot;
            final_slot += usize::from(input.run_mode == taffy::RunMode::PerformLayout);
            leaves.layout(
                input,
                LeafProbe {
                    id,
                    validating: true,
                    envelope_slot,
                    flags: node.flags,
                    single_lines: &mut Default::default(),
                },
                style,
                &calc,
                &mut layout.measures,
                measure,
            )
        });
    }
}

// Keep viewport invalidation and geometry publication shared between the text
// and box-only passes. Only the solve and post walks need their callbacks.
enum SurfaceWork {
    Clean,
    Placements,
    Solve(SurfaceSolve),
}

struct SurfaceSolve {
    previous: Option<ViewportMetrics>,
    direction: Direction,
    direction_changed: bool,
    viewport_changed: bool,
    scratch_capacity: usize,
    external: bool,
}

fn layout_surface(
    tree: &mut UiTree,
    (metrics, direction_override): (ViewportMetrics, Option<Direction>),
    scope: &LayoutScope,
    mut measure: impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement,
    mut on_layout: impl FnMut(&UiTree, NodeId),
) {
    // layout_pass sanitizes the metrics before selecting the measurement callbacks.
    let work = match prepare_surface(tree, metrics, direction_override, scope) {
        SurfaceWork::Clean => return,
        SurfaceWork::Placements => {
            let (solved, bounds_changed) = layout_placements(
                tree,
                scope,
                None,
                (metrics, false, false),
                &mut measure,
                &mut on_layout,
            );
            finish_placements(tree, scope, solved, bounds_changed);
            return;
        }
        SurfaceWork::Solve(work) => work,
    };
    let anchors = (!tree.scroll_offsets.is_empty()).then(|| tree.capture_scroll_anchors(scope));
    invalidate_surface_visuals(tree, scope, &work);
    if !work.viewport_changed && !work.direction_changed {
        check_leaf_measurements(tree, scope, metrics, &mut measure);
    }
    let candidates = prepare_surface_roots(tree, scope, metrics, &work);
    let mut solved = false;
    let mut enclosing_roots = smallvec::SmallVec::<[NodeId; 4]>::new();
    for &root in &candidates {
        let nodes = &tree.layout.nodes;
        if tree.layers.is_positioned(root)
            || !scope.includes(nodes, &tree.layers, root)
            || has_enclosing_solve(nodes, root, &candidates)
        {
            continue;
        }
        solved = true;
        let parent_affected = solve_layout_root(tree, (root, None), metrics, &mut measure, None);
        if parent_affected {
            let layout = &mut tree.layout;
            let mut enclosing = root;
            while let Some(id) = layout.nodes[enclosing].parent {
                layout.measured_text_envelopes.remove(&id);
                layout.caches.clear(id, &mut layout.nodes[id]);
                enclosing = id;
            }
            if !enclosing_roots.contains(&enclosing) {
                enclosing_roots.push(enclosing);
            }
        }
    }
    for root in enclosing_roots {
        solve_layout_root(tree, (root, None), metrics, &mut measure, None);
    }
    commit_surface_roots(tree, scope, metrics, &work);
    let bounds_changed = tree.with_layout_geometry_feedback(|tree| {
        let changed = publish_layout(
            tree,
            scope,
            &mut on_layout,
            Some(work.scratch_capacity),
            work.direction_changed,
        );
        restore_surface_geometry(tree, scope, anchors);
        changed
    });
    prepare_placements(tree, scope, bounds_changed);
    let (placement_solves, placement_bounds) = layout_placements(
        tree,
        scope,
        Some(&candidates),
        (metrics, work.external, work.direction_changed),
        &mut measure,
        &mut on_layout,
    );
    finish_surface_layout(
        tree,
        scope,
        &work,
        candidates,
        solved || placement_solves,
        bounds_changed || placement_bounds,
    );
}

fn prepare_surface(
    tree: &mut UiTree,
    metrics: ViewportMetrics,
    direction_override: Option<Direction>,
    scope: &LayoutScope,
) -> SurfaceWork {
    let direction = direction_override.unwrap_or(tree.root_direction);
    let layout = &mut tree.layout;
    let surface = layout.surface_mut(scope);
    let mut previous = surface.viewport;
    surface.direction_override = direction_override;
    let mut direction_changed = surface.direction != direction;
    if scope.all_roots {
        for (_, surface) in &mut layout.surfaces {
            if surface.viewport != Some(metrics) {
                previous = None;
            }
            direction_changed |= surface.direction != direction;
            surface.direction_override = direction_override;
        }
    }
    let viewport_changed = previous != Some(metrics);
    let same_view = !viewport_changed && !direction_changed;
    if same_view
        && !layout.has_pending(scope, &tree.layers)
        && !layout.has_placement_work(scope, true)
    {
        tree.retire_invalid_layer_sources(|tree, surface| {
            scope.includes(&tree.layout.nodes, &tree.layers, surface)
        });
        if !tree.layout.has_pending(scope, &tree.layers)
            && !tree.layout.has_placement_work(scope, true)
        {
            tree.settle_shared_element_arrivals(|tree, id| {
                scope.includes(&tree.layout.nodes, &tree.layers, id)
            });
            if !tree.layout.has_placement_work(scope, true) {
                tree.refresh_hit_bands();
                tree.reconcile_active_pointer_hover();
                return SurfaceWork::Clean;
            }
        }
    }
    let layout = &mut tree.layout;
    let steady = same_view && !layout.has_pending(scope, &tree.layers);
    if steady {
        prepare_placements(tree, scope, false);
        return SurfaceWork::Placements;
    }
    // Consecutive viewport changes consume the same scratch space. Keep it bounded so a
    // one-time large layout does not determine the retained size of a smaller tree.
    let scratch_capacity = if viewport_changed && previous.is_some() {
        RESIZE_SCRATCH_CAPACITY
    } else {
        WARM_SCRATCH_CAPACITY
    };
    let external = viewport_changed
        || direction_changed
        || layout
            .pending
            .iter()
            .any(|(&id, work)| work.external && scope.includes(&layout.nodes, &tree.layers, id));
    SurfaceWork::Solve(SurfaceSolve {
        previous,
        direction,
        direction_changed,
        viewport_changed,
        scratch_capacity,
        external,
    })
}

fn finish_placements(tree: &mut UiTree, scope: &LayoutScope, solved: bool, bounds_changed: bool) {
    if bounds_changed {
        tree.dirty_visuals = true;
        tree.layout.surface_mut(scope).dirty_visuals = true;
        tree.invalidate_pointer_geometry();
        tree.publish_resizes(scope);
    }
    if solved {
        tree.record_layout_pass();
        tree.record_surface_layout(scope);
    }
    tree.settle_shared_element_arrivals(|tree, id| {
        scope.includes(&tree.layout.nodes, &tree.layers, id)
    });
    tree.refresh_hit_bands();
    tree.reconcile_active_pointer_hover();
}

fn invalidate_surface_visuals(tree: &mut UiTree, scope: &LayoutScope, work: &SurfaceSolve) {
    if work.direction_changed || tree.layout.root_direction != work.direction {
        tree.invalidate_global_paint();
    }
    let layout = &mut tree.layout;
    if work.direction_changed {
        layout.surface_mut(scope).dirty_visuals = true;
    }
    tree.dirty_visuals |= work.viewport_changed || work.direction_changed;
}

fn prepare_surface_roots(
    tree: &mut UiTree,
    scope: &LayoutScope,
    metrics: ViewportMetrics,
    work: &SurfaceSolve,
) -> FxHashSet<NodeId> {
    let layout = &mut tree.layout;
    let resize = layout.sync(LayoutSyncArgs {
        styles: &tree.styles,
        layers: &tree.layers,
        lexical: (&tree.links, &tree.child_lists),
        text_units: |id| {
            text_relative_units(id, &tree.text_styles, &tree.theme_scopes, &tree.links)
        },
        viewport: metrics,
        scope,
        previous: work.previous,
        direction_changed: work.direction_changed,
        root_direction: work.direction,
    });
    let mut candidates = std::mem::take(&mut layout.solve_roots);
    if resize {
        candidates.extend(
            layout
                .roots
                .iter()
                .copied()
                .filter(|&root| scope.includes(&layout.nodes, &tree.layers, root)),
        );
    }
    candidates
}

fn commit_surface_roots(
    tree: &mut UiTree,
    scope: &LayoutScope,
    metrics: ViewportMetrics,
    work: &SurfaceSolve,
) {
    let layout = &mut tree.layout;
    let surface = layout.surface_mut(scope);
    surface.viewport = Some(metrics);
    surface.direction = work.direction;
    if scope.all_roots {
        for (_, surface) in &mut layout.surfaces {
            surface.viewport = Some(metrics);
            surface.direction = work.direction;
            surface.dirty_visuals |= work.viewport_changed || work.direction_changed;
        }
    }
    for &node in layout.pending.keys() {
        layout.nodes.mark_pending_path(node, false);
    }
    if scope.all_roots {
        layout.pending.clear();
    } else {
        layout
            .pending
            .retain(|&node, _| !scope.includes(&layout.nodes, &tree.layers, node));
        for &node in layout.pending.keys() {
            layout.nodes.mark_pending_path(node, true);
        }
    }
    let warm_cap = WARM_SCRATCH_CAPACITY.max(tree.motion.flips.spec_count());
    layout.stack.shrink_to(warm_cap);
    layout.pending.shrink_to(warm_cap);
    layout.measures.clear();
    layout.measures.shrink_to(work.scratch_capacity);
    layout.defer_overlay_posts(&tree.layers);
}

fn restore_surface_geometry(
    tree: &mut UiTree,
    scope: &LayoutScope,
    anchors: Option<smallvec::SmallVec<[presentation::ScrollAnchor; 4]>>,
) {
    if let Some(anchors) = anchors {
        tree.restore_scroll_anchors(anchors);
    }
    tree.compensate_pop_layout_exits(scope.surface, true);
    tree.refresh_layout_sticky_offsets(None);
}

fn prepare_placements(tree: &mut UiTree, scope: &LayoutScope, bounds_changed: bool) {
    if bounds_changed {
        tree.invalidate_affines();
    }
    tree.settle_shared_element_arrivals(|tree, id| {
        !tree.layers.is_positioned(tree.layout.root_of(id))
            && scope.includes(&tree.layout.nodes, &tree.layers, id)
    });
}

fn finish_surface_layout(
    tree: &mut UiTree,
    scope: &LayoutScope,
    work: &SurfaceSolve,
    mut candidates: FxHashSet<NodeId>,
    solved: bool,
    bounds_changed: bool,
) {
    tree.compensate_pop_layout_exits(scope.surface, true);
    candidates.clear();
    tree.layout.solve_roots = candidates;
    tree.layout.measures.clear();
    if bounds_changed {
        tree.dirty_visuals = true;
        tree.invalidate_affines();
    }
    tree.settle_shared_element_arrivals(|tree, id| {
        scope.includes(&tree.layout.nodes, &tree.layers, id)
    });
    if bounds_changed || work.viewport_changed {
        tree.layout.surface_mut(scope).dirty_visuals = true;
        tree.invalidate_pointer_geometry();
    }
    tree.publish_settled_layout(work.external);
    tree.record_surface_layout(scope);
    tree.publish_resizes(scope);
    tree.refresh_hit_bands();
    tree.reconcile_active_pointer_hover();
    if solved {
        tree.record_layout_pass();
    }
}

fn layout_placements(
    tree: &mut UiTree,
    scope: &LayoutScope,
    candidates: Option<&FxHashSet<NodeId>>,
    (metrics, external, direction_changed): (ViewportMetrics, bool, bool),
    measure: &mut impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement,
    on_layout: &mut impl FnMut(&UiTree, NodeId),
) -> (bool, bool) {
    // A plain surface has no dependencies to order. Pending work and deferred
    // posts can outlive the last layer and still need to be drained.
    if tree.layers.len() == 0
        && tree.layout.placement_work.is_empty()
        && tree.layout.overlay_posts.is_empty()
    {
        return (false, false);
    }
    let mut solved = false;
    let mut changed = false;
    tree.visit_layer_placements(scope, true, external, |tree, root| {
        let scheduled = candidates.is_some_and(|roots| roots.contains(&root));
        let queued = tree.layout.resume_overlay_posts(Some(root));
        let mut remeasured = false;
        let fitted = if tree.retain_detached_placement(root) {
            if scheduled {
                tree.invalidate_layer_measurement(root);
            }
            None
        } else {
            let geometry = tree.layer_geometry(root);
            let previous = tree.placement_measurement(root).filter(|_| !scheduled);
            let (measurement, plan, size) =
                measure_overlay(geometry, previous, root_size(tree, root), |placement| {
                    solve_layout_root(tree, (root, Some(placement)), metrics, measure, None);
                    remeasured = true;
                    tree.layout.measures.clear();
                    root_size(tree, root)
                });
            tree.record_layer_measurement(root, measurement);
            Some((geometry, plan, size))
        };

        // The post queue spans both solves so each node publishes its final geometry once.
        if (queued || remeasured)
            && tree.with_layout_geometry_feedback(|tree| {
                publish_layout(tree, scope, on_layout, None, direction_changed)
            })
        {
            changed = true;
            tree.invalidate_affines();
        }
        let metrics_changed = fitted.is_some_and(|(geometry, plan, size)| {
            tree.settle_layer_geometry(root, geometry, plan, size)
        });
        if candidates.is_some() || remeasured {
            tree.refresh_layout_sticky_offsets(Some(root));
        }
        if remeasured {
            solved = true;
            let surface = tree.layers.surface(root).unwrap_or(root);
            tree.publish_settled_layout(tree.placement_input_is_external(surface));
            let rev = tree.layout.settled_revision;
            tree.layout.surface_layout.insert(root, rev);
            tree.layout.surface_layout.insert(surface, rev);
        }
        Some(metrics_changed)
    });
    if tree.layout.resume_overlay_posts(None) {
        changed |= tree.with_layout_geometry_feedback(|tree| {
            publish_layout(tree, scope, on_layout, None, direction_changed)
        });
    }
    (solved, changed)
}

fn root_size(tree: &UiTree, root: NodeId) -> [f32; 2] {
    tree.layout.nodes.get(root).map_or([0.0; 2], |node| {
        let SolverSize { width, height } = node.measured.size;
        [width, height]
    })
}

fn reusable_overlay_plan(
    geometry: Option<LayerGeometry>,
    measurement: Option<PlacementMeasurement>,
) -> Option<Option<FitPlan>> {
    let measurement = measurement?;
    let plan = geometry.and_then(|geometry| geometry.plan(measurement.natural));
    let base = geometry.map_or(PlacementMeasure::UNCONSTRAINED, LayerGeometry::base);
    let constraints = geometry.map_or(base.constraints, |geometry| {
        geometry.constraints(plan, base)
    });
    let unchanged = base == measurement.base && constraints == measurement.applied;
    unchanged.then_some(plan)
}

fn measure_overlay(
    geometry: Option<LayerGeometry>,
    previous: Option<PlacementMeasurement>,
    mut size: [f32; 2],
    mut solve: impl FnMut(PlacementMeasure) -> [f32; 2],
) -> (PlacementMeasurement, Option<FitPlan>, [f32; 2]) {
    let base = geometry.map_or(PlacementMeasure::UNCONSTRAINED, LayerGeometry::base);
    let mut measurement = previous
        .filter(|previous| previous.base == base)
        .unwrap_or_else(|| {
            size = solve(base);
            PlacementMeasurement {
                base,
                natural: size,
                applied: base.constraints,
            }
        });
    let plan = geometry.and_then(|geometry| geometry.plan(measurement.natural));
    let constraints = geometry.map_or(base.constraints, |geometry| {
        geometry.constraints(plan, base)
    });
    if measurement.applied != constraints {
        measurement.applied = constraints;
        size = solve(PlacementMeasure {
            constraints,
            ..base
        });
    }
    (measurement, plan, size)
}

impl UiTree {
    fn order_layer_placements(
        &self,
        graph: &mut PlacementGraph,
        include_detach_checks: bool,
        includes: impl Fn(NodeId) -> bool,
    ) {
        for (root, dependencies) in self.layer_placement_dependencies(include_detach_checks) {
            if !self.layout.is_exiting(root) && includes(root) {
                graph.insert(root, dependencies);
            }
        }
        graph.order(self, None);
    }

    fn visit_layer_placements(
        &mut self,
        scope: &LayoutScope,
        measuring: bool,
        external: bool,
        mut settle: impl FnMut(&mut Self, NodeId) -> Option<bool>,
    ) {
        if self.layout.placing.is_some() {
            return;
        }
        let includes = |tree: &Self, surface| {
            let surface = layout_surface_of(&tree.layout.nodes, &tree.layers, surface);
            scope.surface.is_none_or(|scope| scope == surface)
                && (measuring
                    || tree
                        .layout
                        .placement_work
                        .get(&surface)
                        .is_some_and(|work| work.refresh))
        };
        self.layout.placing = Some(external);
        self.retire_invalid_layer_sources(includes);
        let mut graph = std::mem::take(&mut self.layout.placement_graph);
        self.order_layer_placements(&mut graph, true, |root| includes(self, root));
        graph.visit_ready(|root| {
            let Some(surface) = self.layers.surface(root) else {
                return true;
            };
            if self.retire_layer_with_detached_anchor(root, measuring)
                || !self.layers.is_positioned(root)
            {
                return true;
            }
            match settle(self, root) {
                Some(metrics_changed) => {
                    if metrics_changed {
                        self.publish_placement_metrics_change(surface);
                    }
                    true
                }
                None => false,
            }
        });
        for root in graph.unresolved() {
            if self.layers.is_positioned(root)
                && self.clear_overlay_placement(root, PlacementStatus::Unprojectable)
            {
                self.publish_placement_metrics_change(self.layers.surface(root).unwrap_or(root));
            }
        }
        graph.clear();
        self.layout.placement_graph = graph;
        self.layout.placement_work.retain(|&surface, work| {
            if scope.surface.is_some_and(|root| root != surface) {
                return true;
            }
            work.refresh = false;
            !measuring && work.remeasure
        });
        self.layout.placing = None;
    }

    pub(crate) fn refresh_layer_placements(&mut self) {
        let scope = LayoutScope::new(self, self.layout.placement_scope);
        if !self.layout.has_placement_work(&scope, false) {
            return;
        }
        self.with_layout_publication(|tree| {
            tree.visit_layer_placements(&scope, false, false, |tree, root| {
                if tree.retain_detached_placement(root) {
                    return Some(false);
                }
                let geometry = tree.layer_geometry(root);
                let Some(plan) = reusable_overlay_plan(geometry, tree.placement_measurement(root))
                else {
                    let surface = layout_surface_of(&tree.layout.nodes, &tree.layers, root);
                    let work = tree.layout.placement_work.entry(surface).or_default();
                    work.remeasure = true;
                    return None;
                };
                let size = tree.layout.nodes[root].measured.size;
                Some(tree.settle_layer_geometry(root, geometry, plan, [size.width, size.height]))
            });
        });
    }
}

struct RootConstraints {
    available: SolverSize<SolverSpace>,
    has_parent: bool,
    fixed_overlay: bool,
}

fn prepare_root_constraints(
    tree: &mut UiTree,
    root: NodeId,
    placement: Option<PlacementMeasure>,
    metrics: ViewportMetrics,
) -> Option<RootConstraints> {
    let [width, height] = metrics.size;
    let viewport = SolverSize { width, height };
    let layout = &mut tree.layout;
    if layout.nodes.get(root).is_none() || layout.is_exiting(root) {
        return None;
    }
    if let Some(counts) = &mut layout.solve_counts {
        *counts.entry(root).or_default() += 1;
    }
    let LayoutState {
        nodes,
        root_sizing,
        styles: resolved,
        caches,
        ..
    } = layout;
    let parent = std::iter::successors(nodes[root].parent, |&id| nodes[id].parent)
        .find(|&id| !nodes[id].contents);
    let sizing = root_sizing.get(root).copied().unwrap_or_default();
    let fit = placement.map(|placement| placement.constraints);
    let mut capped = fit.map(|constraints| {
        let [width, height] = constraints.max;
        SolverSize { width, height }
    });
    if let RootSizing::Intrinsic { max } = sizing {
        let intrinsic = intrinsic_caps(max);
        let caps = capped.unwrap_or(SolverSize::NONE);
        let tighter = |intrinsic: Option<f32>, placement: Option<f32>| {
            intrinsic.map_or(placement, |cap| {
                Some(placement.map_or(cap, |other| cap.min(other)))
            })
        };
        capped = Some(SolverSize {
            width: tighter(intrinsic.width, caps.width),
            height: tighter(intrinsic.height, caps.height),
        });
    }
    let overlay_size = placement
        .and_then(|placement| placement.overlay_size)
        .map(|[width, height]| SolverSize { width, height });
    let (mut available, capped) = match (sizing, capped) {
        (_, Some(caps)) => (intrinsic_space(caps), Some(caps)),
        (RootSizing::Intrinsic { .. }, None) => (intrinsic_space(SolverSize::NONE), None),
        (RootSizing::IntrinsicCrossFill { axis }, None) => {
            let [[authored_width, ..], [authored_height, ..]] = tree.styles.rust_axis_lengths(root);
            let available = if axis.is_row() {
                SolverSize {
                    width: (!matches!(authored_width, Length::Auto)).then_some(width),
                    height: Some(height),
                }
            } else {
                SolverSize {
                    width: Some(width),
                    height: (!matches!(authored_height, Length::Auto)).then_some(height),
                }
            };
            (intrinsic_space(available), None)
        }
        (RootSizing::Pane, None) => {
            let pane = parent.map_or(viewport, |id| nodes[id].measured.content_box_size());
            (
                pane.map(|extent| SolverSpace::Definite(extent.max(0.0))),
                None,
            )
        }
        (RootSizing::Surface, None) => (viewport.map(SolverSpace::Definite), None),
    };
    if let Some(inner) = overlay_size {
        available = inner.map(|value| SolverSpace::Definite(node::solver_length(value, true)));
    }
    if parent.is_none() && resolved.set_split_width(root, nodes[root].style, None) {
        layout.measured_text_envelopes.remove(&root);
        caches.clear(root, &mut nodes[root]);
    }
    if resolved.prepare_popup(
        root,
        nodes[root].style,
        capped,
        fit.and_then(|fit| fit.width).map(|width| {
            capped
                .and_then(|cap| cap.width)
                .map_or(width, |cap| width.min(cap))
        }),
        &tree.styles.calcs,
    ) {
        layout.measured_text_envelopes.remove(&root);
        caches.clear(root, &mut nodes[root]);
    }
    let available = available.map(|axis| match axis {
        SolverSpace::Definite(value) => SolverSpace::Definite(node::solver_length(value, true)),
        axis => axis,
    });
    Some(RootConstraints {
        available,
        has_parent: parent.is_some(),
        fixed_overlay: overlay_size.is_some(),
    })
}

fn solve_layout_root(
    tree: &mut UiTree,
    (root, placement): (NodeId, Option<PlacementMeasure>),
    metrics: ViewportMetrics,
    measure: &mut impl FnMut(LeafMeasureInput<'_>) -> LeafMeasurement,
    scratch_changes: Option<&mut A11yChanges>,
) -> bool {
    let Some(RootConstraints {
        available,
        has_parent,
        fixed_overlay,
    }) = prepare_root_constraints(tree, root, placement, metrics)
    else {
        return false;
    };
    let scale_factor = tree.scroll_overflow_scale(root);
    let native_text = tree.text_raster_scale(root).is_some();
    let layout = &mut tree.layout;
    let overlay = placement.is_some() && scratch_changes.is_none();
    let a11y_changes = scratch_changes.unwrap_or(&mut tree.a11y_changes);
    let LayoutState {
        nodes,
        children,
        flattened,
        caches,
        styles: resolved,
        split,
        queries,
        relative,
        changed,
        root_sizing,
        measures,
        reveal_natural_boxes,
        gutter_changes,
        overlay_scroll_geometry,
        ..
    } = layout;
    let mut leaves = LeafSources {
        envelopes: &mut layout.measured_text_envelopes,
        native_text,
        kinds: &tree.kinds,
        links: &tree.links,
        styles: &tree.text_styles,
        decorations: &tree.text_decoration_overrides,
        theme: &tree.theme_scopes,
        alignment: &tree.text_alignments,
        edits: &tree.text_edits,
        overlays: &tree.text_decorations,
        semantics: &tree.semantics,
        controls: &tree.control_semantics,
        locale: tree.root_locale.as_ref(),
        viewport: metrics,
    };
    let contained = caches.contained.get(root).copied();
    gutter_changes.clear();
    let mut parent_affected = false;
    // The correction can reflow content across the threshold again. Publish that correction
    // without applying another visibility change during this solve.
    for probe in [true, false] {
        let mut leaf = |input,
                        probe: LeafProbe<'_>,
                        style: &SolverStyle,
                        calc: &dyn Fn(CalcHandle, f32) -> f32| {
            leaves.layout(input, probe, style, calc, measures, measure)
        };
        let mut solve = Solve {
            native_text,
            nodes,
            children,
            flattened,
            styles: resolved,
            root,
            split,
            queries,
            relative,
            viewport: metrics,
            scale_factor,
            root_sizing,
            active_split_frame: None,
            kinds: &tree.kinds,
            flags: &tree.styles.flags,
            authored: &tree.styles,
            active_axes: [true; 2],
            active_cell: None,
            active_grid_auto_fit: false,
            grid_repeat_budgets: Default::default(),
            layout_calcs: &tree.styles.calcs,
            natural_node: None,
            natural_boxes: reveal_natural_boxes,
            query_paddings: smallvec::SmallVec::new(),
            caches,
            changed,
            scroll_modes: &tree.styles.scroll_modes,
            scroll_content_extents: &tree.scroll_content_extents,
            gutter_changes: (probe && !fixed_overlay).then_some(&mut *gutter_changes),
            measure: &mut leaf,
            a11y_changes,
            overlay_scroll_geometry: overlay.then_some(&mut *overlay_scroll_geometry),
            work: solve::LayoutWork::default(),
        };
        if let Some(input) = contained.filter(|_| has_parent) {
            parent_affected |= solve.compute_contained(root, input);
        } else {
            compute_root_layout(&mut solve, taffy_id(root), available);
        }
        if gutter_changes.is_empty() {
            break;
        }
        for (id, gutters) in gutter_changes.drain() {
            let style = nodes[id].style;
            nodes[id].style = resolved.update_overflow(id, style, |style| {
                (style.overflow, style.scrollbar_width) = tree.styles.solver_overflow(id, gutters);
            });
            let mut next = Some(id);
            while let Some(id) = next {
                leaves.envelopes.remove(&id);
                caches.clear(id, &mut nodes[id]);
                next = (id != root).then_some(nodes[id].parent).flatten();
            }
        }
    }
    parent_affected
}

fn intrinsic_caps(max: Option<[f32; 2]>) -> SolverSize<Option<f32>> {
    let cap = |value: f32| value.is_finite().then_some(value.max(0.0));
    max.map_or(SolverSize::NONE, |[width, height]| SolverSize {
        width: cap(width),
        height: cap(height),
    })
}

fn intrinsic_space(caps: SolverSize<Option<f32>>) -> SolverSize<SolverSpace> {
    caps.map(|cap| cap.map_or(SolverSpace::MaxContent, SolverSpace::Definite))
}

fn publish_layout(
    tree: &mut UiTree,
    scope: &LayoutScope,
    on_layout: &mut impl FnMut(&UiTree, NodeId),
    scratch_capacity: Option<usize>,
    snap_flips: bool,
) -> bool {
    let mut changed = std::mem::take(&mut tree.layout.changed);
    let mut flip_pre = std::mem::take(&mut tree.layout.flip_pre_pass);
    flip_pre.clear();
    if snap_flips {
        tree.retire_flips_where(|tree, id| scope.includes(&tree.layout.nodes, &tree.layers, id));
    }
    let collect_flips = !snap_flips && tree.motion.flips.has_specs() && !changed.is_empty();
    if collect_flips {
        for &id in &changed {
            if let Some(entry) = tree.layout.nodes.get_mut(id) {
                entry.flags.insert(LayoutFlags::IN_CHANGED_PASS);
            }
        }
        for id in tree.motion.flips.spec_nodes() {
            if tree.layout.is_exiting(id)
                || tree
                    .layout
                    .nodes
                    .get(id)
                    .is_some_and(|entry| entry.flags.contains(LayoutFlags::PROVISIONAL_LAYOUT))
                || !scope.includes(&tree.layout.nodes, &tree.layers, id)
            {
                continue;
            }
            let mut affected = false;
            let mut depth = 0usize;
            let mut cursor = Some(id);
            while let Some(node) = cursor {
                if let Some(entry) = tree.layout.nodes.get(node) {
                    if entry.flags.contains(LayoutFlags::IN_CHANGED_PASS) {
                        affected = true;
                    }
                    cursor = entry.parent;
                } else {
                    break;
                }
                depth += 1;
            }
            if !affected {
                continue;
            }
            let Some(old_local) = tree.local_bounds(id) else {
                continue;
            };
            let old_parent_origin = tree
                .layout
                .parent(id)
                .and_then(|parent| tree.parent_flip_visual_origin(parent));
            flip_pre.push((id, depth, old_local, old_parent_origin));
        }
    }
    let defer_new_flips = tree.pointer_hover_is_deferred();
    let mut bounds_changed = false;
    let revision = tree.layout.next_geometry_revision();
    let mut last_surface = None;
    for id in changed.drain(..) {
        let previous_scroll = if tree.layout.overlay_scroll_geometry.is_empty() {
            None
        } else {
            tree.layout.overlay_scroll_geometry.remove(&id)
        };
        let is_first_layout = defer_new_flips
            && tree
                .local_bounds(id)
                .is_none_or(|rect| rect.width <= 0.0 || rect.height <= 0.0);
        let Some(entry) = tree.layout.nodes.get_mut(id) else {
            continue;
        };
        entry.flags.remove(LayoutFlags::IN_CHANGED_PASS);
        let post = std::mem::take(&mut entry.post);
        if entry.flags.contains(LayoutFlags::EXITING) {
            continue;
        }
        let bounds = layout_rect(entry.measured);
        let scroll_changed =
            previous_scroll.is_some_and(|old| old != ScrollGeometry::from(entry.measured));
        let mark_provisional =
            is_first_layout && !entry.flags.contains(LayoutFlags::PROVISIONAL_LAYOUT);
        if mark_provisional {
            entry.flags.insert(LayoutFlags::PROVISIONAL_LAYOUT);
        }
        if mark_provisional {
            tree.layout.provisional_layout_nodes.push(id);
        }
        // Solver and virtual-slot updates publish natural boxes through one shared reveal transform.
        let bounds = tree.natural_to_display_bounds(id, bounds);
        let geometry_changed = tree.write_local_bounds_in_layout(id, bounds, true);
        if geometry_changed {
            tree.refresh_relative_keyframes(id);
        }
        if !geometry_changed {
            // Paint also uses the published padding, border, gutter, direction and reveal box.
            tree.mark_subtree_paint(id);
        }
        if geometry_changed || scroll_changed || post == PostState::ScrollChanged {
            let surface = scope
                .surface
                .unwrap_or_else(|| tree.layout_surface_root(id));
            if last_surface != Some(surface) {
                last_surface = Some(surface);
                tree.layout.surface_geometry.insert(surface, revision);
            }
        }
        bounds_changed |= geometry_changed;
        if scroll_changed && !geometry_changed {
            tree.mark_semantic_geometry(id);
        }
        on_layout(tree, id);
        if tree.node_scrolls(id) || tree.scroll_progress_limits.contains_key(id) {
            let _ = tree.publish_scroll_limit(id);
        }
        if tree.scroll_offsets.contains_key(id) || tree.scroll_motion.has_track(id) {
            tree.reclamp_scroll(id);
        }
    }
    tree.compensate_pop_layout_exits(scope.surface, false);
    if !flip_pre.is_empty() {
        // Process ancestor FLIPs before descendants (in-place, 0 B) so descendant
        // parent-origin deltas measure only residual displacement not absorbed by an
        // ancestor's active FLIP projection.
        flip_pre.sort_unstable_by_key(|&(_, depth, _, _)| depth);
        for (id, _, old_local, old_parent_origin) in flip_pre.drain(..) {
            if tree.layout.is_exiting(id) {
                continue;
            }
            let Some(new_local) = tree.local_bounds(id) else {
                continue;
            };
            let parent_delta = if let Some(before) = old_parent_origin
                && let Some(parent) = tree.layout.parent(id)
                && let Some(after) = tree.parent_flip_visual_origin(parent)
            {
                [after[0] - before[0], after[1] - before[1]]
            } else {
                [0.0; 2]
            };
            if old_local != new_local
                || parent_delta[0].abs() > 1e-4
                || parent_delta[1].abs() > 1e-4
            {
                tree.layout_transition_changed(id, old_local, new_local, parent_delta);
            }
        }
    }
    let mut presentation = tree.layout.queries.take_presentation();
    for id in presentation.drain(..) {
        tree.publish_query_display(id, tree.layout.queries.value(id).display);
    }
    tree.layout.queries.return_presentation(presentation);
    if let Some(capacity) = scratch_capacity {
        let spec_count = tree.motion.flips.spec_count();
        if spec_count > capacity {
            let changed_floor = spec_count.max(capacity);
            if changed.capacity() > changed_floor.saturating_mul(2) {
                changed.shrink_to(changed_floor);
            }
        } else {
            changed.shrink_to(capacity);
        }
        let flip_floor = spec_count.max(capacity);
        if (spec_count == 0 && flip_pre.capacity() > capacity)
            || flip_pre.capacity() > flip_floor.saturating_mul(2)
        {
            flip_pre.shrink_to(flip_floor);
        }
    }
    tree.layout.changed = changed;
    tree.layout.flip_pre_pass = flip_pre;
    bounds_changed
}

fn layout_rect(measured: taffy::Layout) -> Rect {
    let Point { x, y } = measured.location;
    let SolverSize { width, height } = measured.size;
    Rect::new(x, y, width, height)
}

accessors! {
    // Intrinsic constraints sit outside the full range of f32 bit patterns.
    fn space_key(space: SolverSpace) -> u64 = match space {
        SolverSpace::Definite(value) => u64::from(value.to_bits()),
        SolverSpace::MinContent => 1 << 32,
        SolverSpace::MaxContent => 1 << 33,
    };
    fn inset_rect(r: Rect, e: Edges<f32>) -> Rect = Rect::new(
        r.x + e.left, r.y + e.top,
        (r.width - e.left - e.right).max(0.0), (r.height - e.top - e.bottom).max(0.0),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        NodeStyle, Transform2d,
        behaviors::{Layer, LayerKind, Placement, PlacementSize},
    };

    #[test]
    fn auto_width_column_item_only_contains_edits_when_stretched() {
        for (align, own, auto_margin, stretched) in [
            (AlignItems::START, None, false, false),
            (AlignItems::STRETCH, Some(AlignSelf::CENTER), false, false),
            (AlignItems::STRETCH, None, true, false),
            (AlignItems::END, Some(AlignSelf::STRETCH), false, true),
        ] {
            let mut tree = UiTree::new();
            let root = tree.spawn(
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.flex_direction = FlexDirection::Column;
                    s.width = Length::Percent(100.);
                    s.height = Length::Percent(100.);
                    s.align_items = align;
                }),
            );
            let panel = tree
                .spawn_child(
                    root,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| {
                        s.h = Some(AxisSizing::Fr(1.));
                        s.align_self = own;
                        if auto_margin {
                            s.margin.start = Length::Auto;
                        }
                        s.overflow_x = Overflow::Clip;
                        s.overflow_y = Overflow::Clip;
                    }),
                )
                .unwrap();
            let child = tree
                .spawn_child(
                    panel,
                    NodeKind::Box,
                    NodeStyle::default().with(|s| s.width = Length::Px(40.)),
                )
                .unwrap();
            let metrics = ViewportMetrics::new([300., 100.]);
            for width in [40., 200.] {
                tree.style_mut(child, |s| s.width = Length::Px(width))
                    .unwrap();
                tree.layout(LayoutPass::new(metrics));
                assert_eq!(
                    tree.layout.caches.contained.contains_key(panel),
                    stretched,
                    "{align:?} {own:?} {auto_margin}"
                );
                assert_eq!(
                    tree.bounds(panel).unwrap().width,
                    if stretched { 300. } else { width }
                );
                tree.clear_dirty();
            }
        }
    }

    #[test]
    fn max_content_flex_basis_item_does_not_contain_child_edits() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.flex_direction = FlexDirection::Row;
                s.width = Length::Px(300.);
                s.height = Length::Px(100.);
            }),
        );
        let panel = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(80.);
                    s.height = Length::Px(24.);
                    s.flex_basis = Length::MaxContent;
                    s.overflow_x = Overflow::Hidden;
                    s.overflow_y = Overflow::Hidden;
                }),
            )
            .unwrap();
        let child = tree
            .spawn_child(
                panel,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(40.);
                    s.height = Length::Px(16.);
                }),
            )
            .unwrap();
        let metrics = ViewportMetrics::new([300., 100.]);
        for width in [40., 160.] {
            tree.style_mut(child, |s| s.width = Length::Px(width))
                .unwrap();
            tree.layout(LayoutPass::new(metrics));
            assert!(!tree.layout.caches.contained.contains_key(panel));
            assert_eq!(tree.bounds(panel).unwrap().width, width);
            tree.clear_dirty();
        }
    }

    #[test]
    fn fraction_panel_with_no_intrinsic_minimum_contains_child_edits() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.flex_direction = FlexDirection::Row;
                s.width = Length::Percent(100.);
                s.height = Length::Percent(100.);
                s.align_items = AlignItems::STRETCH;
            }),
        );
        let panel = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.w = Some(AxisSizing::Fr(1.));
                    s.overflow_x = Overflow::Hidden;
                    s.overflow_y = Overflow::Hidden;
                }),
            )
            .unwrap();
        let child = tree
            .spawn_child(panel, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let metrics = ViewportMetrics::new([300., 100.]);
        tree.layout(LayoutPass::new(metrics));
        assert!(tree.layout.caches.contained.contains_key(panel));
        tree.style_mut(child, |s| s.width = Length::Px(500.))
            .unwrap();
        tree.layout(LayoutPass::new(metrics));
        for (id, bounds) in
            tree.clean_layout_rects(Some(root), metrics, &mut TextLayoutCache::new(), 1.)
        {
            assert_eq!(tree.bounds(id), Some(bounds));
        }
    }

    #[test]
    fn query_reprojection_updates_baseline_dependency_both_ways() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| {
                s.width = Length::Percent(100.);
                s.height = Length::Px(60.);
            }),
        );
        let row = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|s| {
                    s.width = Length::Px(80.);
                    s.height = Length::Px(50.);
                }),
            )
            .unwrap();
        let child = tree
            .spawn_child(row, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let layout = ContainerQueryLayout {
            align_items: Some(AlignItems::BASELINE),
            ..Default::default()
        };
        tree.set_container_query_scope(
            root,
            Some(ContainerQueryScope {
                breakpoints: vec![ContainerBreakpoint {
                    predicate: ContainerPredicate {
                        axis: LayoutAxis::X,
                        comparison: ContainerComparison::AtLeast,
                        threshold: 200.,
                    },
                    and: None,
                }],
                rules: vec![ContainerQueryRule {
                    breakpoint: 0,
                    target: row,
                    priority: 0,
                    layout,
                }],
            }),
        )
        .unwrap();
        for width in [120., 240., 120.] {
            tree.layout(LayoutPass::new(ViewportMetrics::new([width, 60.])));
            assert_eq!(
                tree.container_query_matches(root),
                Some(u8::from(width >= 200.))
            );
            assert_eq!(tree.layout.nodes.baseline_dependency(child), width >= 200.);
        }
    }

    #[test]
    fn scratch_multiline_and_line_limits_exclude_natural_width_reuse() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|s| s.flex_direction = FlexDirection::Column),
        );
        let node = tree
            .spawn_child(root, NodeKind::Text("label".into()), NodeStyle::default())
            .unwrap();
        let mut cache = TextLayoutCache::new();
        cache.register_font_bytes(font_test_data::AHEM);
        tree.set_text_style(
            node,
            Some(TextStyle::default().with(|s| s.font_family = "Ahem".into())),
        )
        .unwrap();
        let mut layout = |tree: &mut UiTree, width| {
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([width, 240.])).with_text(&mut cache, 1.),
            )
        };
        layout(&mut tree, 120.);
        assert!(tree.layout.caches.single_lines.contains_key(node));
        let next = tree.push_scratch_str("a\nlong long long").unwrap();
        assert!(tree.set_node_text_from_scratch(node, next));
        for limit in [Some(1), None] {
            tree.set_node_text_leaf_options(
                node,
                crate::runtime::TextLeafPayload {
                    max_lines: limit.and_then(std::num::NonZeroU16::new),
                    ..Default::default()
                },
            );
            for width in [60., 320., 60.] {
                layout(&mut tree, width);
                assert!(!tree.layout.caches.single_lines.contains_key(node));
            }
        }
    }

    #[test]
    fn a_clean_overlay_pass_does_not_order_the_placement_graph() {
        use crate::behaviors::PlacementTarget;

        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        for _ in 0..100 {
            let root = tree.spawn(NodeKind::Box, NodeStyle::default());
            tree.open_presentation(crate::behaviors::OpenPresentation::surface(
                surface,
                Layer::new(root, LayerKind::Persistent)
                    .with(|layer| layer.placement_target = Some(PlacementTarget::ViewportCenter)),
            ))
            .unwrap();
        }
        let pass = || LayoutPass::new(ViewportMetrics::new([240.0, 180.0]));
        tree.layout(pass());
        let ordered = tree.layout.placement_graph.order_count;
        tree.layout(pass());
        assert_eq!(tree.layout.placement_graph.order_count, ordered);
    }

    #[test]
    fn wrapping_overlay_publishes_only_its_final_layout() -> Result<(), Box<dyn std::error::Error>>
    {
        use crate::behaviors::{
            Curve, FloatingSpec, MeasurementPolicy, OpenPresentation, PlacementPipeline,
            PlacementStep, PlacementTarget, TransitionSpec,
        };

        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        let popup = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(120.0);
                style.flex_wrap = FlexWrap::Wrap;
            }),
        );
        let [first, second] = [(); 2].map(|()| {
            tree.spawn_child(
                popup,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(60.0);
                    style.height = Length::Px(10.0);
                    style.flex_shrink = 0.0;
                }),
            )
        });
        let (first, second) = (first?, second?);
        let mut request =
            OpenPresentation::surface(surface, Layer::new(popup, LayerKind::Persistent));
        let mut floating = FloatingSpec::new(
            PlacementTarget::Point([0.0; 2]),
            AnchorPlacement::BottomStart,
        );
        floating.policy.pipeline = PlacementPipeline::try_from_steps(&[PlacementStep::Size(
            PlacementSize::FIT_AVAILABLE_CROSS,
        )])?;
        floating.measurement = MeasurementPolicy::FitAvailable;
        request.floating = Some(floating);
        tree.open_presentation(request)?;
        let overlay_nodes = [popup, first, second];
        for id in overlay_nodes {
            tree.set_resize_observer(id, true)?;
        }
        let layout = |tree: &mut UiTree, size| {
            let scope = LayoutScope::new(tree, None);
            let mut callbacks = Vec::new();
            tree.track_layout_solves(true);
            tree.with_layout_publication(|tree| {
                layout_surface(
                    tree,
                    (ViewportMetrics::new(size), None),
                    &scope,
                    |_| (SolverSize::ZERO, None),
                    |tree, id| {
                        if overlay_nodes.contains(&id) {
                            callbacks.push((id, tree.local_bounds(id)));
                        }
                    },
                );
            });
            assert_eq!(tree.layout_root_solve_count(popup), 2);
            callbacks.sort_unstable_by_key(|&(id, _)| id);
            callbacks
        };
        let wrapped = Rect::new(0.0, 10.0, 60.0, 10.0);
        let fitted = Rect::new(0.0, 0.0, 80.0, 20.0);

        let first_bounds = Rect::new(0.0, 0.0, 60.0, 10.0);
        let fitted_bounds = [(popup, fitted), (first, first_bounds), (second, wrapped)];
        assert_eq!(
            layout(&mut tree, [80.0, 100.0]),
            fitted_bounds.map(|(id, bounds)| (id, Some(bounds)))
        );
        assert_eq!(tree.local_bounds(second), Some(wrapped));
        assert_eq!(tree.visual_bounds(popup), Some(fitted));
        assert_eq!(tree.drain_resized_nodes(), fitted_bounds);

        tree.set_layout_transition(
            second,
            Some(TransitionSpec {
                duration: 0.2,
                curve: Curve::Linear,
            }),
        );
        tree.clear_dirty();
        let callbacks = layout(&mut tree, [80.0, 120.0]);
        assert!(callbacks.contains(&(second, Some(wrapped))));
        assert_eq!(tree.local_bounds(second), Some(wrapped));
        assert!(tree.flip_state(second).is_none());
        assert!(!tree.dirty_nodes().contains(&second));
        assert!(tree.drain_resized_nodes().is_empty());

        let callbacks = layout(&mut tree, [130.0, 120.0]);
        let unwrapped = Rect::new(60.0, 0.0, 60.0, 10.0);
        assert_eq!(
            callbacks
                .iter()
                .copied()
                .filter(|&(id, _)| id == second)
                .collect::<Vec<_>>(),
            [(second, Some(unwrapped))]
        );
        assert_eq!(tree.local_bounds(second), Some(unwrapped));
        assert_eq!(
            tree.drain_resized_nodes(),
            vec![
                (popup, Rect::new(0.0, 0.0, 120.0, 10.0)),
                (second, unwrapped)
            ]
        );
        Ok(())
    }

    #[test]
    fn clean_layout_preserves_the_raw_placement_of_a_revoked_domain_hit() {
        use crate::{
            SeatId,
            behaviors::{PortalClip, PortalModal},
        };

        let mut tree = UiTree::new();
        let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
        let style = NodeStyle::default().with(|style| {
            style.width = Length::Px(80.0);
            style.height = Length::Px(30.0);
        });
        let panel = tree
            .spawn_child(surface, NodeKind::Box, style.clone())
            .unwrap();
        let popup = tree.spawn_child(panel, NodeKind::Box, style).unwrap();
        let metrics = ViewportMetrics::new([240.0, 180.0]);
        tree.layout(LayoutPass::new(metrics));
        let host = tree
            .capture_portal_host(surface, panel, PortalClip::Panel, PortalModal::Local)
            .unwrap();
        let registration = tree
            .register_domain_hit(host, panel, 1_i64.into(), 1, Rect::new(9.0, 5.0, 7.0, 3.0))
            .unwrap();
        tree.open_presentation(
            crate::behaviors::OpenPresentation::portal_panel(
                host,
                Layer::new(popup, LayerKind::Persistent),
                tree.capture_presentation_seat(SeatId::PRIMARY),
            )
            .with_source(crate::behaviors::PresentationSource::DomainHit(
                &registration.hit(),
            )),
        )
        .unwrap();
        tree.layout(LayoutPass::new(metrics));
        let placed = tree.layer_placement(popup).unwrap();
        assert_eq!(
            tree.stored_placement_status(popup),
            Some(PlacementStatus::Placed(placed))
        );
        drop(registration);
        assert_eq!(tree.opening_id(popup), None);
        assert!(!tree.portal_is_live(popup));

        let snapshot = |tree: &UiTree| {
            (
                tree.layer_placement(popup),
                tree.stored_placement_status(popup),
                tree.layer_projections.get(popup).copied(),
                tree.visual_bounds(popup),
            )
        };
        let before = snapshot(&tree);
        assert_eq!(before.0, Some(placed));
        assert!(before.2.is_some());
        tree.clean_layout_rects(Some(surface), metrics, &mut TextLayoutCache::new(), 1.0);
        assert_eq!(snapshot(&tree), before);
        tree.layout(LayoutPass::new(metrics));
        assert!(!tree.layers.contains(popup));
    }

    #[test]
    fn split_scope_revisits_an_old_probe_after_the_lead_width_changes() {
        use taffy::{LayoutInput, LayoutPartialTree, RequestedAxis, RunMode, SizingMode};

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let lead = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.set_split_scope(
            root,
            Some(SplitScopeConfig {
                ratio: 0.5,
                min_split: 0.0,
                max_split: f32::INFINITY,
                min_field: 0.0,
                leaf_min: 0.0,
            }),
        )
        .unwrap();
        tree.set_split_lead(lead, true).unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([80.0, 40.0])));

        let layout = &mut tree.layout;
        let mut measure = |input,
                           _: LeafProbe<'_>,
                           style: &SolverStyle,
                           calc: &dyn Fn(CalcHandle, f32) -> f32| {
            compute_leaf_layout(input, style, calc, |_, _| SolverSize {
                width: 3.0,
                height: 8.0,
            })
        };
        let mut solve = Solve {
            native_text: false,
            nodes: &mut layout.nodes,
            children: &layout.children,
            flattened: &layout.flattened,
            styles: &mut layout.styles,
            root,
            split: &mut layout.split,
            queries: &mut layout.queries,
            relative: &mut layout.relative,
            viewport: ViewportMetrics::new([80.0, 40.0]),
            scale_factor: 1.0,
            root_sizing: &layout.root_sizing,
            active_split_frame: None,
            kinds: &tree.kinds,
            flags: &tree.styles.flags,
            authored: &tree.styles,
            active_axes: [true; 2],
            active_cell: None,
            active_grid_auto_fit: false,
            grid_repeat_budgets: Default::default(),
            layout_calcs: &tree.styles.calcs,
            natural_node: None,
            natural_boxes: &mut layout.reveal_natural_boxes,
            query_paddings: smallvec::SmallVec::new(),
            caches: &mut layout.caches,
            changed: &mut layout.changed,
            scroll_modes: &tree.styles.scroll_modes,
            scroll_content_extents: &tree.scroll_content_extents,
            gutter_changes: None,
            measure: &mut measure,
            a11y_changes: &mut tree.a11y_changes,
            overlay_scroll_geometry: None,
            work: solve::LayoutWork::default(),
        };
        let probe_input = |width, run_mode| LayoutInput {
            known_dimensions: SolverSize {
                width: Some(width),
                height: None,
            },
            known_dimensions_are_definite: SolverSize {
                width: true,
                height: true,
            },
            available_space: SolverSize {
                width: SolverSpace::Definite(width),
                height: SolverSpace::MaxContent,
            },
            sizing_mode: SizingMode::InherentSize,
            axis: RequestedAxis::Both,
            run_mode,
            ..LayoutInput::HIDDEN
        };
        for width in [
            80.0, 160.0, 80.0, 90.0, 100.0, 110.0, 120.0, 130.0, 140.0, 150.0, 160.0, 80.0,
        ] {
            let output = solve
                .compute_child_layout(taffy_id(root), probe_input(width, RunMode::ComputeSize));
            assert_eq!(output.size.width, width);
            assert_eq!(
                solve
                    .styles
                    .split_lead_style(lead)
                    .unwrap()
                    .size
                    .width
                    .dimension(),
                length(width / 2.0)
            );
        }
        let allocations = allocation_counter::measure(|| {
            solve.compute_child_layout(taffy_id(root), probe_input(80.0, RunMode::ComputeSize));
        });
        assert_eq!(allocations.count_total, 0);
        solve.compute_child_layout(taffy_id(root), probe_input(80.0, RunMode::PerformLayout));
        assert_eq!(solve.nodes[lead].measured.size.width, 40.0);
    }

    #[test]
    fn layout_exclusion_keeps_snapshot_geometry_and_removes_its_split_prefix() {
        let mut tree = UiTree::new();
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(200.0);
                style.height = Length::Px(40.0);
            }),
        );
        let bridge = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.display = Display::Contents;
                }),
            )
            .unwrap();
        let snapshot = tree
            .spawn_child(
                bridge,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(40.0);
                    style.height = Length::Px(20.0);
                }),
            )
            .unwrap();
        let lead = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let field = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        tree.set_split_scope(
            root,
            Some(SplitScopeConfig {
                ratio: 0.5,
                min_split: 0.0,
                max_split: f32::INFINITY,
                min_field: 0.0,
                leaf_min: 0.0,
            }),
        )
        .unwrap();
        tree.set_split_lead(lead, true).unwrap();
        let metrics = ViewportMetrics::new([200.0, 40.0]);
        tree.layout(LayoutPass::new(metrics));
        let frozen = tree.local_bounds(snapshot);
        assert_eq!(tree.bounds(lead).unwrap().width, 60.0);

        tree.exclude_exiting_snapshot_from_layout(bridge);
        tree.exclude_exiting_snapshot_from_layout(snapshot);
        tree.reorder_children(root, &[bridge, field, lead]).unwrap();
        tree.style_mut(snapshot, |style| style.width = Length::Px(70.0))
            .unwrap();
        tree.layout(LayoutPass::new(metrics));
        assert_eq!(tree.local_bounds(snapshot), frozen);
        assert_eq!(tree.bounds(lead).unwrap().width, 100.0);
        assert_eq!(tree.bounds(lead).unwrap().x, 0.0);

        tree.restore_exiting_snapshot_to_layout(bridge);
        tree.restore_exiting_snapshot_to_layout(snapshot);
        tree.layout(LayoutPass::new(metrics));
        assert_eq!(tree.bounds(snapshot).unwrap().width, 70.0);
        assert_eq!(tree.bounds(lead).unwrap().width, 30.0);
    }

    #[test]
    fn post_walk_skips_stable_branches_and_updates_descendants_of_moved_nodes() {
        let mut tree = UiTree::new();
        let fixed = |width, height| {
            NodeStyle::default().with(|style| {
                style.width = Length::Px(width);
                style.height = Length::Px(height);
            })
        };
        let root = tree.spawn(NodeKind::Box, fixed(200.0, 100.0));
        let stable = tree
            .spawn_child(root, NodeKind::Box, fixed(80.0, 20.0))
            .unwrap();
        for _ in 0..32 {
            tree.spawn_child(stable, NodeKind::Box, fixed(2.0, 2.0))
                .unwrap();
        }
        let moved = tree
            .spawn_child(root, NodeKind::Box, fixed(50.0, 30.0))
            .unwrap();
        let descendant = tree
            .spawn_child(moved, NodeKind::Box, fixed(5.0, 8.0))
            .unwrap();
        let metrics = ViewportMetrics::new([200.0, 100.0]);
        tree.layout(LayoutPass::new(metrics));
        assert_eq!(tree.bounds(descendant).unwrap().x, 80.0);

        tree.style_mut(moved, |style| style.inset.start = Length::Px(7.0))
            .unwrap();
        let mut visited = Vec::new();
        let scope = LayoutScope::new(&tree, None);
        layout_surface(
            &mut tree,
            (metrics, None),
            &scope,
            |_| (SolverSize::ZERO, None),
            |_, id| visited.push(id),
        );
        assert_eq!(
            tree.bounds(descendant),
            Some(Rect::new(87.0, 0.0, 5.0, 8.0))
        );
        visited.sort_unstable();
        assert_eq!(visited, [root, moved]);

        tree.set_text(descendant, "edited").unwrap();
        visited.clear();
        layout_surface(
            &mut tree,
            (metrics, None),
            &scope,
            |_| (SolverSize::ZERO, None),
            |_, id| visited.push(id),
        );
        assert_eq!(visited, [descendant]);
    }

    #[test]
    fn clean_layout_measures_anchor_width_before_the_live_layout_catches_up() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let anchor = tree
            .spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.width = Length::Px(16.0);
                    style.height = Length::Px(16.0);
                }),
            )
            .unwrap();
        tree.node_mut(anchor)
            .unwrap()
            .set_transform(Transform2d {
                scale: [2.0, 1.0],
                ..Default::default()
            })
            .unwrap();
        let popup = tree.spawn(NodeKind::Box, NodeStyle::default());
        tree.open_presentation(crate::behaviors::OpenPresentation::surface(
            root,
            Layer::new(popup, LayerKind::Popover).with(|layer| {
                layer.anchor = Some(anchor);
                layer.placement = Some(Placement::default());
                layer.placement_size = PlacementSize::MATCH_ANCHOR_WIDTH;
            }),
        ))
        .unwrap();
        let metrics = ViewportMetrics::new([160.0, 80.0]);
        tree.layout(LayoutPass::new(metrics));
        let previous = tree.local_bounds(popup).unwrap();
        assert_eq!(previous.width, 32.0);

        tree.style_mut(anchor, |style| style.width = Length::Px(40.0))
            .unwrap();
        let mut text = TextLayoutCache::new();
        let clean = tree.clean_layout_rects(Some(root), metrics, &mut text, 1.0);
        let expected = clean.into_iter().find(|(id, _)| *id == popup).unwrap().1;
        assert_eq!(expected.width, 80.0);
        assert_eq!(tree.local_bounds(popup), Some(previous));

        tree.layout(LayoutPass::new(metrics));
        assert_eq!(tree.local_bounds(popup), Some(expected));
    }
}
