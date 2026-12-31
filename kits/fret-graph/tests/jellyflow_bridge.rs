#![forbid(unsafe_code)]
use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, PointerButton, PointerId, WakeDemand,
    input::PointerPhase, layout::Display,
};
use fret_graph::{
    CardSlot, GraphProjection, JellyflowFretBridge, RetainedCards,
    jellyflow::{
        self as jf, CanvasEngine, CanvasPoint, CanvasProfile, CanvasSize, Graph, GraphStore,
        MotionProfile, Node, NodeLod, Port, PortDirection, ViewportTransform,
    },
};
use fret_render::{DrawList, Rect};
use fret_test::{FretTester, measure_allocations};
use std::time::Duration;
const UI: &str = r#"@fret(1)
component Card(){
    col(key:"card",w:120px,h:72px,bg:#282d39,hit:.passthrough){
        frame(key:"header",w:1fr,h:20px,bg:#46465b,hit:.none)
        row(key:"detail",w:1fr,h:32px,hit:.passthrough){
            frame(key:"socket",size:12px,bg:#cf754e,hit:.none)
            button(key:"control",w:64px,h:26px,a11y_label:"Edit")
        }
        frame(key:"badge",size:6px,hit:.none)
    }
}
export component Main(){
    col(pad:14px){
        stack(w:520px,h:300px){
            render_slot(key:"pane",size:.fill,hit:.opaque,focusable:true,a11y_label:"Graph")
            stack(key:"overlay",size:.fill,hit:.passthrough){Card()}
            render_slot(key:"feedback",size:.fill,hit:.none)
        }
    }
}"#;
const PRIMARY: PointerButton = PointerButton::Primary;
struct Scene {
    ui: FretTester,
    bridge: JellyflowFretBridge<String>,
    cards: RetainedCards,
    id: jf::NodeId,
    port: jf::PortId,
    pane: Rect,
}
impl Scene {
    fn new() -> Self {
        Self::mount(false)
    }
    fn mount(offscreen: bool) -> Self {
        Self::with_origin(offscreen, (0., 0.))
    }
    fn with_origin(offscreen: bool, origin: (f32, f32)) -> Self {
        let intrinsic = offscreen || origin.1 != 0.;
        let mut ui = FretTester::mount(
            fret_data::parse_blueprint(UI).unwrap(),
            "Main",
            (560., 340.),
            fret_base::CONTROL_TAGS,
        )
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let mut graph = Graph::new();
        let pos = if origin.1 != 0. {
            CanvasPoint::new(160., 150.)
        } else {
            CanvasPoint::new(if offscreen { 1500. } else { 60. }, 40.)
        };
        let node = Node::new(
            "operator",
            pos,
            "A long shader node title for the projection".to_owned(),
        )
        .with_origin(origin);
        let id = graph.add_node(if intrinsic {
            node.with_fixed_width(120.)
        } else {
            node.with_fixed_size(CanvasSize::new(120., 72.))
        });
        let port = graph.add_port(Port::new(id, "color", PortDirection::In));
        let mut profile = CanvasProfile::shader_graph().with_motion(MotionProfile::instant());
        profile.scene.include_unmeasured_offscreen = offscreen;
        profile.scene.compact_zoom = Some(0.75);
        profile.scene.overview_zoom = Some(0.3);
        let find = |name| ui.tree.find_by_key(ui.root(), name).unwrap();
        let pane = find("pane");
        let mut slot = CardSlot::new(&ui.tree, find("card")).unwrap();
        assert!(slot.bind_socket(&ui.tree, port, find("socket")));
        assert!(slot.bind_detail(&ui.tree, find("detail")));
        assert!(slot.bind_adornment(&ui.tree, find("badge")));
        let mut cards = RetainedCards::default();
        cards.insert(
            id,
            if intrinsic {
                slot.with_intrinsic_height()
            } else {
                slot
            },
        );
        let bridge = ui
            .with_mount(|tree, _, _, m| {
                JellyflowFretBridge::mount(
                    tree,
                    m,
                    pane,
                    CanvasEngine::new(profile),
                    GraphStore::new(graph),
                )
                .unwrap()
                .with_node_title(String::as_str)
                .with_custom_card_chrome(true)
            })
            .unwrap();
        let pane = ui.tree.bounds(pane).unwrap();
        let mut this = Self {
            ui,
            bridge,
            cards,
            id,
            port,
            pane,
        };
        this.layout();
        this
    }
    fn layout(&mut self) {
        let plan = self.bridge.begin_frame(self.pane).unwrap();
        self.cards.sync_cards(&mut self.ui.tree, plan);
        self.ui.layout();
        self.bridge
            .finish_frame_from_tree(&mut self.ui.tree, &self.cards)
            .unwrap();
    }
    fn find(&self, name: &str) -> fret_core::NodeId {
        self.ui.tree.find_by_key(self.ui.root(), name).unwrap()
    }
    fn center(&self, name: &str) -> [f32; 2] {
        let r = self.ui.tree.bounds(self.find(name)).unwrap();
        [r.x + r.width * 0.5, r.y + r.height * 0.5]
    }
    fn send(&mut self, event: InputEvent) -> jf::CanvasEffects {
        let response = self.ui.dispatch_raw(event.clone());
        let root = self.ui.root();
        let effects =
            self.bridge
                .handle_input(&mut self.ui.tree, root, &event, &response, 1, false);
        self.layout();
        effects
    }
    fn pointer(&mut self, phase: PointerPhase, point: [f32; 2]) {
        self.send(phase.at(PointerId::Mouse, point));
    }
    fn camera(&mut self, x: f32, zoom: f32) {
        self.bridge.set_viewport(
            &mut self.ui.tree,
            ViewportTransform::new(CanvasPoint::new(x, 0.), zoom).unwrap(),
        );
        self.layout();
    }
}
fn check_intrinsic_anchor(origin: (f32, f32)) {
    let mut s = Scene::with_origin(false, origin);
    let header = s.find("header");
    for height in [20., 48., 12.] {
        s.ui.tree
            .node_mut(header)
            .unwrap()
            .edit_style(|style| {
                style.h = None;
                style.height = fret_core::layout::Length::Px(height);
            })
            .unwrap();
        s.layout();
        let root = s.ui.tree.bounds(s.find("card")).unwrap();
        let item = s.bridge.frame().unwrap().foreground_nodes[0];
        assert_eq!(root.height, height + 38.);
        assert_eq!(root.y + root.height * origin.1, s.pane.y + 150.);
        assert_eq!(root.y, s.pane.y + item.screen_top_left.y);
        assert_eq!(root.x, s.pane.x + item.screen_top_left.x);
        let anchor = s
            .bridge
            .engine()
            .view()
            .port_geometry(s.port)
            .unwrap()
            .anchor
            .point;
        assert_eq!(
            s.center("socket"),
            [s.pane.x + anchor.x, s.pane.y + anchor.y]
        );
    }
    let socket = s.center("socket");
    s.pointer(PointerPhase::Down(PRIMARY), socket);
    s.pointer(PointerPhase::Move([-20., 0.]), [socket[0] - 20., socket[1]]);
    assert!(s.bridge.engine().is_connecting());
}

#[test]
fn center_anchored_intrinsic_card_tracks_dynamic_height() {
    check_intrinsic_anchor((0.5, 0.5));
}

#[test]
fn bottom_anchored_intrinsic_card_tracks_dynamic_height() {
    check_intrinsic_anchor((0.5, 1.));
}

#[test]
fn stale_slot_item_uses_current_selection_and_cannot_label_a_culled_card() {
    let mut s = Scene::new();
    let stale = s.bridge.frame().unwrap().foreground_nodes[0];
    assert!(!stale.selected);
    let at = s.center("header");
    s.pointer(PointerPhase::Down(PRIMARY), at);
    s.pointer(PointerPhase::Up(PRIMARY), at);
    assert!(s.bridge.frame().unwrap().foreground_nodes[0].selected);
    assert!(
        s.bridge
            .project_slot_semantics(&mut s.ui.tree, &stale, &s.cards)
    );
    assert!(
        s.ui.tree
            .authored_semantics(s.find("card"))
            .unwrap()
            .flags
            .contains(fret_core::semantics::SemanticsFlags::SELECTED)
    );
    s.camera(2000., 1.);
    assert!(
        !s.bridge
            .project_slot_semantics(&mut s.ui.tree, &stale, &s.cards)
    );
}

#[test]
fn measured_socket_tracks_layout_zoom_and_lod_without_replacing_the_card() {
    let mut s = Scene::new();
    let root = s.cards.get(s.id).unwrap().root();
    for zoom in [1., 1.5, 0.5, 0.2, 1.] {
        s.camera(8., zoom);
        let item = s.bridge.frame().unwrap().foreground_nodes[0];
        assert_eq!(
            s.ui.tree.bounds(root),
            Some(Rect::new(
                s.pane.x + 68. * zoom,
                s.pane.y + 40. * zoom,
                120. * zoom,
                72. * zoom
            ))
        );
        assert_eq!(
            item.lod,
            if zoom < 0.3 {
                NodeLod::Overview
            } else if zoom < 0.75 {
                NodeLod::Compact
            } else {
                NodeLod::Full
            }
        );
        assert_eq!(
            s.ui.tree.effective_layout_display(s.find("detail")) == Some(Display::None),
            !item.shows_full_detail()
        );
        assert_eq!(
            s.ui.tree.effective_layout_display(s.find("badge")) == Some(Display::None),
            !item.accepts_adornments()
        );
        let port = s.bridge.engine().view().port_geometry(s.port).unwrap();
        if item.shows_full_detail() {
            let screen = s
                .bridge
                .engine()
                .viewport()
                .screen_point_for_canvas(port.anchor.point)
                .unwrap();
            assert_eq!(
                [screen.x + s.pane.x, screen.y + s.pane.y],
                s.center("socket")
            );
        } else {
            assert_eq!(port.anchor.point.x, 64.);
        }
    }
    s.camera(2000., 1.);
    assert_eq!(
        s.ui.tree.effective_layout_display(root),
        Some(Display::None)
    );
    s.camera(0., 1.);
    assert_eq!(s.find("card"), root);
}
#[test]
fn card_controls_own_click_wheel_and_delete_while_header_and_socket_drive_canvas() {
    let mut s = Scene::new();
    let control = s.center("control");
    let camera = s.bridge.engine().viewport();
    s.pointer(PointerPhase::Down(PRIMARY), control);
    s.pointer(
        PointerPhase::Move([8., 2.]),
        [control[0] + 8., control[1] + 2.],
    );
    s.pointer(PointerPhase::Up(PRIMARY), control);
    s.pointer(
        PointerPhase::Wheel([0., -60.], Modifiers::default()),
        control,
    );
    assert_eq!(s.bridge.engine().viewport(), camera);
    assert_eq!(s.bridge.store().undo_len(), 0);
    assert!(s.ui.tree.set_focus_in(s.ui.root(), s.find("control")));
    assert!(
        !s.send(InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Delete, Modifiers::default()),
            repeat: false
        })
        .consumed
    );
    let start = s.center("header");
    let end = [start[0] + 20., start[1] + 10.];
    s.pointer(PointerPhase::Down(PRIMARY), start);
    s.pointer(PointerPhase::Move([20., 10.]), end);
    s.pointer(PointerPhase::Up(PRIMARY), end);
    assert_eq!(s.bridge.store().undo_len(), 1);
    assert_eq!(
        s.bridge.store().graph().nodes[&s.id].pos,
        CanvasPoint::new(80., 50.)
    );
    let at = s.center("socket");
    s.pointer(PointerPhase::Move([0., 0.]), at);
    s.pointer(PointerPhase::Down(PRIMARY), at);
    s.pointer(PointerPhase::Move([-20., 0.]), [at[0] - 20., at[1]]);
    assert!(s.bridge.engine().is_connecting());
    assert_eq!(
        GraphProjection::read(&s.bridge).unwrap().connection_state(),
        Some("dragging")
    );
    s.send(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    });
    assert!(!s.bridge.engine().is_connecting());
}
#[test]
fn warmed_retained_frame_including_taffy_measurement_projection_and_draw_allocates_nothing() {
    let mut s = Scene::new();
    let mut draw = DrawList::new();
    let mut frame = || {
        s.layout();
        draw.clear();
        s.bridge.record_sandwich(&mut draw, |_, _, _| {});
        assert_eq!(GraphProjection::read(&s.bridge).unwrap().lod(), "full");
    };
    for _ in 0..8 {
        frame();
    }
    let (_, allocations) = measure_allocations(|| {
        for _ in 0..100 {
            frame();
        }
    });
    assert_eq!(allocations, 0);
    assert_eq!(s.bridge.wake_demand(), WakeDemand::Parked);
    assert!(
        s.bridge
            .finish_frame_from_tree(&mut s.ui.tree, &s.cards)
            .is_none()
    );
}
#[test]
fn stale_source_cannot_publish_old_card_hits() {
    use jf::{ChangeBatch, GraphChange, GraphSource};
    let mut s = Scene::new();
    let plan = s.bridge.begin_frame(s.pane).unwrap();
    s.cards.sync_cards(&mut s.ui.tree, plan);
    let batch = ChangeBatch::new(vec![GraphChange::Delete {
        nodes: vec![s.id],
        edges: vec![],
    }])
    .with_source_id(s.bridge.store().source_id());
    s.bridge.apply_remote(&mut s.ui.tree, 2, &batch);
    assert!(
        s.bridge
            .finish_frame_from_tree(&mut s.ui.tree, &s.cards)
            .is_none()
    );
    assert!(s.bridge.frame().is_none());
    s.layout();
    assert!(s.bridge.frame().unwrap().foreground_nodes.is_empty());
}

