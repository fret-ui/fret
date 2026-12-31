use super::*;
use fret_core::{
    InputEvent, InputOrigin, KeyCode, KeyStroke, Modifiers, PointerButton, PointerId, UiValue,
    WakeDemand,
    input::{PointerPhase, ShortcutPlatform},
};
use fret_host::{
    HostWindowId, SurfaceId,
    driver_core::{DriverInput, InputTarget, dispatch_input},
    session::ClipboardService,
};
use fret_render::DrawList;
use std::time::{Duration, Instant};

struct Rig {
    app: Workbench,
    ui: Box<HostedSurface>,
    text: TextLayoutCache,
    now: Instant,
}
impl Rig {
    fn new() -> Result<Self> {
        let (app, mut ui) = build()?;
        ui.tree.set_shortcut_platform(ShortcutPlatform::Control);
        let mut rig = Self {
            app,
            ui,
            text: fonts(),
            now: Instant::now(),
        };
        rig.step()?;
        rig.step()?;
        Ok(rig)
    }
    fn step(&mut self) -> Result<()> {
        let dt = Duration::from_millis(20);
        self.now += dt;
        capture::step(&mut self.app, &mut self.ui, &mut self.text, self.now, dt)
    }
    fn settle(&mut self) -> Result<()> {
        for _ in 0..100 {
            if self.app.bridge.wake_demand() == WakeDemand::Parked {
                return Ok(());
            }
            self.step()?;
        }
        Err("Canvas did not park within two seconds".into())
    }
    fn value(&self, key: &str) -> &UiValue {
        let store = &self.ui.store;
        store.get(store.find_path(key).unwrap()).unwrap()
    }
    fn send(&mut self, event: InputEvent) -> Result<()> {
        let ui = &mut self.ui;
        let mut response = dispatch_input(
            InputTarget {
                tree: &mut ui.tree,
                store: &mut ui.store,
                controls: &mut ui.controls,
                root: ui.root,
                active_touches: &mut Vec::new(),
            },
            DriverInput {
                event: &event,
                origin: InputOrigin::Real,
                scroll: None,
                pointer: (None, None),
            },
            |_| None,
        );
        let _ = ui.settle_input_with_app(
            &mut self.app,
            &mut ClipboardService::default(),
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            Some(&event),
            &mut response,
            &mut self.text,
        );
        self.step()
    }
    fn key(&mut self, key: KeyCode) -> Result<()> {
        let stroke = KeyStroke::logical(key, Modifiers::default());
        self.send(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        })?;
        self.send(InputEvent::KeyUp { stroke })
    }
    fn button(&mut self, name: &str, key: KeyCode) -> Result<()> {
        let node = self.ui.tree.find_by_key(self.ui.root, name).unwrap();
        self.ui.tree.set_focus(Some(node));
        assert_eq!(self.ui.tree.focused(), Some(node));
        self.key(key)
    }
    fn local(&self, x: f32, y: f32) -> [f32; 2] {
        let r = self.ui.tree.visual_bounds(self.app.pane).unwrap();
        [r.x + x, r.y + y]
    }
    fn mouse(&mut self, phase: PointerPhase, point: [f32; 2]) -> Result<()> {
        self.send(phase.at(PointerId::Mouse, point))
    }
    fn click(&mut self, point: [f32; 2]) -> Result<()> {
        self.mouse(PointerPhase::Down(PointerButton::Primary), point)?;
        self.mouse(PointerPhase::Up(PointerButton::Primary), point)
    }
}
#[test]
fn canonical_workbench_compiles_without_diagnostics() -> Result<()> {
    assert_eq!(
        fret_compiler::format_source(SOURCE)?,
        SOURCE.replace("\r\n", "\n")
    );
    let r = Rig::new()?;
    assert_eq!(r.value("graph.title").as_str(), Some("PBR Shader"));
    let f = r.app.bridge.frame().unwrap();
    assert!(
        r.app
            .bridge
            .store()
            .graph()
            .edges
            .values()
            .all(|e| e.route == jellyflow::EdgeRoute::shader_noodle()
                && e.target_marker == jellyflow::EdgeMarkerKind::None)
    );
    assert!(f.minimap_projection.is_some());
    assert_eq!(f.offscreen_indicators().len(), 1);
    assert!(
        f.edge_plan
            .resting_edges
            .iter()
            .chain(&f.edge_plan.elevated_edges)
            .all(|e| e.source_marker == jellyflow::EdgeMarkerKind::None
                && e.target_marker == jellyflow::EdgeMarkerKind::None)
    );
    assert!(
        f.edge_plan
            .resting_edges
            .iter()
            .chain(&f.edge_plan.elevated_edges)
            .any(|e| !f.edge_plan.crossing_gaps(e).is_empty())
    );
    Ok(())
}
#[test]
fn fixed_catalog_rejects_duplicate_and_paste() -> Result<()> {
    let mut r = Rig::new()?;
    r.click(r.local(150., 160.))?;
    assert_eq!(r.ui.tree.focused(), Some(r.app.pane));
    assert_eq!(r.value("graph.title").as_str(), Some("Albedo Map"));
    let ids: Vec<_> = r.app.bridge.store().graph().nodes.keys().copied().collect();
    for key in ["d", "c", "v"] {
        let stroke = KeyStroke::logical(
            KeyCode::Character(key.into()),
            Modifiers {
                ctrl: true,
                ..Default::default()
            },
        );
        r.send(InputEvent::KeyDown {
            stroke: stroke.clone(),
            repeat: false,
        })?;
        r.send(InputEvent::KeyUp { stroke })?;
        let store = r.app.bridge.store();
        assert_eq!(store.graph().nodes.len(), ids.len());
        assert!(ids.iter().all(|id| store.graph().nodes.contains_key(id)));
        assert!(!store.can_undo());
    }
    Ok(())
}

