//! Hostless Shader Studio, shared by native tests and the two browser presenters.
use crate::{
    frame::{PresentableFrame, Size, next_frame_source_id},
    input,
};
use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_core::{
    FrameClockSample, PointerId,
    input::{PointerPhase, ScrollPhase},
    paint::PaintCache,
};
use fret_data::{
    frame::SurfaceFrame,
    runtime::{BundleMountOptions, FretBundle},
};
use fret_graph::GRAPH_CANVAS_TAG;
use fret_render::{DamageRegion, DrawList, MaterialId};
use serde::Serialize;
use std::time::Duration;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
#[path = "renderer.rs"]
mod renderer;
#[path = "sphere.rs"]
mod sphere;

type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
include!(concat!(env!("OUT_DIR"), "/workbench.rs"));
const BUNDLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/graph.fretb"));

pub(super) struct HostedSurface {
    tree: UiTree,
    store: DataStore,
    controls: BaseRuntime,
    root: NodeId,
    text: TextLayoutCache,
    paint: PaintCache,
    list: DrawList,
}
impl HostedSurface {
    fn runtime(&mut self) -> UiSurfaceRuntime<'_> {
        UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut self.tree,
                store: &mut self.store,
                text: &mut self.text,
                paint_cache: &mut self.paint,
                draw_list: &mut self.list,
            },
            &mut self.controls,
        )
    }
}

#[derive(Serialize)]
struct Snapshot<'a> {
    zoom_pct: u32,
    lod: &'a str,
    nodes: usize,
    edges: usize,
    selected: usize,
    active_node_announcement: &'a str,
    undo_len: usize,
    can_undo: bool,
    can_redo: bool,
    grid: bool,
    minimap: bool,
    theme: &'static str,
    wake_parked: bool,
    material_rev: u32,
    wgsl: &'a str,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct HudKey {
    zoom_pct: u32,
    lod: u8,
    nodes: usize,
    edges: usize,
    selected: usize,
    theme: &'static str,
    announcement_rev: u64,
}

#[derive(Serialize)]
struct HudTelemetry<'a> {
    zoom_pct: u32,
    lod: &'a str,
    nodes: usize,
    edges: usize,
    selected: usize,
    theme: &'static str,
    active_node_announcement: Option<&'a str>,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct NodeGraphWeb {
    app: Workbench,
    ui: HostedSurface,
    sphere: sphere::Sphere,
    source: u64,
    size: Size,
    epoch: u64,
    last_raf_ns: Option<u64>,
    painted: u64,
    wake: WakeDemand,
    background_pan: Option<PointerId>,
    damage: DamageRegion,
    announcement_key: Option<(usize, Option<CardId>, bool)>,
    announcement: String,
    announcement_rev: u64,
    last_hud_key: Option<HudKey>,
    last_sent_announcement_rev: u64,
}