#[test]
fn sibling_card_semantics_follow_the_synced_mount_only() {
    let mut s = Scene::new();
    let item = s.bridge.frame().unwrap().foreground_nodes[0];
    let root = s.find("card");
    assert!(
        s.bridge
            .project_slot_semantics(&mut s.ui.tree, &item, &s.cards)
    );
    assert!(
        s.ui.tree
            .authored_semantics(root)
            .unwrap()
            .label
            .as_deref()
            .unwrap()
            .contains("A long shader node title")
    );
    s.bridge.begin_frame(s.pane).unwrap();
    assert!(
        s.bridge
            .finish_frame_from_tree(&mut s.ui.tree, &s.cards)
            .is_none()
    );
    s.layout();
    s.cards.remove(s.id);
    assert!(
        !s.bridge
            .project_slot_semantics(&mut s.ui.tree, &item, &s.cards)
    );
}

#[test]
fn offscreen_measurement_supplies_intrinsic_height_without_exposing_controls() {
    let mut s = Scene::mount(true);
    let root = s.find("card");
    let measured = s.ui.tree.bounds(root).unwrap();
    assert_eq!(measured.height, 52.);
    assert_eq!(
        s.bridge.engine().view().node_size(s.id),
        Some(CanvasSize::new(120., measured.height))
    );
    assert!(!s.ui.tree.set_focus_in(s.ui.root(), s.find("control")));
    s.layout();
    assert_eq!(
        s.ui.tree.effective_layout_display(root),
        Some(Display::None)
    );
    s.camera(-1460., 1.);
    assert_eq!(s.ui.tree.bounds(root).unwrap().x, s.pane.x + 40.);
    assert!(s.ui.tree.set_focus_in(s.ui.root(), s.find("control")));
}