#[test]
fn minimap_toggle_preserves_drag_history_and_inspector() -> Result<()> {
    let mut r = Rig::new()?;
    let start = r.local(150., 160.);
    let end = r.local(186., 184.);
    r.mouse(PointerPhase::Down(PointerButton::Primary), start)?;
    r.mouse(PointerPhase::Move([36., 24.]), end)?;
    r.mouse(PointerPhase::Up(PointerButton::Primary), end)?;
    assert_eq!(r.value("graph.title").as_str(), Some("Albedo Map"));
    assert_eq!(r.value("graph.x"), &UiValue::F64(128.));
    assert_eq!(r.value("graph.y"), &UiValue::F64(154.));
    assert_eq!(r.value("graph.can_undo"), &UiValue::Bool(true));
    r.button("minimap", KeyCode::Enter)?;
    assert!(r.app.bridge.store().can_undo());
    r.button("undo", KeyCode::Enter)?;
    r.settle()?;
    assert_eq!(r.value("graph.x"), &UiValue::F64(92.));
    r.button("minimap", KeyCode::Enter)?;
    assert!(r.app.bridge.store().can_redo());
    r.button("redo", KeyCode::Space)?;
    r.settle()?;
    assert_eq!(r.value("graph.x"), &UiValue::F64(128.));
    Ok(())
}
#[test]
fn tab_belongs_to_canvas_and_buttons_keep_activation() -> Result<()> {
    let mut r = Rig::new()?;
    r.click(r.local(150., 160.))?;
    assert_eq!(r.ui.tree.focused(), Some(r.app.pane));
    r.key(KeyCode::Tab)?;
    assert_eq!(r.ui.tree.focused(), Some(r.app.pane));
    assert_ne!(r.value("graph.title").as_str(), Some("Albedo Map"));
    r.button("mute", KeyCode::Space)?;
    assert_eq!(r.value("graph.muted"), &UiValue::Bool(true));
    r.button("grid", KeyCode::Enter)?;
    assert!(!r.app.paint.show_grid);
    Ok(())
}
#[test]
fn studio_themes_recolor_the_canvas() -> Result<()> {
    let mut r = Rig::new()?;
    let dark = r.app.paint;
    r.button("light", KeyCode::Enter)?;
    let light = r.app.paint;
    assert_ne!(light.background, dark.background);
    r.button("contrast", KeyCode::Space)?;
    assert_ne!(r.app.paint, light);
    assert_ne!(r.app.paint, dark);
    r.button("dark", KeyCode::Enter)?;
    assert_eq!(r.app.paint, dark);
    Ok(())
}
#[test]
fn warmed_projection_allocates_nothing_and_parks() -> Result<()> {
    let mut r = Rig::new()?;
    r.mouse(
        PointerPhase::Wheel([0., -45.], Modifiers::default()),
        r.local(400., 300.),
    )?;
    r.settle()?;
    assert!(r.app.bridge.engine().view().viewport().zoom > 1.);
    let mut out = DrawList::new();
    let mut cache = fret_core::paint::PaintCache::new();
    let mut draw = |out: &mut DrawList| {
        r.app.publish(&mut r.ui.store);
        r.app.layout_cards(&mut r.ui.tree, &mut r.text);
        out.clear();
        fret_core::paint::extract_draw_list_with_overlay(
            &r.ui.tree,
            r.ui.root,
            &mut r.text,
            &mut cache,
            1.,
            out,
            &mut r.app.bridge,
        );
    };
    for _ in 0..4 {
        draw(&mut out);
    }
    assert!(!out.glyphs().is_empty());
    let allocations = allocation_counter::measure(|| {
        for _ in 0..10 {
            draw(&mut out);
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    assert_eq!(allocations.bytes_total, 0);
    assert_eq!(r.app.bridge.wake_demand(), WakeDemand::Parked);
    Ok(())
}

#[test]
fn navigation_preferences_and_offscreen_indicator() -> Result<()> {
    let mut r = Rig::new()?;
    r.button("motion", KeyCode::Enter)?;
    assert!(r.app.bridge.engine().reduce_motion());
    let arrow = r.app.bridge.frame().unwrap().offscreen_indicators()[0]
        .screen_rect
        .center()
        .unwrap();
    r.click(r.local(arrow.x, arrow.y))?;
    r.settle()?;
    assert!(
        r.app
            .bridge
            .frame()
            .unwrap()
            .foreground_nodes
            .iter()
            .any(|n| r.app.bridge.store().graph().nodes[&n.id].data == "LUT Export")
    );
    r.button("fit", KeyCode::Enter)?;
    r.settle()?;
    assert!(r.app.bridge.engine().view().viewport().zoom < 1.);
    r.button("zoom", KeyCode::Space)?;
    r.settle()?;
    assert_eq!(r.app.bridge.engine().view().viewport().zoom, 1.);
    r.button("minimap", KeyCode::Enter)?;
    assert!(r.app.bridge.frame().unwrap().minimap_projection.is_none());
    r.button("minimap", KeyCode::Space)?;
    assert!(r.app.bridge.frame().unwrap().minimap_projection.is_some());
    Ok(())
}

#[test]
fn pointer_lease_is_cancelled_on_window_blur() -> Result<()> {
    let mut r = Rig::new()?;
    r.mouse(
        PointerPhase::Down(PointerButton::Primary),
        r.local(155., 160.),
    )?;
    r.mouse(PointerPhase::Move([32., 20.]), r.local(187., 180.))?;
    assert!(r.app.bridge.engine().has_active_gesture());
    r.send(InputEvent::WindowFocus(false))?;
    assert!(!r.app.bridge.engine().has_active_gesture());
    assert!(r.ui.tree.pointer_capture(PointerId::Mouse).is_none());
    assert_eq!(r.app.bridge.wake_demand(), WakeDemand::Parked);
    Ok(())
}

#[test]
fn measured_ports_start_wire_drags_and_selected_wires_offer_reconnect() -> Result<()> {
    let mut r = Rig::new()?;
    let socket = r.ui.tree.find_by_key(r.ui.root, "port-sRGB").unwrap();
    let center = r.ui.tree.visual_bounds(socket).unwrap();
    let start = [
        center.x + center.width * 0.5,
        center.y + center.height * 0.5,
    ];
    r.mouse(PointerPhase::Move([0., 0.]), start)?;
    assert_eq!(
        r.ui.tree.style(socket).unwrap().border_color,
        r.app.paint.selection
    );
    r.mouse(PointerPhase::Down(PointerButton::Primary), start)?;
    r.mouse(PointerPhase::Move([44., 10.]), r.local(308., 214.))?;
    assert!(
        r.app
            .bridge
            .frame()
            .unwrap()
            .presentation
            .connection_preview
            .is_some()
    );
    let source = r.ui.tree.find_by_key(r.ui.root, "port-Vector").unwrap();
    assert!(r.ui.tree.style(source).unwrap().opacity < 1.);
    r.send(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    })?;
    assert_eq!(r.ui.tree.style(source).unwrap().opacity, 1.);
    r.click(r.local(336., 248.))?;
    assert!(!r.app.bridge.frame().unwrap().reconnect_knobs().is_empty());
    Ok(())
}

#[test]
fn pan_and_pinch_use_pane_coordinates() -> Result<()> {
    use fret_core::input::ScrollPhase;
    let mut r = Rig::new()?;
    r.button("motion", KeyCode::Space)?;
    let start = r.local(35., 25.);
    let end = r.local(75., 45.);
    r.mouse(PointerPhase::Down(PointerButton::Middle), start)?;
    r.mouse(PointerPhase::Move([40., 20.]), end)?;
    r.mouse(PointerPhase::Up(PointerButton::Middle), end)?;
    let before = r.app.bridge.engine().viewport();
    assert_eq!(before.pan, jellyflow::CanvasPoint::new(40., 20.));
    r.mouse(PointerPhase::Pinch(0.25, ScrollPhase::Started), end)?;
    r.mouse(PointerPhase::Pinch(0., ScrollPhase::Ended), end)?;
    r.settle()?;
    assert!(r.app.bridge.engine().viewport().zoom > before.zoom);
    Ok(())
}

#[test]
fn retained_cards_publish_layout_socket_centers_and_keep_roots_across_zoom() -> Result<()> {
    let mut r = Rig::new()?;
    let card = r.ui.tree.find_by_key(r.ui.root, "Albedo Map").unwrap();
    let socket = r.ui.tree.find_by_key(card, "port-sRGB").unwrap();
    let feedback = r.ui.tree.find_by_key(r.ui.root, "graph-overlay").unwrap();
    let detail = r.ui.tree.find_by_key(card, "detail").unwrap();
    let badge = r.ui.tree.find_by_key(card, "badge").unwrap();
    for zoom in [1., 1.25, 0.8, 0.5, 0.25, 1.] {
        r.app.bridge.set_viewport(
            &mut r.ui.tree,
            jellyflow::ViewportTransform::new(jellyflow::CanvasPoint::default(), zoom).unwrap(),
        );
        r.step()?;
        r.settle()?;
        let tree = &r.ui.tree;
        let pane = tree.bounds(r.app.pane).unwrap();
        assert_eq!(tree.bounds(feedback), Some(pane));
        assert_eq!(tree.find_by_key(r.ui.root, "Albedo Map"), Some(card));
        assert_eq!(tree.find_by_key(card, "port-sRGB"), Some(socket));
        let frame = r.app.bridge.frame().unwrap();
        let graph = r.app.bridge.store().graph();
        let albedo = frame
            .foreground_nodes
            .iter()
            .find(|n| graph.nodes[&n.id].data == "Albedo Map")
            .unwrap();
        let hidden =
            |node| tree.effective_layout_display(node) == Some(fret_core::layout::Display::None);
        assert_eq!(hidden(detail), !albedo.shows_full_detail());
        assert_eq!(hidden(badge), !albedo.accepts_adornments());
        if zoom < 0.72 {
            assert!(hidden(detail));
            continue;
        }
        let view = r.app.bridge.engine().view();
        for item in &frame.foreground_nodes {
            let root = tree
                .find_by_key(r.ui.root, graph.nodes[&item.id].data)
                .unwrap();
            let bounds = tree.bounds(root).unwrap();
            assert!((bounds.x - pane.x - item.screen_top_left.x).abs() < 1.);
            assert!((bounds.y - pane.y - item.screen_top_left.y).abs() < 1.);
            assert!((bounds.width - item.screen_size.width).abs() < 1.);
            assert!((bounds.height - item.screen_size.height).abs() < 1.);
            for port in graph.node_ports(item.id) {
                let rect = tree
                    .bounds(
                        tree.find_by_key(root, &format!("port-{}", port.key))
                            .unwrap(),
                    )
                    .unwrap();
                assert!(rect.width > 0. && rect.height > 0.);
                // PortMeasurement::Measured is observable through the published geometry.
                let anchor = view.port_geometry(port.id).unwrap().anchor.point;
                let hit = view.viewport().screen_point_for_canvas(anchor).unwrap();
                let dx = hit.x + pane.x - rect.x - rect.width * 0.5;
                let dy = hit.y + pane.y - rect.y - rect.height * 0.5;
                assert!(
                    dx.abs() < 0.05 && dy.abs() < 0.05,
                    "{} at {zoom}: {dx}, {dy}",
                    port.key
                );
            }
        }
    }
    Ok(())
}

#[test]
fn minimap_occludes_stepper_for_click_and_drag() -> Result<()> {
    let mut r = Rig::new()?;
    let control = r.ui.tree.find_by_key(r.ui.root, "rough-more").unwrap();
    let rect = r.ui.tree.visual_bounds(control).unwrap();
    let panel = r
        .app
        .bridge
        .frame()
        .unwrap()
        .minimap_projection
        .unwrap()
        .panel_rect;
    let point = r.local(
        panel.origin.x + panel.size.width * 0.5,
        panel.origin.y + panel.size.height * 0.5,
    );
    let pan = jellyflow::CanvasPoint::new(
        point[0] - rect.x - rect.width * 0.5,
        point[1] - rect.y - rect.height * 0.5,
    );
    let viewport = jellyflow::ViewportTransform::new(pan, 1.).unwrap();
    let before = r.value("graph.wgsl").clone();
    for drag in [false, true] {
        r.app.bridge.set_viewport(&mut r.ui.tree, viewport);
        r.step()?;
        assert!(
            r.ui.tree
                .visual_bounds(control)
                .unwrap()
                .contains(point[0], point[1])
        );
        let hit =
            r.ui.tree
                .find_by_key(r.ui.root, "graph-minimap-hit")
                .unwrap();
        assert_eq!(
            r.ui.tree.hit_test(r.ui.root, point),
            Some(hit),
            "{point:?} {:?} button={control:?}",
            r.ui.tree.visual_bounds(hit)
        );
        r.mouse(PointerPhase::Down(PointerButton::Primary), point)?;
        assert!(r.app.bridge.engine().is_minimap_dragging());
        let clicked = r.app.bridge.engine().viewport();
        assert_ne!(clicked, viewport);
        let mut end = point;
        if drag {
            end[0] += 16.;
            r.mouse(PointerPhase::Move([16., 0.]), end)?;
            assert_ne!(r.app.bridge.engine().viewport(), clicked);
        }
        r.mouse(PointerPhase::Up(PointerButton::Primary), end)?;
        assert!(!r.app.bridge.engine().has_active_gesture());
        assert_eq!(r.value("graph.wgsl"), &before);
    }
    r.button("minimap", KeyCode::Enter)?;
    r.app.bridge.set_viewport(&mut r.ui.tree, viewport);
    r.step()?;
    r.click(point)?;
    assert_ne!(r.value("graph.wgsl"), &before);
    Ok(())
}

#[test]
fn inline_stepper_owns_pointer_and_keyboard_and_updates_material() -> Result<()> {
    let mut r = Rig::new()?;
    let control = r.ui.tree.find_by_key(r.ui.root, "rough-more").unwrap();
    let rect = r.ui.tree.visual_bounds(control).unwrap();
    let start = [rect.x + rect.width / 2., rect.y + rect.height / 2.];
    let before = r.value("graph.wgsl").clone();
    let position = |r: &Rig| {
        r.app
            .bridge
            .store()
            .graph()
            .nodes
            .values()
            .find(|n| n.data == "Roughness")
            .unwrap()
            .pos
    };
    let initial = position(&r);
    r.mouse(PointerPhase::Down(PointerButton::Primary), start)?;
    r.mouse(PointerPhase::Move([6., 0.]), [start[0] + 6., start[1]])?;
    assert!(!r.app.bridge.engine().has_active_gesture());
    r.mouse(
        PointerPhase::Up(PointerButton::Primary),
        [start[0] + 6., start[1]],
    )?;
    assert_ne!(r.value("graph.wgsl"), &before);
    assert!(
        r.value("graph.wgsl")
            .as_str()
            .unwrap()
            .contains("roughness = 0.40")
    );
    r.button("rough-less", KeyCode::Space)?;
    assert_eq!(r.value("graph.wgsl"), &before);
    assert_eq!(position(&r), initial);
    assert_eq!(r.value("graph.title").as_str(), Some("PBR Shader"));
    assert!(!r.app.bridge.store().can_undo());
    r.settle()?;
    assert_eq!(r.app.bridge.wake_demand(), WakeDemand::Parked);
    Ok(())
}

#[test]
fn procedural_dot_grid_wgsl_validates_without_a_gpu() {
    use wgpu::naga::{front::wgsl, valid};

    for (label, body) in [
        (
            "procedural graph dot-grid shader",
            fret_graph::GRAPH_GRID_SHADER_WGSL,
        ),
        (
            "batched graph wire-segment shader",
            fret_graph::GRAPH_WIRE_SHADER_WGSL,
        ),
    ] {
        let source = format!("{}\n{}", fret_render::QUAD_SHADER_PRELUDE, body);
        let module = wgsl::parse_str(&source)
            .unwrap_or_else(|error| panic!("{label}:\n{}", error.emit_to_string(&source)));
        valid::Validator::new(valid::ValidationFlags::all(), valid::Capabilities::empty())
            .validate(&module)
            .expect(label);
    }
}
