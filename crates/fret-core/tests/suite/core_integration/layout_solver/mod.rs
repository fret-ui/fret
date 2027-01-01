mod allocations;
mod containers;
mod direction;
mod placement;
mod projection;
mod provenance;
mod queries_and_splits;
mod sizing;
mod surfaces;
mod visibility;

use allocation_counter::measure;
use fret_core::behaviors::{
    FallbackStrategy, FloatingSpec, Layer, LayerKind, MeasurementPolicy, OpenPresentation,
    OpeningId, PlacementPipeline, PlacementSide, PlacementSize, PlacementStatus, PlacementStep,
    PlacementTarget, PortalClip, PortalModal, PresentationUpdate,
};
use fret_core::input::SeatId;
use fret_core::layout::{
    AlignItems, AnchorPlacement, AnchorPlacementSpec, AvailableSpace, AxisSizing,
    ContainerBreakpoint, ContainerComparison, ContainerPredicate, ContainerQueryLayout,
    ContainerQueryRule, ContainerQueryScope, ContainerTopology, DisplayMode, EdgeInsets, GridTrack,
    LayoutAxis, LayoutDirection, LayoutPass, Length, Overflow, RootSizing, Size, ViewportMetrics,
};
use fret_core::paint::{PaintCache, extract_draw_list};
use fret_core::runtime::{
    AUTO_TRACK_SLICE, CLAMPED_FIT_TRACK_SLICE, MINMAX_ZERO_FR1_TRACK_SLICE, SplitScopeConfig,
    single_cell_track,
};
use fret_core::semantics::{SemanticsFlags, SemanticsNode, SemanticsRole};
use fret_core::text::{ResolvedTextStyle, TextLayoutCache};
use fret_core::{Direction, NodeId, NodeKind, NodeStyle, Transform2d, TreeError, UiTree, UiValue};
use fret_render::{Color, Corners, DrawCmd, DrawList, Rect, SurfaceMapping};

use AxisSizing::{Auto, Fit, Fr};
use ContainerTopology::{Col, Flow, Frame, Grid, Row, Stack};
use Length::Px;

fn topology(topology: ContainerTopology, w: AxisSizing, h: AxisSizing) -> NodeStyle {
    NodeStyle::default().with(|style| {
        style.topology = Some(topology);
        style.w = Some(w);
        style.h = Some(h);
    })
}

fn fixed(w: f32, h: f32) -> NodeStyle {
    NodeStyle::default().with(|style| {
        style.w = Some(AxisSizing::Length(Px(w)));
        style.h = Some(AxisSizing::Length(Px(h)));
    })
}

fn child(tree: &mut UiTree, parent: NodeId, style: NodeStyle) -> NodeId {
    tree.spawn_child(parent, NodeKind::Box, style).unwrap()
}

fn pass<'a>(w: f32, h: f32) -> LayoutPass<'a> {
    LayoutPass::new(ViewportMetrics::new([w, h]))
}

fn geometry(tree: &UiTree, id: NodeId) -> Rect {
    tree.bounds(id).unwrap()
}

fn bottom_start_floating(target: PlacementTarget, steps: &[PlacementStep]) -> FloatingSpec {
    let mut spec = FloatingSpec::new(target, AnchorPlacement::BottomStart);
    spec.policy.pipeline = PlacementPipeline::try_from_steps(steps).unwrap();
    spec
}

fn query_layout(configure: impl FnOnce(&mut ContainerQueryLayout)) -> ContainerQueryLayout {
    let mut layout = ContainerQueryLayout::default();
    configure(&mut layout);
    layout
}

fn query(
    comparison: ContainerComparison,
    threshold: f32,
    target: NodeId,
    layout: ContainerQueryLayout,
) -> ContainerQueryScope {
    ContainerQueryScope {
        breakpoints: vec![ContainerBreakpoint {
            predicate: ContainerPredicate {
                axis: LayoutAxis::X,
                comparison,
                threshold,
            },
            and: None,
        }],
        rules: vec![ContainerQueryRule {
            breakpoint: 0,
            priority: 0,
            target,
            layout,
        }],
    }
}

fn portal_fixture() -> (UiTree, NodeId, NodeId, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, topology(Stack, Fr(1.0), Fr(1.0)));
    let panel = child(
        &mut tree,
        surface,
        topology(
            Stack,
            AxisSizing::Length(Px(150.)),
            AxisSizing::Length(Px(108.)),
        )
        .with(|s| {
            s.offset_x = Some(Px(20.));
            s.offset_y = Some(Px(10.));
        }),
    );
    let anchor = child(
        &mut tree,
        panel,
        fixed(30., 20.).with(|s| {
            s.offset_x = Some(Px(70.));
            s.offset_y = Some(Px(50.));
        }),
    );
    let overlay = child(
        &mut tree,
        panel,
        fixed(20., 12.).with(|s| s.background = Color::WHITE),
    );
    (tree, surface, panel, anchor, overlay)
}

fn open_reference_visibility_popup(
    tree: &mut UiTree,
    surface: NodeId,
    panel: Option<NodeId>,
    layer: Layer,
    anchor: NodeId,
) -> OpeningId {
    let mut request = if let Some(panel) = panel {
        let host = tree
            .capture_portal_host(surface, panel, PortalClip::Panel, PortalModal::Local)
            .unwrap();
        OpenPresentation::portal_panel(host, layer, tree.capture_presentation_seat(SeatId::PRIMARY))
    } else {
        OpenPresentation::surface(surface, layer)
    };
    request.floating = Some(bottom_start_floating(
        PlacementTarget::Anchor(anchor),
        &[PlacementStep::Hide],
    ));
    tree.open_presentation(request).unwrap()
}