#[test]
fn feedback_slot_resolves_preview_without_underlay_at_its_own_opacity() {
    use fret_core::paint::{
        PaintCache, PaintOverlay, PaintOverlayContext, extract_draw_list_with_overlay,
    };
    use fret_render::DrawCmd;

    struct FeedbackOnly<'a>(&'a mut JellyflowFretBridge<String>, fret_core::NodeId);
    impl PaintOverlay for FeedbackOnly<'_> {
        fn bounds(&self, node: fret_core::NodeId, bounds: Rect) -> Option<Rect> {
            (node == self.1).then_some(bounds)
        }
        fn paint(
            &mut self,
            tree: &fret_core::UiTree,
            mut context: PaintOverlayContext,
            out: &mut DrawList,
        ) {
            if context.node == self.1 {
                context.opacity = 0.5;
                self.0.paint(tree, context, out);
            }
        }
    }
    let mut s = Scene::new();
    let slot = s.find("feedback");
    assert!(s.bridge.set_feedback_slot(&s.ui.tree, Some(slot)));
    s.layout();
    let at = s.center("socket");
    s.pointer(PointerPhase::Down(PRIMARY), at);
    s.pointer(PointerPhase::Move([-40., 0.]), [at[0] - 40., at[1]]);
    assert!(s.bridge.engine().is_connecting());
    let mut expected = fret_graph::GraphPaint::default().connection_ok;
    expected.a *= 0.5;
    let root = s.ui.root();
    let (tree, text) = s.ui.tree_and_text_cache();
    let mut draw = DrawList::new();
    extract_draw_list_with_overlay(
        tree,
        root,
        text,
        &mut PaintCache::new(),
        1.,
        &mut draw,
        &mut FeedbackOnly(&mut s.bridge, slot),
    );
    assert!(
        draw.commands()
            .iter()
            .any(|cmd| matches!(cmd, DrawCmd::SdfQuad { fill, .. } if *fill == expected))
    );
}

