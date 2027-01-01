//! Resolve authored lengths and project style columns into solver inputs.

use super::calc::LengthContext;
use super::node::ParentPlacement;
use super::query::ContainerQueries;
use super::solve::LayoutNode;
use super::solve::style::{GridTracks, SolverStyle};
use super::{
    AlignItems, AlignSelf, AxisSizing, ContainerQueryLayout, ContainerTopology, Direction, Display,
    EdgeInsets, Edges, FlexDirection, GridTrack, InlineEdgePrecedence, JustifySelf, LayoutAxis,
    Length, Line, Overflow, Position, SafeEdge, ScrollMode, TrackSize, UnitFlags, ViewportMetrics,
    grid, node,
};
use crate::runtime::{finalize_child_placement, project_axis_to_taffy};
use crate::tree::style::StyleColumns;
use crate::tree::{NodeId, UiTree};
use fret_render::Rect;
use std::cell::Cell;
use std::sync::Arc;
use taffy::geometry::{Point, Rect as SolverEdges, Size as SolverSize};
use taffy::prelude::{Style, auto, length};
use taffy::style::{Contain, Dimension, LengthPercentage, LengthPercentageAuto};

impl UiTree {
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

    pub(super) fn resolve_length(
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

    pub(super) fn to_taffy<T: From<LengthPercentage>>(
        self,
        context: LengthContext<'_>,
        automatic: T,
    ) -> T {
        self.to_taffy_clamped(context, automatic, false)
    }

    pub(super) fn to_taffy_non_negative<T: From<LengthPercentage>>(
        self,
        context: LengthContext<'_>,
        automatic: T,
    ) -> T {
        self.to_taffy_clamped(context, automatic, true)
    }

    pub(super) fn dimension(self, context: LengthContext<'_>) -> Dimension {
        match self {
            Self::MinContent => Dimension::min_content(),
            Self::MaxContent => Dimension::max_content(),
            _ => self.to_taffy_non_negative(context, Dimension::auto()),
        }
    }
}

impl SolverStyle {
    pub(super) fn from_layout(style: Style, shared_tracks: Option<Arc<GridTracks>>) -> Self {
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

    pub(super) fn axis_sizing(
        &self,
        id: NodeId,
        query: ContainerQueryLayout,
    ) -> [Option<AxisSizing>; 2] {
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

    pub(super) fn layout_aspect_ratio(&self, id: NodeId) -> Option<f32> {
        self.aspect_ratio(id)
            .copied()
            .filter(|ratio| ratio.is_finite() && *ratio > 0.0)
            .map(|ratio| ratio.clamp(node::LIMIT.recip(), node::LIMIT))
    }

    pub(super) fn flex_axis(&self, id: NodeId, query: ContainerQueryLayout) -> FlexDirection {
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

    pub(super) fn parent_placement(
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

    fn project_padding(
        &self,
        id: NodeId,
        context: LengthContext<'_>,
        padding: Option<EdgeInsets>,
    ) -> SolverEdges<LengthPercentage> {
        let order = self.inline_edge_precedence(id).copied().unwrap_or_default()[0];
        padding
            .or_else(|| self.padding(id).copied())
            .unwrap_or(EdgeInsets::ZERO)
            .physical(context.direction, order)
            .map(|value| value.to_taffy_non_negative(context, length(0.)))
            .into_solver()
    }

    pub(super) fn project_query_padding(
        &self,
        id: NodeId,
        queries: &mut ContainerQueries,
        viewport: ViewportMetrics,
        entry: &mut LayoutNode,
    ) -> UnitFlags {
        if !queries.has_self_padding(id) {
            return UnitFlags::empty();
        }
        let units = Cell::default();
        let context = LengthContext {
            viewport,
            direction: entry.direction.unwrap_or_default(),
            units: &units,
            calcs: self.calc_lengths(id).map(|table| (id, table)),
        };
        let padding = self
            .project_padding(id, context, queries.value(id).padding)
            .map(Into::into);
        queries.set_inner_padding(id, padding);
        entry.include_padding_dependencies(padding);
        units.get()
    }

    pub(super) fn to_taffy(
        &self,
        (id, previous): (NodeId, &SolverStyle),
        direction: Direction,
        viewport: ViewportMetrics,
        auto_gutters: [bool; 2],
        parent: ParentPlacement,
        queries: &ContainerQueries,
    ) -> (Style, UnitFlags, Option<Arc<GridTracks>>) {
        let query = queries.value(id);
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
        let [_, margin_order, inset_order, _] =
            self.inline_edge_precedence(id).copied().unwrap_or_default();
        let [left, right, top, bottom] = self
            .layout_border(id, direction)
            .0
            .map(|px| node::solver_length(px, true));
        let axes = self.axis_sizing(id, query);
        let ratio = self.layout_aspect_ratio(id);
        let preferred = [width, height];
        let automatic = [0, 1].map(|axis| {
            axes[axis].map_or(preferred[axis] == Length::Auto, |s| s == AxisSizing::Auto)
        });
        let explicit = [self.justify_self(id).copied(), layout.align_self];
        let ratio_axis = [0, 1].map(|axis| {
            let other = 1 - axis;
            // Grid commits stretched item sizes before the child callback.
            // Let an explicit stretch drive the weaker inherited auto axis.
            let mixed_stretch = parent.main_axis.is_none()
                && layout.position != Position::Absolute
                && automatic[other]
                && parent.stretch[axis]
                && explicit[other] == Some(AlignItems::STRETCH)
                && explicit[axis].is_none_or(|align| align == AlignItems::NORMAL);
            ratio.is_some()
                && automatic[axis]
                && (mixed_stretch
                    || axes[other].map_or(preferred[other] != Length::Auto, |s| {
                        s.is_extrinsic(true, |_| false)
                    }))
        });
        let mut style = Style {
            size,
            direction: direction.to_taffy(),
            min_size,
            max_size,
            // Flex and grid read the child's ratio before calling compute_child_layout.
            // Let that callback supply the clamped size of an aspect-ratio-derived axis.
            aspect_ratio: None,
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
            padding: self.project_padding(id, context, queries.ancestor_padding(id)),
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
                let min = if axis == LayoutAxis::X {
                    &mut style.min_size.width
                } else {
                    &mut style.min_size.height
                };
                if min.is_auto() {
                    *min = zero;
                }
                if parent.main_axis != Some(axis) {
                    let align = if parent.main_axis.is_none() && axis == LayoutAxis::X {
                        &mut style.justify_self
                    } else {
                        &mut style.align_self
                    };
                    if align.is_none_or(|align| align == taffy::AlignSelf::NORMAL) {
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

    pub(super) fn solver_overflow(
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
