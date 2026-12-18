use fret_core::behaviors::scope::ScopeRecord;
use fret_core::behaviors::{
    DismissAttempt, FloatingSpec, Layer, LayerKind, OpenPresentation, OpeningId, PlacementStatus,
    PlacementTarget, PortalClip, PortalHost, PortalModal, PresentationDestination,
};
use fret_core::layout::{
    AnchorPlacement, AnchorPlacementSpec, AxisSizing, ContainerTopology, LayoutPass, Length,
    RootSizing, ViewportMetrics,
};
use fret_core::paint::{PaintCache, extract_draw_list};
use fret_core::text::TextLayoutCache;
use fret_core::{
    ActiveInputDevice, DirtyFlags, FocusMode, InputEvent, NodeId, NodeKind, NodeStyle, SeatId,
    Transform2d, UiAction, UiTree,
};
use fret_render::{Color, DrawCmd, DrawList};

pub(super) const VIEW: [f32; 2] = [240.0, 180.0];

pub(super) fn pass<'a>(surface: NodeId) -> LayoutPass<'a> {
    LayoutPass::new(ViewportMetrics::new(VIEW)).for_root(surface, RootSizing::Surface)
}

pub(super) fn full_pass() -> LayoutPass<'static> {
    LayoutPass::new(ViewportMetrics::new(VIEW))
}

pub(super) fn fixed([x, y, width, height]: [f32; 4]) -> NodeStyle {
    use AxisSizing::Fixed;
    use Length::Px;
    NodeStyle::default().with(|style| {
        style.topology = Some(ContainerTopology::Stack);
        style.w = Some(Fixed(Px(width)));
        style.h = Some(Fixed(Px(height)));
        style.offset_x = Some(Px(x));
        style.offset_y = Some(Px(y));
        style.focus_mode = FocusMode::All;
    })
}

pub(super) fn child(tree: &mut UiTree, parent: NodeId, rect: [f32; 4]) -> NodeId {
    tree.spawn_child(parent, NodeKind::Box, fixed(rect))
        .unwrap()
}

pub(super) fn surface(tree: &mut UiTree) -> NodeId {
    tree.spawn(NodeKind::Box, fixed([0.0, 0.0, VIEW[0], VIEW[1]]))
}

pub(super) fn host(tree: &UiTree, surface: NodeId, panel: NodeId) -> PortalHost {
    tree.capture_portal_host(surface, panel, PortalClip::Surface, PortalModal::Local)
        .unwrap()
}

pub(super) fn overlay(tree: &UiTree, host: PortalHost, layer: Layer) -> OpenPresentation<'static> {
    OpenPresentation::portal_overlay(host, layer, tree.capture_presentation_seat(SeatId::PRIMARY))
}

pub(super) fn anchor_spec(target: NodeId, placement: AnchorPlacement) -> AnchorPlacementSpec {
    AnchorPlacementSpec {
        target,
        placement,
        offset: [0.0; 2],
        flip: false,
        clamp_to_viewport: false,
    }
}

pub(super) fn floating(target: NodeId) -> FloatingSpec {
    FloatingSpec::new(
        PlacementTarget::Anchor(target),
        AnchorPlacement::BottomStart,
    )
}

pub(super) fn floating_layer(
    surface: NodeId,
    layer: Layer,
    spec: FloatingSpec,
) -> OpenPresentation<'static> {
    let mut request = OpenPresentation::surface(surface, layer);
    request.floating = Some(spec);
    request
}

pub(super) fn positioned_layer(root: NodeId, kind: LayerKind, target: PlacementTarget) -> Layer {
    Layer::new(root, kind).with(|layer| layer.placement_target = Some(target))
}

pub(super) fn anchored_popup(tree: &mut UiTree, surface: NodeId) -> (NodeId, NodeId) {
    let anchor = child(tree, surface, [20.0, 20.0, 30.0, 10.0]);
    let popup = child(tree, surface, [0.0, 0.0, 16.0, 12.0]);
    tree.open_presentation(floating_layer(
        surface,
        Layer::new(popup, LayerKind::Persistent),
        floating(anchor),
    ))
    .unwrap();
    (anchor, popup)
}

pub(super) fn move_node(tree: &mut UiTree, node: NodeId, translate: [f32; 2]) {
    assert!(
        tree.node_mut(node)
            .unwrap()
            .set_transform(Transform2d {
                translate,
                ..Default::default()
            })
            .unwrap()
    );
}

pub(super) fn receipt(tree: &mut UiTree, surface: NodeId, seat: SeatId) -> DismissAttempt {
    assert!(
        tree.dispatch(
            surface,
            InputEvent::Cancel {
                seat,
                device: ActiveInputDevice::Gamepad
            },
            Default::default()
        )
        .consumed
    );
    let attempt = tree.drain_dismiss_attempts().next().unwrap();
    assert_eq!((attempt.surface, attempt.seat), (surface, seat));
    attempt
}

pub(super) fn managed(root: NodeId, kind: LayerKind) -> Layer {
    Layer::new(root, kind).with(|layer| {
        layer.managed_dismissal = true;
        layer.dismiss_on_escape = true;
        layer.dismiss_on_backdrop = true;
    })
}

pub(super) fn paint_fills(tree: &UiTree, surface: NodeId, fill: Color) -> usize {
    let mut draw = DrawList::new();
    extract_draw_list(
        tree,
        surface,
        &mut TextLayoutCache::new(),
        &mut PaintCache::new(),
        1.0,
        &mut draw,
    );
    draw.commands()
        .iter()
        .filter(|command| matches!(command, DrawCmd::SdfQuad { fill: color, .. } if *color == fill))
        .count()
}

#[derive(Debug, PartialEq)]
pub(super) struct Snapshot {
    paint: Vec<Layer>,
    scopes: Vec<ScopeRecord>,
    scope_count: usize,
    openings: Vec<(
        Option<OpeningId>,
        Option<PlacementStatus>,
        Option<PresentationDestination>,
    )>,
    child_counts: Vec<usize>,
    focus: Vec<(SeatId, NodeId, u64)>,
    dirty: Vec<(NodeId, DirtyFlags)>,
    actions: Vec<UiAction>,
    dismissal: Vec<(Option<u64>, bool)>,
    placement_revision: u64,
    layout_revision: u64,
}

pub(super) fn snapshot(tree: &UiTree) -> Snapshot {
    Snapshot {
        paint: tree.layers().paint_order().collect(),
        scopes: tree
            .node_ids()
            .filter_map(|node| tree.scope_tree().presentation_scope(node))
            .collect(),
        scope_count: tree.scope_tree().len(),
        openings: tree
            .node_ids()
            .map(|root| {
                (
                    tree.opening_id(root),
                    tree.placement_status(root),
                    tree.presentation_destination(root),
                )
            })
            .collect(),
        child_counts: tree
            .node_ids()
            .map(|node| tree.layers().open_child_layers(node))
            .collect(),
        focus: tree
            .focused_seats()
            .map(|(seat, node)| (seat, node, tree.focus_revision_for_seat(seat)))
            .collect(),
        dirty: tree
            .dirty_nodes()
            .iter()
            .map(|&node| (node, tree.dirty_flags(node)))
            .collect(),
        actions: tree.pending_actions().to_vec(),
        dismissal: tree
            .node_ids()
            .map(|node| {
                (
                    tree.layer_dismissal_revision(node),
                    tree.has_pending_dismiss_attempt(node),
                )
            })
            .collect(),
        placement_revision: tree.placement_metrics_revision(),
        layout_revision: tree.settled_layout_revision(),
    }
}