#[test]
fn feedback_slot_keeps_the_marquee_above_real_card_content() {
    use fret_core::paint::{PaintCache, extract_draw_list_with_overlay};
    use fret_render::{Color, DrawCmd};
    let mut s = Scene::new();
    let slot = s.find("feedback");
    assert!(s.bridge.set_feedback_slot(&s.ui.tree, Some(slot)));
    s.layout();
    s.pointer(PointerPhase::Down(PRIMARY), [35., 35.]);
    s.pointer(PointerPhase::Move([210., 125.]), [245., 160.]);
    assert!(
        s.bridge
            .frame()
            .unwrap()
            .presentation
            .marquee_rect
            .is_some()
    );
    let root = s.ui.root();
    let (tree, text) = s.ui.tree_and_text_cache();
    let mut draw = DrawList::new();
    extract_draw_list_with_overlay(
        tree,
        root,
        text,
        &mut PaintCache::new(),
        1.,
        &mut draw,
        &mut s.bridge,
    );
    let index = |color| {
        draw.commands()
            .iter()
            .position(|cmd| matches!(cmd, DrawCmd::SdfQuad {fill,..} if *fill == color))
            .expect("missing painted layer")
    };
    let palette = fret_graph::GraphPaint::default();
    let header = index(Color::from_srgb8(70, 70, 91, 255));
    assert!(index(palette.background) < header);
    assert!(index(palette.selection_fill) > header);
}

