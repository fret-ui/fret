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

#[test]
fn gpu_batched_grid_and_wire_materials_match_cpu_gap_and_dpr2_rounding() {
    use fret_render::{Color, DrawList, Rect, UiSurface};
    use fret_wgpu::{BackdropSource, PassTargetKey, Rgba8Readback, UiRenderPass, WgpuUiRenderer};
    use jellyflow::{
        CanvasEngine, CanvasPoint, CanvasProfile, CanvasSize, Edge, EdgeCrossingPolicy,
        EdgeMarkerKind, EdgeRoute, Graph, GraphStore, MotionProfile, Node,
    };

    let instance = wgpu::Instance::default();
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        return;
    };
    if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
        return;
    }
    let Ok((device, queue)) = pollster::block_on(adapter.request_device(&Default::default()))
    else {
        return;
    };
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let grid_mat = fret_wgpu::register_quad_material(
        &device,
        &mut renderer,
        fret_graph::GRAPH_GRID_MATERIAL,
        fret_graph::GRAPH_GRID_SHADER_WGSL,
    )
    .expect("grid material");
    let wire_mat = fret_wgpu::register_quad_material(
        &device,
        &mut renderer,
        fret_graph::GRAPH_WIRE_MATERIAL,
        fret_graph::GRAPH_WIRE_SHADER_WGSL,
    )
    .expect("wire material");

    // Two crossing straight wires: thick 12 px horizontal red wire behind a vertical blue wire
    // with a 10 px Gap crossing policy. GPU Butt caps must leave the gap center strictly background.
    let mut graph = Graph::new();
    let n = |g: &mut Graph, x, y| {
        g.add_node(
            Node::new("Op", CanvasPoint::new(x, y), ()).with_fixed_size(CanvasSize::new(20., 20.)),
        )
    };
    let left = n(&mut graph, 20., 90.);
    let right = n(&mut graph, 220., 90.);
    let top = n(&mut graph, 120., 20.);
    let bottom = n(&mut graph, 120., 160.);
    let e_horiz = graph.add_edge(
        Edge::between_nodes(left, right)
            .with_id(jellyflow::EdgeId::from_u64(1))
            .with_route(EdgeRoute::Straight)
            .with_target_marker(EdgeMarkerKind::None),
    );
    let _e_vert = graph.add_edge(
        Edge::between_nodes(top, bottom)
            .with_id(jellyflow::EdgeId::from_u64(2))
            .with_route(EdgeRoute::Straight)
            .with_target_marker(EdgeMarkerKind::None),
    );

    let ui_src = r#"@fret(1)
