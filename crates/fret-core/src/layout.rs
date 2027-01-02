//! Incremental layout with a persistent Taffy mirror and per-solve leaf measurements.

mod alignment;
mod bounds;
mod cache;
mod calc;
#[cfg(any(test, feature = "test-support"))]
mod clean;
mod geometry;
mod grid;
pub mod logical_axis;
mod measure;
mod node;
mod overlay;
mod pass;
mod presentation;
mod query;
pub(crate) mod scroll;
mod solve;
mod split;
mod state;
mod style;
mod surface;
mod sync;
#[cfg(test)]
mod tests;

use crate::behaviors::{LayerStack, PlacementSide};
use crate::runtime::finite_non_negative;
use crate::text::{
    FirstLine, ResolvedTextStyle, TextBlock, TextContent, TextLayoutCache, TextPresentation,
};
use crate::tree::style::StyleColumns;
use crate::tree::{NodeId, NodeKind, NodeLinks, UiTree, accessors, records};
use crate::{OccupantId, SurfaceMapping};
use bitflags::bitflags;
use calc::LengthContext;
use fret_render::{FontScope, Rect, UiSurface};
use measure::intrinsic_caps;
use node::ParentPlacement;
use overlay::PlacementGraph;
use query::ContainerQueries;
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};
use slotmap::{SlotMap, SparseSecondaryMap};
use solve::{
    Children, LayoutCaches, LayoutFlags, LayoutNodes, ResolvedStyles, RevealBox, ScrollGeometry,
    cap_sizes, children_of,
};
use split::SplitState;
#[cfg(test)]
use surface::publish_layout;
use taffy::geometry::{Point, Size as SolverSize};
use taffy::prelude::Style;
use taffy::style::{CalcHandle, Contain, Dimension, LengthPercentageAuto};
use taffy::{AvailableSpace as SolverSpace, FlexDirection as SolverFlexDirection, MaybeResolve};

pub use crate::runtime::{AxisSizing, ContainerTopology, DisplayMode, LayoutAxis};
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
pub(crate) use grid::{parse_auto_tracks, parse_grid_placement, parse_grid_tracks};
pub(crate) use node::SizingSlots;
pub use overlay::{AnchorPlacement, AnchorPlacementSpec};
pub(crate) use overlay::{PlacementDependencies, normalize_anchor_offset};
pub use query::{
    ContainerBreakpoint, ContainerComparison, ContainerPredicate, ContainerQueryLayout,
    ContainerQueryRule, ContainerQueryScope,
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
    pub(crate) offset: f32,
    pub(crate) edge: PlacementSide,
}

impl ArrowLayout {
    /// Positions an arrow along the specified edge.
    pub const fn new(offset: f32, edge: PlacementSide) -> Self {
        Self { offset, edge }
    }

    /// Logical pixels along the edge, measured from the left or top of the popup.
    pub const fn offset(&self) -> f32 {
        self.offset
    }

    /// The popup edge facing the anchor. `Above` is the top edge and `Below` is the bottom.
    pub const fn edge(&self) -> PlacementSide {
        self.edge
    }
}

/// Resolved CSS boxes in surface coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxModel {
    pub(crate) margin: Rect,
    pub(crate) border: Rect,
    pub(crate) padding: Rect,
    pub(crate) content: Rect,
}

impl BoxModel {
    /// Records the boxes from outermost to innermost.
    pub const fn new(margin: Rect, border: Rect, padding: Rect, content: Rect) -> Self {
        Self {
            margin,
            border,
            padding,
            content,
        }
    }

    /// Outer rectangle including margins.
    pub const fn margin(&self) -> Rect {
        self.margin
    }

    /// Rectangle extending to the outside edge of the border.
    pub const fn border(&self) -> Rect {
        self.border
    }

    /// Rectangle inside the border, including padding.
    pub const fn padding(&self) -> Rect {
        self.padding
    }

    /// Rectangle available for content inside padding.
    pub const fn content(&self) -> Rect {
        self.content
    }