#[test]
fn warm_sync_cards_and_semantics_skip_redundant_tree_mutations() {
    use fret_core::paint::{PaintCache, extract_draw_list_with_overlay};

    let mut s = Scene::new();
    let item = s.bridge.frame().unwrap().foreground_nodes[0];
    let card_root = s.find("card");
    assert!(
        s.bridge
            .project_slot_semantics(&mut s.ui.tree, &item, &s.cards)
    );
    s.layout();
    let root = s.ui.root();
    let (tree, text) = s.ui.tree_and_text_cache();
    let mut draw = DrawList::new();
    extract_draw_list_with_overlay(
        tree,
        root,
        text,
        &mut PaintCache::new(),
        1.,
        &mut draw,
        &mut s.bridge,
    );
    s.ui.tree.clear_dirty();
    assert!(s.ui.tree.dirty_nodes().is_empty());

    // Re-running sync_cards and semantics projection on an unchanged frame must not dirty the card.
    s.bridge.request_frame();
    let plan = s.bridge.begin_frame(s.pane).unwrap();
    s.cards.sync_cards(&mut s.ui.tree, plan);
    assert!(
        s.ui.tree.dirty_flags(card_root).is_empty(),
        "stationary card root was dirtied by unchanged sync_cards"
    );
    assert!(
        s.ui.tree.dirty_nodes().is_empty(),
        "unchanged sync_cards queued dirty nodes: {:?}",
        s.ui.tree.dirty_nodes()
    );
    s.ui.layout();
    s.bridge
        .finish_frame_from_tree(&mut s.ui.tree, &s.cards)
        .unwrap();
    assert!(
        s.bridge
            .project_slot_semantics(&mut s.ui.tree, &item, &s.cards)
    );
    assert!(
        s.ui.tree.dirty_flags(card_root).is_empty(),
        "unchanged semantics projection dirtied card root"
    );
}