impl NodeGraphWeb {
    fn mount(inter: &[u8], mono: &[u8], mac: bool, reduced: bool) -> Result<Self> {
        let mut text = TextLayoutCache::new();
        for font in [inter, mono] {
            if text.register_font_bytes(font) == 0 {
                return Err("Could not register Shader Studio font".into());
            }
        }
        let mut tree = UiTree::new();
        tree.set_shortcut_platform(if mac {
            ShortcutPlatform::MacOs
        } else {
            ShortcutPlatform::Control
        });
        tree.set_reduced_motion(reduced);
        let mut store = DataStore::new();
        let paths = [
            "graph.theme",
            "graph.title",
            "graph.category",
            "graph.wake",
            "graph.grid",
            "graph.minimap",
            "graph.reduced",
            "graph.can_undo",
            "graph.can_redo",
            "graph.has_node",
            "graph.muted",
            "graph.zoom",
            "graph.x",
            "graph.y",
            "graph.cursor_x",
            "graph.cursor_y",
            "graph.selected",
            "graph.incoming",
            "graph.outgoing",
            "graph.nodes",
            "graph.edges",
            "graph.depth",
            "graph.roughness",
            "graph.metallic",
            "graph.bloom",
            "graph.exposure",
            "graph.wgsl",
            "graph.lod",
        ]
        .map(|name| store.path(name));
        let tags = [CONTROL_TAGS, &[GRAPH_CANVAS_TAG]].concat();
        let assets: &[([u8; 16], &[u8])] = include!(concat!(env!("OUT_DIR"), "/graph_icons.rs"));
        let icons = assets
            .iter()
            .map(|&(digest, bytes)| {
                Ok((
                    digest,
                    fret_render::Icon::from_svg_bytes(bytes).ok_or("invalid workbench icon")?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let mount = FretBundle::from_fretb(BUNDLE, &Default::default())?.mount(
            "Workbench",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_tags(&tags)
                .with_extern_paths(&paths)
                .with_actions(&["graph.command"])
                .with(|o| {
                    o.capture_properties = true;
                    o.icons = &icons;
                }),
        )?;
        let root = mount.root();
        let mut controls = BaseRuntime::default();
        controls.attach_bundle(&mut tree, &mut store, &mount)?;
        let mut app = Workbench::new(&mut tree, mount)?;
        app.bridge.set_host_reduce_motion(&mut tree, reduced);
        app.publish(&mut store);
        let mut paint = PaintCache::new();
        paint.enable_damage_tracking();
        let mut web = Self {
            app,
            ui: HostedSurface {
                tree,
                store,
                controls,
                root,
                text,
                paint,
                list: DrawList::new(),
            },
            sphere: sphere::Sphere::new(),
            source: next_frame_source_id(),
            size: Size::with_max_edge(1440., 860., 1., 4096),
            epoch: 0,
            last_raf_ns: None,
            painted: 0,
            wake: WakeDemand::ContinuousFrame,
            background_pan: None,
            damage: DamageRegion::FULL,
            announcement_key: None,
            announcement: String::new(),
            announcement_rev: 0,
            last_hud_key: None,
            last_sent_announcement_rev: 0,
        };
        web.refresh_announcement();
        Ok(web)
    }

    pub(super) fn set_gpu_materials(&mut self, grid: Option<MaterialId>, wire: Option<MaterialId>) {
        if self.app.paint.grid_material != grid || self.app.paint.wire_material != wire {
            self.app.paint.grid_material = grid;
            self.app.paint.wire_material = wire;
            self.ui.tree.mark_dirty(self.app.pane, DirtyFlags::PAINT);
        }
    }

    // Route a plain background drag through the existing middle-button lease.
    // Keep modified marquee selection, ports, edge handles and minimap hits intact.
    fn route_pan(&mut self, event: &mut InputEvent) {
        use fret_core::PointerButton::{Middle, Primary};
        match event {
            InputEvent::PointerDown { id, point, button }
                if *button == Primary
                    && self.background_pan.is_none()
                    && !self.app.bridge.engine().has_active_gesture() =>
            {
                let mods = self.ui.tree.input_modifiers();
                if mods.ctrl || mods.shift || mods.alt || mods.meta {
                    return;
                }
                let Some(r) = self.ui.tree.visual_bounds(self.app.pane) else {
                    return;
                };
                let bridge = &self.app.bridge;
                if r.contains(point[0], point[1])
                    && bridge.hit_test(ViewPoint::new(point[0] - r.x, point[1] - r.y))
                        == Some(jellyflow::HitTarget::Background)
                {
                    let _ = self.ui.tree.set_focus_for_seat(
                        self.ui.root,
                        SeatId::PRIMARY,
                        self.app.pane,
                    );
                    self.background_pan = Some(*id);
                    *button = Middle;
                }
            }
            InputEvent::PointerUp { id, button, .. }
                if *button == Primary && Some(*id) == self.background_pan =>
            {
                *button = Middle;
                self.background_pan = None;
            }
            InputEvent::PointerCancel { id } if Some(*id) == self.background_pan => {
                self.background_pan = None
            }
            InputEvent::WindowFocus(false) => self.background_pan = None,
            _ => {}
        }
    }

    fn dispatch(&mut self, mut event: InputEvent) -> Result<bool, String> {
        self.route_pan(&mut event);
        let ui = &mut self.ui;
        let app = &mut self.app;
        let response = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event.clone(),
            Default::default(),
        );
        let batch = ui
            .runtime()
            .publish([&mut app.mount], |tree, _, mount, delta| {
                app.bridge.sync_mount(tree, mount, delta);
            })
            .map_err(|e| e.to_string())?;
        let now = ui.tree.frame_monotonic_ns();
        let effects = app
            .bridge
            .handle_input(&mut ui.tree, ui.root, &event, &response, now, false);
        if let InputEvent::PointerMove { point, .. } = event
            && let Some(r) = ui.tree.visual_bounds(app.pane)
            && r.contains(point[0], point[1])
        {
            app.pointer = [point[0] - r.x, point[1] - r.y];
        }
        for item in batch.into_published_actions() {
            if item.is_deliverable_in(&ui.tree)
                && let UiAction::Trigger {
                    action,
                    payload: Some(UiValue::Str(id)),
                    ..
                } = item.action
                && ui.store.action_interner().resolve(action) == Some("graph.command")
            {
                app.command(ui, &id);
            }
        }
        if effects.redraw || effects.consumed {
            ui.tree.mark_dirty(app.pane, DirtyFlags::PAINT);
        }
        Ok(response.consumed || effects.consumed)
    }

    fn frame(&self) -> PresentableFrame<'_> {
        PresentableFrame {
            source: self.source,
            size: self.size,
            painted: self.painted,
            list: &self.ui.list,
            text: &self.ui.text,
            damage: self.damage,
        }
    }

    fn refresh_announcement(&mut self) {
        let doc = self.app.bridge.store();
        let view = self.app.bridge.engine().view();
        let selected = view.selection().nodes.len() + view.selection().edges.len();
        let active_id = self.app.selected();
        let active_node = active_id.and_then(|id| doc.graph().nodes.get(&id));
        let key = (selected, active_id, active_node.is_some_and(|n| n.muted));
        if self.announcement_key == Some(key) {
            return;
        }
        self.announcement_key = Some(key);
        self.announcement.clear();
        use std::fmt::Write as _;
        match (selected, active_node) {
            (0, _) => self.announcement.push_str("No selection"),
            (1, Some(node)) => {
                let muted = if node.muted { ", muted" } else { "" };
                let _ = write!(
                    self.announcement,
                    "{} ({}{})",
                    node.data,
                    node.kind.as_str(),
                    muted
                );
            }
            (count, Some(node)) => {
                let _ = write!(
                    self.announcement,
                    "{count} items selected, active: {} ({})",
                    node.data,
                    node.kind.as_str()
                );
            }
            (count, None) => {
                let _ = write!(self.announcement, "{count} items selected");
            }
        }
        self.announcement_rev += 1;
    }

    fn hud_key(&self) -> (HudKey, &'static str) {
        let doc = self.app.bridge.store();
        let view = self.app.bridge.engine().view();
        let zoom = view.viewport().zoom;
        let (lod_id, lod_str) = match zoom {
            z if z < 0.32 => (2u8, "overview"),
            z if z < 0.72 => (1u8, "compact"),
            _ => (0u8, "full"),
        };
        let key = HudKey {
            zoom_pct: (zoom * 100.).round() as u32,
            lod: lod_id,
            nodes: doc
                .graph()
                .nodes
                .values()
                .filter(|n| !n.is_container)
                .count(),
            edges: doc.graph().edges.len(),
            selected: view.selection().nodes.len() + view.selection().edges.len(),
            theme: self.app.theme,
            announcement_rev: self.announcement_rev,
        };
        (key, lod_str)
    }

    fn snapshot(&self) -> Snapshot<'_> {
        let doc = self.app.bridge.store();
        let view = self.app.bridge.engine().view();
        let value = |name| {
            self.ui
                .store
                .find_path(name)
                .and_then(|p| self.ui.store.get(p))
                .and_then(UiValue::as_str)
                .unwrap_or_default()
        };
        let selected = view.selection().nodes.len() + view.selection().edges.len();
        Snapshot {
            zoom_pct: (view.viewport().zoom * 100.).round() as u32,
            lod: value("graph.lod"),
            nodes: doc
                .graph()
                .nodes
                .values()
                .filter(|n| !n.is_container)
                .count(),
            edges: doc.graph().edges.len(),
            selected,
            active_node_announcement: &self.announcement,
            undo_len: doc.undo_len(),
            can_undo: doc.can_undo(),
            can_redo: doc.can_redo(),
            grid: self.app.paint.show_grid,
            minimap: self.app.minimap,
            theme: self.app.theme,
            wake_parked: self.wake == WakeDemand::Parked,
            material_rev: self.sphere.material_rev,
            wgsl: value("graph.wgsl"),
        }
    }
}

fn phase(name: &str) -> ScrollPhase {
    match name {
        "start" => ScrollPhase::Started,
        "end" => ScrollPhase::Ended,
        "cancel" => ScrollPhase::Cancelled,
        _ => ScrollPhase::Moved,
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl NodeGraphWeb {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new(inter: &[u8], mono: &[u8], mac: bool, reduced: bool) -> Result<Self, String> {
        Self::mount(inter, mono, mac, reduced).map_err(|e| e.to_string())
    }
    pub fn resize(&mut self, width: f32, height: f32, dpr: f32) {
        let size = Size::with_max_edge(width, height, dpr, 4096);
        if self.size != size {
            self.size = size;
            self.ui
                .tree
                .mark_dirty(self.ui.root, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        }
    }
    /// Advances the host monotonic clock before dispatching input out of a parked idle state
    /// without altering the frame-to-frame RAF delta tracked by [`Self::tick`].
    pub fn sync_clock(&mut self, now_ms: f64) {
        if now_ms.is_finite() && now_ms >= 0.0 {
            let now = (now_ms * 1e6) as u64;
            self.ui.tree.sample_frame_time(now);
            self.ui.controls.sample_timer_time(&self.ui.tree, now);
        }
    }
    pub fn command(&mut self, id: &str) {
        self.app.command(&mut self.ui, id);
    }
    pub fn pointer(
        &mut self,
        kind: &str,
        device: &str,
        id: u32,
        button: i16,
        sample: &[f32],
        modifiers: u8,
    ) -> Result<bool, String> {
        self.ui
            .tree
            .set_input_modifiers(input::modifiers(modifiers));
        let (xy, delta) = sample.split_at(sample.len().min(2));
        match input::pointer(kind, device, id, button, xy, delta) {
            Some(event) => self.dispatch(event),
            None => Ok(false),
        }
    }
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, bits: u8) -> Result<bool, String> {
        self.dispatch(
            PointerPhase::Wheel([dx, dy], input::modifiers(bits)).at(PointerId::Mouse, [x, y]),
        )
    }
    pub fn trackpad_scroll(
        &mut self,
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        bits: u8,
        state: &str,
    ) -> Result<bool, String> {
        self.dispatch(InputEvent::TrackpadScroll {
            id: PointerId::Mouse,
            point: [x, y],
            delta: [dx, dy],
            modifiers: input::modifiers(bits),
            phase: phase(state),
        })
    }
    pub fn pinch(&mut self, x: f32, y: f32, delta: f64, state: &str) -> Result<bool, String> {
        self.dispatch(InputEvent::Pinch {
            pointer: PointerId::Mouse,
            position: [x, y],
            delta,
            phase: phase(state),
        })
    }
    pub fn key_down(
        &mut self,
        key: &str,
        code: &str,
        bits: u8,
        repeat: bool,
    ) -> Result<bool, String> {
        self.dispatch(input::keyboard(key, code, bits, true, repeat))
    }
    pub fn key_up(&mut self, key: &str, code: &str, bits: u8) -> Result<bool, String> {
        self.dispatch(input::keyboard(key, code, bits, false, false))
    }
    pub fn window_focus(&mut self, focused: bool) -> Result<(), String> {
        self.dispatch(InputEvent::WindowFocus(focused))?;
        if focused && self.ui.tree.focused().is_none() {
            let _ = self
                .ui
                .tree
                .set_focus_for_seat(self.ui.root, SeatId::PRIMARY, self.app.pane);
        }
        Ok(())
    }

    /// Milliseconds until the next wake. A parked canvas has no deadline.
    pub fn tick(&mut self, now_ms: f64) -> Result<Option<f64>, String> {
        self.epoch += 1;
        let ui = &mut self.ui;
        let raw_now = if now_ms.is_finite() && now_ms >= 0.0 {
            (now_ms * 1e6) as u64
        } else {
            self.last_raf_ns
                .unwrap_or_else(|| ui.tree.frame_monotonic_ns())
        };
        let raf_now = self.last_raf_ns.map_or(raw_now, |prev| prev.max(raw_now));
        let dt = self.last_raf_ns.map_or(0.0, |prev| {
            (raf_now.saturating_sub(prev) as f32 * 1e-9).min(0.05)
        });
        self.last_raf_ns = Some(raf_now);
        let now = raf_now.max(ui.tree.frame_monotonic_ns());
        let input = SurfaceFrameInput::new(ui.root, self.size.viewport(), self.size.scale, dt)
            .with_clock(FrameClockSample {
                frame_epoch: self.epoch,
                dt_seconds: dt,
                monotonic_ns: now,
            });
        self.app.prepare_frame(input);
        ui.tree.admit_anim_frame_requests(ui.root);
        let mut rt = ui.runtime();
        rt.set_frame_metrics(input);
        rt.advance(Duration::from_secs_f32(dt));
        self.app
            .flush_surface_mounts(&mut rt)
            .map_err(|e| e.to_string())?;
        let result = rt
            .finish_with_layout_feedback(
                input,
                &mut self.app,
                |_, input, tree, text| input.layout(tree, text),
                |app, rt| app.flush_surface_mounts(rt),
                |app, _| Ok(Some(&mut app.bridge)),
            )
            .map_err(|e: BlueprintError| e.to_string())?;
        ui.tree.drain_cues().for_each(drop);
        let changed = self.sphere.update(self.app.material);
        if result.repainted || changed {
            self.painted += 1;
            self.damage = if changed {
                DamageRegion::FULL
            } else {
                ui.paint.damage_region()
            };
        }
        self.refresh_announcement();
        self.wake = result.wake.combine(self.app.bridge.wake_demand());
        // The first layout resolves the retained card measurements. Publish
        // those positions and the settled status on the following frame.
        if self.epoch == 1 {
            self.wake = WakeDemand::ContinuousFrame;
        }
        Ok(match self.wake {
            WakeDemand::Parked => None,
            WakeDemand::ContinuousFrame => Some(0.),
            WakeDemand::OneShotDeadline { deadline_ns } => {
                Some(deadline_ns.saturating_sub(now) as f64 / 1e6)
            }
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub fn telemetry(&self) -> Result<JsValue, JsError> {
        serde_wasm_bindgen::to_value(&self.snapshot()).map_err(crate::error)
    }

    fn take_hud_telemetry(&mut self) -> Option<HudTelemetry<'_>> {
        let (key, lod) = self.hud_key();
        if self.last_hud_key == Some(key) {
            return None;
        }
        self.last_hud_key = Some(key);
        let announcement = (self.last_sent_announcement_rev != self.announcement_rev).then(|| {
            self.last_sent_announcement_rev = self.announcement_rev;
            self.announcement.as_str()
        });
        Some(HudTelemetry {
            zoom_pct: key.zoom_pct,
            lod,
            nodes: key.nodes,
            edges: key.edges,
            selected: key.selected,
            theme: key.theme,
            active_node_announcement: announcement,
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub fn poll_hud_telemetry(&mut self) -> Result<JsValue, JsError> {
        match self.take_hud_telemetry() {
            Some(hud) => serde_wasm_bindgen::to_value(&hud).map_err(crate::error),
            None => Ok(JsValue::NULL),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::CpuFrame;

    fn graph() -> NodeGraphWeb {
        let mut graph = NodeGraphWeb::new(
            include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf"),
            include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf"),
            false,
            false,
        )
        .unwrap();
        settle(&mut graph);
        graph
    }
    fn settle(graph: &mut NodeGraphWeb) {
        for _ in 0..120 {
            if graph
                .tick((graph.epoch + 1) as f64 * 20.)
                .unwrap()
                .is_none()
            {
                return;
            }
        }
        panic!(
            "workbench failed to park: {:?} / {:?}",
            graph.wake,
            graph.app.bridge.wake_demand()
        );
    }
    fn send(graph: &mut NodeGraphWeb, kind: &str, point: [f32; 2]) {
        graph
            .pointer(kind, "mouse", 1, 0, &[point[0], point[1], 0., 0.], 0)
            .unwrap();
        graph.tick((graph.epoch + 1) as f64 * 20.).unwrap();
    }
    fn local(g: &NodeGraphWeb, x: f32, y: f32) -> [f32; 2] {
        let r = g.ui.tree.visual_bounds(g.app.pane).unwrap();
        [r.x + x, r.y + y]
    }
    fn click(g: &mut NodeGraphWeb, key: &str) {
        let id = g.ui.tree.find_by_key(g.ui.root, key).unwrap();
        let r = g.ui.tree.visual_bounds(id).unwrap();
        let point = [r.x + r.width / 2., r.y + r.height / 2.];
        send(g, "pointerdown", point);
        send(g, "pointerup", point);
        settle(g);
    }
    #[test]
    fn verified_workbench_mounts_and_parks() {
        // build.rs rejects every diagnostic, including warnings, before embedding the bundle.
        let mut g = graph();
        let s = g.snapshot();
        assert!(s.wake_parked && !s.can_undo && !s.can_redo && s.grid && s.minimap);
        assert_eq!(
            (s.nodes, s.edges, s.selected, s.zoom_pct, s.lod),
            (9, 9, 1, 100, "full")
        );
        assert!(!g.ui.list.icons().is_empty());
        assert!(g.ui.list.is_balanced() && !g.ui.list.glyphs().is_empty());
        assert!(g.app.bridge.frame().unwrap().minimap_projection.is_some());
        assert_eq!(g.app.bridge.wake_demand(), WakeDemand::Parked);
        let painted = g.painted;
        settle(&mut g);
        assert_eq!(g.painted, painted);
    }
    #[test]
    fn drag_and_keyboard_history() {
        let mut g = graph();
        let start = local(&g, 150., 160.);
        let end = local(&g, 186., 184.);
        let pos = |g: &NodeGraphWeb| {
            g.app
                .bridge
                .store()
                .graph()
                .nodes
                .values()
                .find(|n| n.data == "Albedo Map")
                .unwrap()
                .pos
        };
        let initial = pos(&g);
        send(&mut g, "pointerdown", start);
        send(&mut g, "pointermove", end);
        send(&mut g, "pointerup", end);
        settle(&mut g);
        let moved = pos(&g);
        assert_eq!(moved, CanvasPoint::new(128., 154.));
        assert_eq!(g.snapshot().undo_len, 1);
        assert!(g.snapshot().can_undo);
        for (bits, expected) in [(2, initial), (3, moved)] {
            g.key_down("z", "KeyZ", bits, false).unwrap();
            g.key_up("z", "KeyZ", bits).unwrap();
            settle(&mut g);
            assert_eq!(pos(&g), expected);
            assert_eq!(g.snapshot().can_redo, bits == 2);
        }
        send(&mut g, "pointerdown", end);
        send(&mut g, "pointermove", start);
        g.window_focus(false).unwrap();
        settle(&mut g);
        assert!(!g.app.bridge.engine().has_active_gesture());
        assert!(g.ui.tree.pointer_capture(PointerId::Mouse).is_none());
    }
    #[test]
    fn background_pan_pinch_and_resize_keep_logical_coordinates() {
        let mut g = graph();
        g.resize(1200., 860., 2.);
        g.command("motion");
        settle(&mut g);
        assert_eq!(g.size.pixels, [2400, 1720]);
        let start = local(&g, 35., 25.);
        let end = local(&g, 75., 45.);
        send(&mut g, "pointerdown", start);
        send(&mut g, "pointermove", end);
        send(&mut g, "pointerup", end);
        assert_eq!(
            g.app.bridge.engine().viewport().pan,
            CanvasPoint::new(40., 20.)
        );
        g.pinch(end[0], end[1], 0.25, "start").unwrap();
        g.pinch(end[0], end[1], 0., "end").unwrap();
        settle(&mut g);
        assert!(g.snapshot().zoom_pct > 100);
        g.key_down("0", "Digit0", 1, false).unwrap();
        g.key_up("0", "Digit0", 1).unwrap();
        settle(&mut g);
        assert!(g.snapshot().zoom_pct < 100);
        g.command("zoom");
        settle(&mut g);
        assert_eq!(g.snapshot().zoom_pct, 100);
        assert!(!g.snapshot().can_undo);
    }
    #[test]
    fn browser_toolbar_can_fit_after_canvas_refocus() {
        let mut g = graph();
        g.window_focus(true).unwrap();
        g.window_focus(false).unwrap();
        g.window_focus(true).unwrap();
        g.command("fit");
        settle(&mut g);
        assert!(g.snapshot().zoom_pct < 100);
    }
    #[test]
    fn socket_drag_cancel_releases_capture() {
        let mut g = graph();
        let socket = g.ui.tree.find_by_key(g.ui.root, "port-sRGB").unwrap();
        let r = g.ui.tree.visual_bounds(socket).unwrap();
        let from = [r.x + r.width / 2., r.y + r.height / 2.];
        let to = local(&g, 308., 214.);
        send(&mut g, "pointerdown", from);
        send(&mut g, "pointermove", to);
        assert!(
            g.app
                .bridge
                .frame()
                .unwrap()
                .presentation
                .connection_preview
                .is_some()
        );
        send(&mut g, "pointercancel", to);
        settle(&mut g);
        assert!(!g.app.bridge.engine().has_active_gesture());
        assert!(g.ui.tree.pointer_capture(PointerId::Mouse).is_none());
        assert_eq!(g.snapshot().edges, 9);
    }
    #[test]
    fn tab_delete_and_mac_history_target_the_focused_canvas() {
        let mut g = graph();
        g.ui.tree.set_shortcut_platform(ShortcutPlatform::MacOs);
        g.window_focus(true).unwrap();
        let before = g.app.selected();
        g.key_down("Tab", "Tab", 0, false).unwrap();
        g.key_up("Tab", "Tab", 0).unwrap();
        settle(&mut g);
        assert_ne!(before, g.app.selected());
        g.key_down("Delete", "Delete", 0, false).unwrap();
        g.key_up("Delete", "Delete", 0).unwrap();
        settle(&mut g);
        assert!(g.snapshot().nodes < 9);
        g.key_down("z", "KeyZ", 8, false).unwrap();
        g.key_up("z", "KeyZ", 8).unwrap();
        settle(&mut g);
        assert_eq!(g.snapshot().nodes, 9);
        g.key_down("Z", "KeyZ", 9, false).unwrap();
        g.key_up("Z", "KeyZ", 9).unwrap();
        settle(&mut g);
        assert!(g.snapshot().nodes < 9);
    }
    #[test]
    fn same_frame_hover_before_background_drag_still_pans() {
        let mut g = graph();
        g.command("motion");
        settle(&mut g);
        // Hover over a node without ticking so bridge.frame() becomes dirty/None,
        // then move to background and press Primary before the next animation frame.
        let node_pt = local(&g, 150., 160.);
        let bg_start = local(&g, 35., 25.);
        let bg_end = local(&g, 95., 65.);
        g.pointer(
            "pointermove",
            "mouse",
            1,
            -1,
            &[node_pt[0], node_pt[1], 0., 0.],
            0,
        )
        .unwrap();
        assert!(
            g.app.bridge.frame().is_none(),
            "hover move should queue a bridge redraw before the next RAF"
        );
        g.pointer(
            "pointerdown",
            "mouse",
            1,
            0,
            &[bg_start[0], bg_start[1], 0., 0.],
            0,
        )
        .unwrap();
        g.pointer(
            "pointermove",
            "mouse",
            1,
            0,
            &[bg_end[0], bg_end[1], 60., 40.],
            0,
        )
        .unwrap();
        g.pointer(
            "pointerup",
            "mouse",
            1,
            0,
            &[bg_end[0], bg_end[1], 0., 0.],
            0,
        )
        .unwrap();
        settle(&mut g);
        assert_eq!(
            g.app.bridge.engine().viewport().pan,
            CanvasPoint::new(60., 40.)
        );
    }
    #[test]
    fn sync_clock_prevents_stale_settle_deadline_after_long_park() {
        let mut g = graph();
        assert!(g.snapshot().wake_parked);
        // Simulate 30 seconds of parked idle time before a wheel zoom arrives.
        let wake_ms = (g.epoch + 1) as f64 * 20. + 30_000.;
        g.sync_clock(wake_ms);
        let center = local(&g, 300., 220.);
        assert!(g.wheel(center[0], center[1], 0., -120., 0).unwrap());
        let delay = g.tick(wake_ms + 4.).unwrap();
        assert!(
            delay.is_some(),
            "settle/motion wake after syncing clock should not immediately expire on stale time"
        );
        // Advance monotonically past the zoom animation from wake_ms until parked.
        let mut t_ms = wake_ms + 20.;
        for _ in 0..120 {
            if g.tick(t_ms).unwrap().is_none() {
                break;
            }
            t_ms += 20.;
        }
        assert!(g.snapshot().wake_parked);
        let before = g.snapshot().active_node_announcement.to_owned();
        let rev_before = g.announcement_rev;
        assert!(before.contains("PBR Shader"));
        assert!(g.take_hud_telemetry().is_some());
        t_ms += 20.;
        g.tick(t_ms).unwrap();
        assert_eq!(
            g.announcement_rev, rev_before,
            "unchanged selection must not rebuild cached announcement"
        );
        assert!(
            g.take_hud_telemetry().is_none(),
            "unchanged HUD state must skip telemetry serialization"
        );
        g.window_focus(true).unwrap();
        g.key_down("Tab", "Tab", 0, false).unwrap();
        g.key_up("Tab", "Tab", 0).unwrap();
        t_ms += 20.;
        g.tick(t_ms).unwrap();
        let after = g.snapshot().active_node_announcement.to_owned();
        assert_ne!(before, after);
        assert!(g.announcement_rev > rev_before);
        assert!(!after.is_empty());
        assert!(
            g.take_hud_telemetry()
                .and_then(|hud| hud.active_node_announcement)
                == Some(after.as_str())
        );
    }
    #[test]
    fn continuous_input_sync_clock_preserves_raf_frame_dt_and_stale_zoom_hit_does_not_pan() {
        let mut g = graph();
        let base_ms = (g.epoch + 1) as f64 * 20.;
        g.tick(base_ms).unwrap();
        let motion_before = g.ui.tree.motion_time();
        // Inject a large sync_clock lead between two 16ms RAF ticks:
        // tick(base) -> sync_clock(base+28) -> tick(base+16) -> tick(base+32)
        // Each RAF frame must advance motion_time by 16ms rather than 28ms then 4ms.
        g.sync_clock(base_ms + 28.0);
        g.tick(base_ms + 16.0).unwrap();
        let step1_ms = (g.ui.tree.motion_time() - motion_before).as_secs_f64() * 1000.0;
        let after_step1 = g.ui.tree.motion_time();
        g.tick(base_ms + 32.0).unwrap();
        let step2_ms = (g.ui.tree.motion_time() - after_step1).as_secs_f64() * 1000.0;
        assert!(
            (step1_ms - 16.0).abs() < 0.5 && (step2_ms - 16.0).abs() < 0.5,
            "sync_clock skewed per-frame RAF dt: step1={step1_ms:.2}ms step2={step2_ms:.2}ms"
        );

        // Same-frame viewport change invalidates published hit_test so clicking a node before
        // the next RAF never gets rewritten into a background pan.
        g.command("motion");
        settle(&mut g);
        let node_pt = local(&g, 150., 160.);
        let zoomed = jellyflow::ViewportTransform::new(CanvasPoint::new(0., 0.), 1.1).unwrap();
        g.app.bridge.set_viewport(&mut g.ui.tree, zoomed);
        assert!(
            g.app.bridge.hit_test(ViewPoint::new(150., 160.)).is_none(),
            "viewport divergence must invalidate hit_test instead of reporting Background"
        );
        g.pointer(
            "pointerdown",
            "mouse",
            1,
            0,
            &[node_pt[0], node_pt[1], 0., 0.],
            0,
        )
        .unwrap();
        assert!(
            g.background_pan.is_none(),
            "stale hit plan after same-frame zoom must not engage background_pan"
        );
        g.pointer(
            "pointerup",
            "mouse",
            1,
            0,
            &[node_pt[0], node_pt[1], 0., 0.],
            0,
        )
        .unwrap();
    }
    #[test]
    fn stepper_updates_shader_and_cached_pixels() {
        let mut g = graph();
        let initial = g.sphere.rgba.clone();
        assert_eq!(initial.len(), 264 * 172 * 4);
        assert!(initial.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
        assert!(
            initial
                .as_chunks::<4>()
                .0
                .iter()
                .any(|p| p[2] > 180 && p[0] < 160)
        );
        assert!(g.snapshot().wgsl.contains("roughness = 0.35"));
        click(&mut g, "rough-more");
        assert_eq!(g.app.material.0[0], 0.4);
        assert!(g.snapshot().wgsl.contains("roughness = 0.40"));
        assert_ne!(g.sphere.rgba.as_slice(), initial.as_slice());
        assert_eq!(g.snapshot().material_rev, 2);
        click(&mut g, "grid");
        assert!(!g.snapshot().grid);
        assert_eq!(g.snapshot().material_rev, 2);
        g.command("reset");
        settle(&mut g);
        assert!(g.sphere.rgba == initial);
    }
    #[test]
    fn studio_themes_recolor_canvas() {
        let mut g = graph();
        let dark = g.app.paint;
        click(&mut g, "light");
        assert_eq!(g.snapshot().theme, "light");
        let light = g.app.paint;
        assert_ne!(dark.background, light.background);
        click(&mut g, "contrast");
        assert_ne!(g.app.paint, dark);
        assert_ne!(g.app.paint, light);
        g.command("dark");
        settle(&mut g);
        assert_eq!(g.app.paint, dark);
    }
    #[test]
    fn procedural_grid_switches_without_losing_view_or_history() {
        use fret_render::DrawCmd;
        let mut g = graph();
        let cpu_count = g.ui.list.commands().len();
        g.set_gpu_materials(Some(MaterialId(17)), Some(MaterialId(18)));
        settle(&mut g);
        let commands = g.ui.list.commands();
        assert_eq!(
            commands
                .iter()
                .filter(|c| matches!(
                    c,
                    DrawCmd::CustomMaterial {
                        material,
                        vertex_count: 4,
                        ..
                    } if *material == MaterialId(17)
                ))
                .count(),
            1
        );
        assert!(
            commands
                .iter()
                .filter(|c| matches!(
                    c,
                    DrawCmd::CustomMaterial {
                        material,
                        vertex_count: 4,
                        ..
                    } if *material == MaterialId(18)
                ))
                .count()
                > 20
        );
        assert!(commands.len() + 1000 < cpu_count);
        g.set_gpu_materials(None, None);
        settle(&mut g);
        assert_eq!(g.ui.list.commands().len(), cpu_count);
        assert_eq!(g.snapshot().material_rev, 1);
    }
    #[test]
    fn canvas_rasterizes_workbench() -> Result<()> {
        let mut g = graph();
        g.set_gpu_materials(None, None);
        let mut cpu = CpuFrame::default();
        cpu.register_texture(SPHERE, g.sphere.texture()?);
        assert!(cpu.render(&mut g.frame())?.unwrap() > 100);
        assert_eq!(cpu.pixels.len(), 1440 * 860 * 4);
        assert!(
            cpu.pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] > 150 && p[3] == 255)
                .count()
                > 1000
        );
        if let Some(path) = std::env::var_os("FRET_NODE_GRAPH_WEB_PNG") {
            let mut encoder = png::Encoder::new(
                std::io::BufWriter::new(std::fs::File::create(path)?),
                1440,
                860,
            );
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.write_header()?.write_image_data(&cpu.pixels)?;
        }
        Ok(())
    }
}