export component Main() {
    stack(w: 260px, h: 200px) {
        render_slot(key: "pane", size: .fill, hit: .opaque, focusable: true, a11y_label: "Test")
    }
}"#;
    let compiled = fret_data::parse_blueprint(ui_src)
        .unwrap()
        .compile(&[fret_base::CONTROL_TAGS, &[fret_graph::GRAPH_CANVAS_TAG]].concat())
        .unwrap();
    let mut tree = fret_core::UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mount = compiled
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let pane = tree.find_by_key(mount.root(), "pane").unwrap();

    let mut profile = CanvasProfile::default().with_motion(MotionProfile::instant());
    profile.scene.edge_crossings = EdgeCrossingPolicy::Gap {
        width_px: 10.0,
        max_crossings: 8,
    };
    let mut engine = CanvasEngine::new(profile);
    engine.hide_minimap_override();
    let mut bridge = fret_graph::JellyflowFretBridge::mount(
        &mut tree,
        &mount,
        pane,
        engine,
        GraphStore::new(graph),
    )
    .unwrap()
    .with_edge_style(|g, id, _, _| {
        let edge = &g.edges[&id];
        let horiz = (g.nodes[&edge.source].pos.y - g.nodes[&edge.target].pos.y).abs() < 1.0;
        let color = if horiz {
            Color::from_srgb8(240, 40, 40, 255)
        } else {
            Color::from_srgb8(40, 120, 240, 255)
        };
        Some(
            fret_graph::EdgeInk::solid(color)
                .with_width(if horiz { 12.0 } else { 2.0 })
                .with_target_marker(EdgeMarkerKind::None),
        )
    });

    let mut paint = fret_graph::GraphPaint::dark();
    paint.background = Color::from_srgb8(16, 18, 22, 255);
    paint.grid_minor = Color::from_srgb8(200, 200, 200, 255);
    paint.grid_major = Color::from_srgb8(255, 255, 255, 255);
    paint.scale_factor = 2.0;
    paint.grid_material = Some(grid_mat);
    paint.wire_material = Some(wire_mat);
    bridge.set_paint(paint);
    let frame = bridge
        .update_frame(Rect::new(0., 0., 260., 200.), |_, _, _| {})
        .expect("frame");
    let horiz_item = frame
        .edge_plan
        .resting_edges
        .iter()
        .find(|e| e.source == left)
        .expect("horiz edge");
    let horiz_gaps = frame.edge_plan.crossing_gaps(horiz_item);
    assert!(
        !horiz_gaps.is_empty(),
        "expected horizontal edge to have a crossing gap; resting={:?}",
        frame
            .edge_plan
            .resting_edges
            .iter()
            .map(|e| (e.source, frame.edge_plan.crossing_gaps(e).to_vec()))
            .collect::<Vec<_>>()
    );
    let _ = e_horiz;
    let gap_center = horiz_gaps[0].center_canvas;
    let mut draw = DrawList::new();
    bridge.record_sandwich(&mut draw, |_, _, _| {});

    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let [w, h] = [520u32, 400u32]; // 260x200 at DPR 2.0
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("graph_gpu_pixel_test"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    let mut pass = renderer.create_pass_state();
    renderer
        .prepare(
            &mut pass,
            &queue,
            &draw,
            PassTargetKey::new(format),
            UiSurface::Offscreen {
                width: 260.,
                height: 200.,
                scale_factor: 2.0,
            },
        )
        .unwrap();
    let mut enc = device.create_command_encoder(&Default::default());
    renderer
        .prepare_layers(
            &mut pass,
            &mut enc,
            [w, h],
            BackdropSource::Clear(wgpu::Color::BLACK),
        )
        .unwrap();
    {
        let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        renderer
            .render_screen(&pass, &mut UiRenderPass::new(&mut rpass, [w, h]))
            .unwrap();
    }
    let pixels = Rgba8Readback::new([w, h], &device.limits())
        .unwrap()
        .read(&device, &queue, enc, &tex)
        .unwrap();
    let px = |x: u32, y: u32| -> [u8; 4] {
        let off = ((y * w + x) * 4) as usize;
        [
            pixels[off],
            pixels[off + 1],
            pixels[off + 2],
            pixels[off + 3],
        ]
    };

    // 1) DPR 2 half-away rounding parity: dot at logical (24, 24) has 3px diameter -> snapped_tl = 47..50 -> center pixel (48, 48) is bright.
    let dot_px = px(48, 48);
    let bg_px = px(60, 48);
    assert!(
        dot_px[0] > bg_px[0] + 60,
        "expected DPR=2 procedural dot at physical (48,48): dot={dot_px:?}, bg={bg_px:?}"
    );
    // 2) Thick 12px red wire renders brightly outside the crossing (logical x=70, y=100 -> physical 140, 200).
    let red_wire = px(140, 200);
    assert!(
        red_wire[0] > 180 && red_wire[2] < 80,
        "expected batched GPU red wire at (140,200), got {red_wire:?}"
    );
    // 3) Inside the 10px Gap (3px left of crossing center, well inside ±5px gap and outside the
    //    2px vertical wire, yet inside the 6px radius a buggy Round cap would protrude into) must
    //    remain background, never red!
    let gx = ((gap_center.x - 3.0) * 2.0).round() as u32;
    let gy = (gap_center.y * 2.0).round() as u32;
    let gap_px = px(gx, gy);
    assert!(
        gap_px[0] < 60,
        "12px GPU wire round cap invaded 10px Gap at physical ({gx},{gy}) (center={gap_center:?}): {gap_px:?}"
    );
}