    /// Returns the boxes from outermost to innermost.
    pub fn rects(self) -> [Rect; 4] {
        [self.margin, self.border, self.padding, self.content]
    }
}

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
        pub(crate) size: [f32; 2],
        pub(crate) safe_area: Edges<f32>,
        pub(crate) root_font_size: f32,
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
    /// Width and height of the presenting viewport in logical pixels.
    pub const fn size(&self) -> [f32; 2] {
        self.size
    }

    /// Insets from the four viewport edges in logical pixels.
    pub const fn safe_area(&self) -> Edges<f32> {
        self.safe_area
    }

    /// Reference font size in logical pixels used to resolve `rem`.
    pub const fn root_font_size(&self) -> f32 {
        self.root_font_size
    }

    /// Sets the size, replacing negative or non-finite extents with zero.
    #[must_use]
    pub const fn with_size(mut self, [width, height]: [f32; 2]) -> Self {
        self.size = [finite_non_negative(width), finite_non_negative(height)];
        self
    }

    /// Sets logical insets, replacing negative or non-finite values with zero.
    #[must_use]
    pub const fn with_safe_area(mut self, safe_area: Edges<f32>) -> Self {
        self.safe_area = Edges {
            left: finite_non_negative(safe_area.left),
            right: finite_non_negative(safe_area.right),
            top: finite_non_negative(safe_area.top),
            bottom: finite_non_negative(safe_area.bottom),
        };
        self
    }

    /// Sets the logical pixel size used to resolve `rem`, falling back to the default root font.
    #[must_use]
    pub const fn with_root_font_size(mut self, root_font_size: f32) -> Self {
        self.root_font_size = if root_font_size.is_finite() && root_font_size > 0.0 {
            root_font_size
        } else {
            DEFAULT_ROOT_FONT_SIZE
        };
        self
    }

    fn normalized(self) -> Self {
        self.with_size(self.size)
            .with_safe_area(self.safe_area)
            .with_root_font_size(self.root_font_size)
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

    /// Resolves an authored non-percent [`Length`] into logical pixels using this viewport's
    /// dimensions, safe-area insets, and root font size.
    pub fn resolve_length(&self, length: Length) -> Option<f32> {
        let [width, height] = self.size;
        let px = match length {
            Length::Px(px) => px,
            Length::Rem(rem) => rem * self.root_font_size,
            Length::Vw(part) => width * part / 100.0,
            Length::Vh(part) => height * part / 100.0,
            Length::Vmin(part) => width.min(height) * part / 100.0,
            Length::Vmax(part) => width.max(height) * part / 100.0,
            Length::SafeInset(edge, extra) => {
                let inset = match edge {
                    SafeEdge::Top => self.safe_area.top,
                    SafeEdge::Right => self.safe_area.right,
                    SafeEdge::Bottom => self.safe_area.bottom,
                    SafeEdge::Left => self.safe_area.left,
                    SafeEdge::InlineStart | SafeEdge::InlineEnd => return None,
                };
                inset + extra
            }
            Length::Percent(_)
            | Length::Auto
            | Length::Calc(_)
            | Length::MinContent
            | Length::MaxContent => return None,
        };
        px.is_finite().then_some(px)
    }

    /// Resolves a host-bound [`crate::UiValue`] carrying either a [`Length`] or an encoded
    /// [`CalcLengths`] program into logical pixels using this viewport.
    pub fn resolve_length_value(&self, value: &crate::UiValue) -> Option<f32> {
        if let Some(decoded) = CalcLengths::decode_program(value) {
            let mut ops = smallvec::SmallVec::<[CalcOp; 16]>::new();
            for op in decoded {
                if matches!(op, CalcOp::Length(Length::Percent(_))) {
                    return None;
                }
                ops.push(op);
            }
            return CalcLengths::resolve_program(&ops, *self, 0.0).filter(|px| px.is_finite());
        }
        self.resolve_length(value.length()?)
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
    query_boxes: Vec<(NodeId, solve::QueryBox)>,
    placement_graph: PlacementGraph,
    placing: Option<bool>,
    placement_scope: Option<NodeId>,
    placement_work: FxHashMap<NodeId, PlacementWork>,
    publication: Option<presentation::LayoutPublication>,
    solve_counts: Option<FxHashMap<NodeId, usize>>,
    gutter_changes: FxHashMap<NodeId, [bool; 2]>,
    roots: FxHashSet<NodeId>,
    pending: FxHashMap<NodeId, PendingLayout>,
    sync_work: sync::SyncWork,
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

#[derive(Debug, Default, Clone, Copy)]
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
    /// [`DirtyFlags::LAYOUT`](crate::DirtyFlags::LAYOUT) when external measurement inputs change.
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
