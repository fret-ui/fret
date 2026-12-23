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
    assert!(f.minimap_projection.is_some());
    assert_eq!(f.offscreen_indicators.len(), 1);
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
            .any(|e| !e.crossing_gaps.is_empty())
    );
    Ok(())
}
#[test]
fn drag_and_history_update_inspector() -> Result<()> {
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
    r.button("undo", KeyCode::Enter)?;
    r.settle()?;
    assert_eq!(r.value("graph.x"), &UiValue::F64(92.));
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
    for _ in 0..4 {
        out.clear();
        r.app.draw(&mut out);
    }
    assert!(!out.glyphs().is_empty());
    let allocations = allocation_counter::measure(|| {
        for _ in 0..10 {
            out.clear();
            r.app.draw(&mut out);
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
    Ok(())
}

#[test]
fn navigation_preferences_and_offscreen_indicator() -> Result<()> {
    let mut r = Rig::new()?;
    r.button("motion", KeyCode::Enter)?;
    assert!(r.app.bridge.engine().reduce_motion());
    let arrow = r.app.bridge.frame().unwrap().offscreen_indicators[0]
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
    r.mouse(
        PointerPhase::Down(PointerButton::Primary),
        r.local(264., 204.),
    )?;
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
    r.send(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    })?;
    r.click(r.local(336., 248.))?;
    assert!(!r.app.bridge.frame().unwrap().reconnect_knobs.is_empty());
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