#[test]
fn gpu_wire_miter_premul_gradient_near_gap_bend_and_non_integer_zoom_grid_parity() {
    use fret_render::{Color, DrawList, Rect, UiSurface};
    use fret_wgpu::{BackdropSource, PassTargetKey, Rgba8Readback, UiRenderPass, WgpuUiRenderer};
    use jellyflow::{
        CanvasEngine, CanvasPoint, CanvasProfile, CanvasSize, Edge, EdgeCrossingPolicy, EdgeId,
        EdgeMarkerKind, EdgeRoute, Graph, GraphStore, MotionProfile, Node, Port, PortDirection,
        ViewportTransform,
    };

    let instance = wgpu::Instance::default();
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        return;
    };
    if adapter.get_info().device_type == wgpu::DeviceType::Cpu {
        return;
    }
    let Ok((device, queue)) = pollster::block_on(adapter.request_device(&Default::default()))
    else {
        return;
    };
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let grid_mat = fret_wgpu::register_quad_material(
        &device,
        &mut renderer,
        fret_graph::GRAPH_GRID_MATERIAL,
        fret_graph::GRAPH_GRID_SHADER_WGSL,
    )
    .expect("grid material");
    let wire_mat = fret_wgpu::register_quad_material(
        &device,
        &mut renderer,
        fret_graph::GRAPH_WIRE_MATERIAL,
        fret_graph::GRAPH_WIRE_SHADER_WGSL,
    )
    .expect("wire material");

    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let render_draw = |renderer: &mut WgpuUiRenderer,
                       draw: &DrawList,
                       logical: [f32; 2],
                       scale: f32|
     -> (Vec<u8>, u32, u32) {
        let w = (logical[0] * scale).round() as u32;
        let h = (logical[1] * scale).round() as u32;
        let tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("graph_gpu_round2_pixel_test"),
            size: wgpu::Extent3d {
                width: w,
                height: h,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = tex.create_view(&Default::default());
        let mut pass = renderer.create_pass_state();
        renderer
            .prepare(
                &mut pass,
                &queue,
                draw,
                PassTargetKey::new(format),
                UiSurface::Offscreen {
                    width: logical[0],
                    height: logical[1],
                    scale_factor: scale,
                },
            )
            .unwrap();
        let mut enc = device.create_command_encoder(&Default::default());
        renderer
            .prepare_layers(
                &mut pass,
                &mut enc,
                [w, h],
                BackdropSource::Clear(wgpu::Color::BLACK),
            )
            .unwrap();
        {
            let mut rpass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            renderer
                .render_screen(&pass, &mut UiRenderPass::new(&mut rpass, [w, h]))
                .unwrap();
        }
        let pixels = Rgba8Readback::new([w, h], &device.limits())
            .unwrap()
            .read(&device, &queue, enc, &tex)
            .unwrap();
        (pixels, w, h)
    };

    let ui_src = r#"@fret(1)
export component Main() {
    stack(w: 280px, h: 240px) {
        render_slot(key: "pane", size: .fill, hit: .opaque, focusable: true, a11y_label: "Test")
    }
}"#;
    let compiled = fret_data::parse_blueprint(ui_src)
        .unwrap()
        .compile(&[fret_base::CONTROL_TAGS, &[fret_graph::GRAPH_CANVAS_TAG]].concat())
        .unwrap();

    // 1) Non-integer zoom (0.9, 1.15) DPR=2 grid dot parity between procedural GPU grid and CPU SdfQuad grid.
    for (zoom, pan) in [
        (0.9f32, CanvasPoint::new(0.0, 0.0)),
        (0.9f32, CanvasPoint::new(3.0, 0.0)),
        (1.15f32, CanvasPoint::new(13.5, -7.25)),
    ] {
        let mut tree = fret_core::UiTree::new();
        let mut store = fret_data::DataStore::new();
        let mount = compiled
            .mount(&mut tree, &mut store, "Main", Default::default())
            .unwrap();
        let pane = tree.find_by_key(mount.root(), "pane").unwrap();
        let mut engine =
            CanvasEngine::new(CanvasProfile::default().with_motion(MotionProfile::instant()));
        engine.hide_minimap_override();
        engine.set_viewport(ViewportTransform::new(pan, zoom).unwrap());
        let mut bridge = fret_graph::JellyflowFretBridge::mount(
            &mut tree,
            &mount,
            pane,
            engine,
            GraphStore::new(Graph::<(), (), ()>::new()),
        )
        .unwrap();

        let mut base_paint = fret_graph::GraphPaint::dark();
        base_paint.background = Color::from_srgb8(0, 0, 0, 255);
        base_paint.grid_minor = Color::from_srgb8(240, 240, 240, 255);
        base_paint.grid_major = Color::from_srgb8(255, 255, 255, 255);
        base_paint.scale_factor = 2.0;

        let mut cpu_draw = DrawList::new();
        bridge.set_paint(base_paint);
        bridge.update_frame(Rect::new(0., 0., 280., 240.), |_, _, _| {});
        bridge.record_sandwich(&mut cpu_draw, |_, _, _| {});

        let mut gpu_paint = base_paint;
        gpu_paint.grid_material = Some(grid_mat);
        let mut gpu_draw = DrawList::new();
        bridge.set_paint(gpu_paint);
        bridge.update_frame(Rect::new(0., 0., 280., 240.), |_, _, _| {});
        bridge.record_sandwich(&mut gpu_draw, |_, _, _| {});

        let (cpu_px, w, h) = render_draw(&mut renderer, &cpu_draw, [280., 240.], 2.0);
        let (gpu_px, _, _) = render_draw(&mut renderer, &gpu_draw, [280., 240.], 2.0);

        // Compare column-wise horizontal dot profiles (left-edge and centroid of every dot run).
        let dot_runs = |buf: &[u8]| -> Vec<(u32, f32)> {
            let mut col_bright = vec![0u32; w as usize];
            for y in 0..h {
                for x in 0..w {
                    let r = buf[((y * w + x) * 4) as usize];
                    if r > 120 {
                        col_bright[x as usize] += u32::from(r);
                    }
                }
            }
            let mut runs = Vec::new();
            let mut x = 0usize;
            while x < w as usize {
                if col_bright[x] > 0 {
                    let start = x;
                    let mut sum_w = 0f64;
                    let mut sum_wx = 0f64;
                    while x < w as usize && col_bright[x] > 0 {
                        sum_w += col_bright[x] as f64;
                        sum_wx += (x as f64) * (col_bright[x] as f64);
                        x += 1;
                    }
                    runs.push((start as u32, (sum_wx / sum_w) as f32));
                } else {
                    x += 1;
                }
            }
            runs
        };
        let cpu_runs = dot_runs(&cpu_px);
        let gpu_runs = dot_runs(&gpu_px);
        assert!(
            cpu_runs.len() >= 8,
            "expected >= 8 grid dot columns for zoom={zoom}, got {}",
            cpu_runs.len()
        );
        assert_eq!(
            cpu_runs.len(),
            gpu_runs.len(),
            "zoom={zoom} pan={pan:?}: dot column count mismatch CPU={} GPU={}",
            cpu_runs.len(),
            gpu_runs.len()
        );
        for (idx, ((c_left, c_cx), (g_left, g_cx))) in cpu_runs.iter().zip(&gpu_runs).enumerate() {
            assert_eq!(
                c_left, g_left,
                "zoom={zoom} pan={pan:?} col {idx}: left physical pixel drifted CPU={c_left} GPU={g_left}"
            );
            assert!(
                (c_cx - g_cx).abs() < 0.2,
                "zoom={zoom} pan={pan:?} col {idx}: centroid drifted CPU={c_cx:.3} GPU={g_cx:.3}"
            );
        }
    }

    // 2) Translucent 50% alpha 90-degree wire corner + premultiplied linear gradient + near-gap bend.
    let mut graph = Graph::new();
    let add_box = |g: &mut Graph, x, y| {
        let id = g.add_node(
            Node::new("Op", CanvasPoint::new(x, y), ()).with_fixed_size(CanvasSize::new(20., 20.)),
        );
        let p_in = g.add_port(Port::new(id, "in", PortDirection::In));
        let p_out = g.add_port(Port::new(id, "out", PortDirection::Out));
        (id, p_in, p_out)
    };
    // 90-degree translucent red wire: (40, 60) -> (140, 60) -> (140, 140)
    let (c_src, _, c_out) = add_box(&mut graph, 20., 50.);
    let (c_dst, c_in, _) = add_box(&mut graph, 140., 130.);
    let _e_corner = graph.add_edge(
        Edge::between_ports(c_src, c_out, c_dst, c_in)
            .with_id(EdgeId::from_u64(10))
            .with_route(EdgeRoute::Straight)
            .with_waypoints(vec![CanvasPoint::new(140., 60.)])
            .with_target_marker(EdgeMarkerKind::None),
    );
    // Premultiplied linear gradient wire: opaque red (1,0,0,1) -> transparent blue (0,0,1,0) along y=24
    let (g_src, _, g_out) = add_box(&mut graph, 20., 14.);
    let (g_dst, g_in, _) = add_box(&mut graph, 220., 14.);
    let _e_grad = graph.add_edge(
        Edge::between_ports(g_src, g_out, g_dst, g_in)
            .with_id(EdgeId::from_u64(11))
            .with_route(EdgeRoute::Straight)
            .with_target_marker(EdgeMarkerKind::None),
    );
    // Thick 12px opaque green wire with an interior bend 3px before a 10px Gap at x=190, y=190.
    let (b_src, _, b_out) = add_box(&mut graph, 20., 178.);
    let (b_dst, b_in, _) = add_box(&mut graph, 240., 180.);
    let (v_top, _, v_out) = add_box(&mut graph, 180., 146.);
    let (v_bot, v_in, _) = add_box(&mut graph, 180., 214.);
    let _e_bend = graph.add_edge(
        Edge::between_ports(b_src, b_out, b_dst, b_in)
            .with_id(EdgeId::from_u64(1))
            .with_route(EdgeRoute::Straight)
            .with_waypoints(vec![CanvasPoint::new(182., 190.)])
            .with_target_marker(EdgeMarkerKind::None),
    );
    let _e_cross = graph.add_edge(
        Edge::between_ports(v_top, v_out, v_bot, v_in)
            .with_id(EdgeId::from_u64(2))
            .with_route(EdgeRoute::Straight)
            .with_target_marker(EdgeMarkerKind::None),
    );

    let mut tree = fret_core::UiTree::new();
    let mut store = fret_data::DataStore::new();
    let mount = compiled
        .mount(&mut tree, &mut store, "Main", Default::default())
        .unwrap();
    let pane = tree.find_by_key(mount.root(), "pane").unwrap();
    let mut profile = CanvasProfile::default().with_motion(MotionProfile::instant());
    profile.scene.edge_crossings = EdgeCrossingPolicy::Gap {
        width_px: 10.0,
        max_crossings: 8,
    };
    let mut engine = CanvasEngine::new(profile);
    engine.hide_minimap_override();
    let mut bridge = fret_graph::JellyflowFretBridge::mount(
        &mut tree,
        &mount,
        pane,
        engine,
        GraphStore::new(graph),
    )
    .unwrap()
    .with_edge_style(|_, id, _, _| {
        if id == EdgeId::from_u64(10) {
            Some(
                fret_graph::EdgeInk::solid(Color::from_linear(1.0, 0.0, 0.0, 0.5))
                    .with_width(16.0)
                    .with_target_marker(EdgeMarkerKind::None),
            )
        } else if id == EdgeId::from_u64(11) {
            Some(
                fret_graph::EdgeInk::gradient(
                    Color::from_linear(1.0, 0.0, 0.0, 1.0),
                    Color::from_linear(0.0, 0.0, 1.0, 0.0),
                )
                .with_width(10.0)
                .with_target_marker(EdgeMarkerKind::None),
            )
        } else if id == EdgeId::from_u64(1) {
            Some(
                fret_graph::EdgeInk::solid(Color::from_srgb8(32, 230, 48, 255))
                    .with_width(12.0)
                    .with_target_marker(EdgeMarkerKind::None),
            )
        } else {
            Some(
                fret_graph::EdgeInk::solid(Color::from_srgb8(40, 120, 240, 255))
                    .with_width(2.0)
                    .with_target_marker(EdgeMarkerKind::None),
            )
        }
    });

    let mut paint = fret_graph::GraphPaint::dark();
    paint.background = Color::from_srgb8(0, 0, 0, 255);
    paint.show_grid = false;
    paint.scale_factor = 1.0;
    paint.wire_material = Some(wire_mat);
    bridge.set_paint(paint);
    let frame = bridge
        .update_frame(Rect::new(0., 0., 280., 240.), |_, _, _| {})
        .expect("frame");
    let bend_item = frame
        .edge_plan
        .resting_edges
        .iter()
        .find(|e| e.source == b_src)
        .expect("bend edge");
    let bend_gap = frame.edge_plan.crossing_gaps(bend_item)[0].center_canvas;
    let mut draw = DrawList::new();
    bridge.record_sandwich(&mut draw, |_, _, _| {});

    let (pixels, w, _) = render_draw(&mut renderer, &draw, [280., 240.], 1.0);
    let px = |x: u32, y: u32| -> [u8; 4] {
        let off = ((y * w + x) * 4) as usize;
        [
            pixels[off],
            pixels[off + 1],
            pixels[off + 2],
            pixels[off + 3],
        ]
    };

    // (a) Translucent 90-degree corner at (140, 60) with half_w=8:
    // Both outer corner (144, 56) and inner corner (136, 64) must match single-layer shaft (90, 60)
    // (~188 sRGB red) with zero gap on outside and zero 0.75 double-blend (~224) on inside!
    let shaft = px(90, 60);
    let outer = px(144, 56);
    let inner = px(136, 64);
    assert!(
        shaft[0] >= 175 && shaft[0] <= 200,
        "unexpected 50% linear red shaft sRGB: {shaft:?}"
    );
    assert!(
        outer[0].abs_diff(shaft[0]) <= 4,
        "translucent 90-deg outer corner had gap/mismatch: outer={outer:?}, shaft={shaft:?}"
    );
    assert!(
        inner[0].abs_diff(shaft[0]) <= 4,
        "translucent 90-deg inner corner double-blended: inner={inner:?}, shaft={shaft:?}"
    );

    // (b) Premultiplied linear gradient midpoint at (130, 24) must have bright red and ZERO blue bleed.
    let mid = px(130, 24);
    assert!(
        mid[0] >= 170 && mid[2] <= 2,
        "premultiplied linear gradient leaked transparent blue chroma at midpoint: {mid:?}"
    );

    // (c) Thick 12px green wire with interior bend 3px before 10px Gap must NOT invade the Gap.
    let gx = (bend_gap.x - 3.0).round() as u32;
    let gy = bend_gap.y.round() as u32;
    let gap_px = px(gx, gy);
    assert!(
        gap_px[1] < 40,
        "near-gap interior bend round cap invaded 10px Gap at ({gx},{gy}) (center={bend_gap:?}): {gap_px:?}"
    );
}
