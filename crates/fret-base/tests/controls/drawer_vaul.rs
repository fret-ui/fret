use std::time::Duration;

use allocation_counter::measure;
use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_core::{
    FrameClockSample, InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton, PointerId,
    UiAction, UiTree, WakeDemand,
    input::PointerPhase,
    layout::{LayoutPass, ViewportMetrics},
    paint::{PaintCache, extract_draw_list_unobserved},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiValue, parse_blueprint,
    patch::{EnvironmentScope, MountOptions, MountedBlueprint},
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::{DrawCmd, DrawList};

use super::fixture::find_by_key;

const MOUSE: PointerId = PointerId::Mouse;
const TOUCH: PointerId = PointerId::Touch(1);
const PEN: PointerId = PointerId::Pen(1);
const PRIMARY: PointerButton = PointerButton::Primary;
const VIEWPORT: [f32; 2] = [480.0, 400.0];

struct Scene {
    base: BaseRuntime,
    tree: UiTree,
    store: DataStore,
    mount: MountedBlueprint,
    viewport: [f32; 2],
    font_scale: f32,
    frame: u64,
    time_ms: u64,
}

impl Scene {
    fn new(source: &str, init: &[(&str, UiValue)]) -> Self {
        Self::with_env(source, init, VIEWPORT, 1.0, false)
    }

    fn with_env(
        source: &str,
        init: &[(&str, UiValue)],
        viewport: [f32; 2],
        font_scale: f32,
        reduced_motion: bool,
    ) -> Self {
        let mut store = DataStore::new();
        for (name, value) in init {
            let path = store.path(name);
            let _ = store.set(path, value.clone());
        }
        let blueprint = parse_blueprint(source)
            .unwrap_or_else(|err| panic!("parse failed: {err:#?}"))
            .compile(CONTROL_TAGS)
            .unwrap_or_else(|err| panic!("compile failed: {err:#?}"));
        let mut env = SurfaceEnvironment::new(ViewportMetrics::new(viewport), 1.0, 1.0)
            .with_font_scale(font_scale);
        env.reduced_motion = Some(reduced_motion);
        let mut tree = UiTree::new();
        tree.set_reduced_motion(reduced_motion);
        let mount = blueprint
            .mount(
                &mut tree,
                &mut store,
                "Main",
                MountOptions {
                    track_changes: true,
                    environment: EnvironmentScope::Initial(env),
                    ..Default::default()
                },
            )
            .unwrap();
        let mut base = BaseRuntime::default();
        base.attach(&mut tree, &mut store, &mount).unwrap();
        let mut scene = Self {
            base,
            tree,
            store,
            mount,
            viewport,
            font_scale,
            frame: 0,
            time_ms: 0,
        };
        scene.flush_and_layout();
        scene
    }

    fn layout(&mut self) {
        let mut metrics = ViewportMetrics::new(self.viewport);
        metrics.root_font_size = 16.0 * self.font_scale;
        self.tree.layout(LayoutPass::new(metrics));
        self.base.sync_layout(&mut self.tree);
    }

    fn flush_and_layout(&mut self) -> Vec<UiAction> {
        let mut actions = Vec::new();
        for _ in 0..4 {
            self.base
                .flush(&mut self.tree, &mut self.store, &mut self.mount)
                .unwrap();
            let batch = self
                .store
                .publish_frame(&mut self.tree, [&mut self.mount])
                .unwrap();
            actions.extend(batch.into_actions());
            self.base
                .flush(&mut self.tree, &mut self.store, &mut self.mount)
                .unwrap();
            self.layout();
        }
        actions
    }

    fn set(&mut self, name: &str, value: UiValue) {
        let path = self.store.path(name);
        let _ = self.store.set(path, value);
        self.flush_and_layout();
    }

    fn get(&mut self, name: &str) -> Option<UiValue> {
        let path = self.store.path(name);
        self.store.get(path).cloned()
    }

    fn node(&self, key: &str) -> NodeId {
        find_by_key(&self.tree, &self.store, &self.mount, self.mount.root(), key)
            .unwrap_or_else(|| panic!("missing node `{key}`"))
    }

    fn center(&self, key: &str) -> [f32; 2] {
        let id = self.node(key);
        let rect = self
            .tree
            .visual_bounds(id)
            .or_else(|| self.tree.bounds(id))
            .unwrap_or_else(|| panic!("missing bounds for `{key}`"));
        [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
    }

    fn surface(&self) -> NodeId {
        self.mount.root()
    }

    fn at(&mut self, ms: u64) {
        self.time_ms = ms;
        self.base
            .sample_timer_time(&self.tree, ms.saturating_mul(1_000_000));
    }

    fn dispatch(&mut self, event: InputEvent) -> Vec<UiAction> {
        let surface = self.surface();
        self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            surface,
            event,
            Default::default(),
        );
        self.flush_and_layout()
    }

    fn accept_proposals(&mut self, actions: &[UiAction]) -> usize {
        let mut applied = 0;
        for action in actions {
            if let UiAction::SetPath {
                path,
                phase: fret_core::EditPhase::Commit,
                mode: fret_core::EditMode::Absolute(value),
                ..
            } = action
                && let Some(key) = self.base.edit_key_for_action(action)
            {
                let _ = self.store.set(*path, value.clone());
                let rev = self.store.revision(*path).unwrap_or(1);
                let _ = self.base.acknowledge_write(
                    &mut self.tree,
                    &mut self.store,
                    key,
                    fret_base::WriteOutcome::Accepted {
                        canonical: value.clone(),
                        revision: rev,
                    },
                );
                applied += 1;
            }
        }
        if applied > 0 {
            self.flush_and_layout();
        }
        applied
    }

    fn step_ms(&mut self, dt_ms: u64) {
        self.tree.admit_anim_frame_requests(self.mount.root());
        self.frame += 1;
        self.time_ms += dt_ms;
        self.base.advance_with_timer_clock(
            &mut self.tree,
            &mut self.store,
            FrameClockSample {
                frame_epoch: self.frame,
                dt_seconds: dt_ms as f32 / 1000.0,
                monotonic_ns: self.time_ms.saturating_mul(1_000_000),
            },
        );
        self.flush_and_layout();
    }

    fn step_fixed(&mut self, count: usize, dt_ms: u64) {
        for _ in 0..count {
            self.step_ms(dt_ms);
        }
    }

    fn wake(&self) -> WakeDemand {
        let now_ns = self.time_ms.saturating_mul(1_000_000);
        let tree_wake = self
            .tree
            .surface_wake_demand(self.mount.root(), now_ns)
            .demand;
        let timer_wake = self
            .base
            .surface_timer_wake_demand(&self.tree, self.mount.root(), now_ns)
            .demand;
        tree_wake.combine(timer_wake)
    }

    fn set_high_contrast(&mut self, high_contrast: bool) {
        let mut env = SurfaceEnvironment::new(ViewportMetrics::new(self.viewport), 1.0, 1.0)
            .with_font_scale(self.font_scale);
        env.high_contrast = high_contrast;
        env.reduced_motion = Some(self.tree.reduced_motion());
        self.store
            .set_surface_environment(&self.tree, self.mount.root(), env);
        self.flush_and_layout();
    }

    fn resize(&mut self, viewport: [f32; 2], font_scale: f32) {
        self.viewport = viewport;
        self.font_scale = font_scale;
        self.flush_and_layout();
    }

    fn swipe_offset(&self, panel_key: &str) -> f32 {
        self.tree
            .state_attr(self.node(panel_key), "data-swipe-offset")
            .and_then(|v| v.parse::<f32>().ok())
            .unwrap_or(0.0)
    }

    fn trigger_names(&self, actions: &[UiAction]) -> Vec<String> {
        actions
            .iter()
            .filter_map(|action| match action {
                UiAction::Trigger { action, .. } => self
                    .store
                    .action_interner()
                    .resolve(*action)
                    .map(str::to_string),
                _ => None,
            })
            .collect()
    }
}

fn key_down(key: KeyCode) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, Modifiers::default()),
        repeat: false,
    }
}

#[test]
fn controlled_active_snap_point_two_way_rebound_c1_reversal_and_fast_fling() {
    // 1. Local two-way state (`LocalPath`): drag, slow snap, and fast fling (>= 2000 px/s) write back automatically.
    let local_source = r#"@fret(1)
export component Main() {
    state shown: Bool = true
    state snap: Number = 0.5
    col(w: 480px, h: 400px) {
        drawer(
            key: "drawer",
            open <=> shown,
            side: .bottom,
            snap_points: [0.25, 0.5, 0.75, 1.0],
            active_snap_point <=> snap,
        ) {
            col(key: "panel", w: 480px, h: 320px) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                button(key: "close", w: 60px, h: 24px) @wire(headless::Drawer::Close) as part close
            }
        }
    }
}
"#;
    let mut local = Scene::new(local_source, &[]);
    let local_panel = local.node("panel");
    assert_eq!(
        local.tree.state_attr(local_panel, "data-snap-point"),
        Some("0.5")
    );
    assert!((local.swipe_offset("panel") - 160.0).abs() < 0.5);

    // Drag up slowly (< 400 px/s Vaul flick threshold) from 0.5 toward 0.75 -> writes back 0.75.
    let start = local.center("handle");
    local.at(0);
    local.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, start));
    local.at(150);
    let step1 = [start[0], start[1] - 40.0];
    local.dispatch(PointerPhase::Move([0.0, -40.0]).at(MOUSE, step1));
    local.at(300);
    let mid = [start[0], start[1] - 80.0]; // -40px / 0.15s = -266 px/s (< 400 px/s)
    local.dispatch(PointerPhase::Move([0.0, -40.0]).at(MOUSE, mid));
    local.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, mid));
    local.step_fixed(60, 16);
    assert_eq!(
        local.tree.state_attr(local_panel, "data-snap-point"),
        Some("0.75")
    );
    assert!((local.swipe_offset("panel") - 80.0).abs() < 0.5);
    assert_eq!(local.wake(), WakeDemand::Parked);

    // Medium upward flick (400..2000 px/s) steps exactly one snap point: 0.75 -> 1.0.
    let h_med = local.center("handle");
    let t_med = local.time_ms;
    local.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h_med));
    local.at(t_med + 40);
    let h_med_end = [h_med[0], h_med[1] - 32.0]; // -800 px/s medium flick
    local.dispatch(PointerPhase::Move([0.0, -32.0]).at(MOUSE, h_med_end));
    local.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, h_med_end));
    local.step_fixed(60, 16);
    assert_eq!(
        local.tree.state_attr(local_panel, "data-snap-point"),
        Some("1")
    );
    assert!(local.swipe_offset("panel").abs() < 0.5);
    assert_eq!(local.wake(), WakeDemand::Parked);

    // Fast downward fling (>= 2000 px/s) leaps straight to 0.25 from 1.0.
    let h_down = local.center("handle");
    let t0 = local.time_ms;
    local.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h_down));
    local.at(t0 + 10);
    let h_down_end = [h_down[0], h_down[1] + 40.0]; // 4000 px/s downward fling
    local.dispatch(PointerPhase::Move([0.0, 40.0]).at(MOUSE, h_down_end));
    local.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, h_down_end));
    local.step_fixed(60, 16);
    assert_eq!(
        local.tree.state_attr(local_panel, "data-snap-point"),
        Some("0.25")
    );
    assert!((local.swipe_offset("panel") - 240.0).abs() < 0.5);
    assert_eq!(local.wake(), WakeDemand::Parked);

    // Fast upward fling (>= 2000 px/s) leaps straight to 1.0 from 0.25.
    let h_start = local.center("handle");
    let t1 = local.time_ms;
    local.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h_start));
    local.at(t1 + 10);
    let h_end = [h_start[0], h_start[1] - 40.0]; // 4000 px/s upward fling
    local.dispatch(PointerPhase::Move([0.0, -40.0]).at(MOUSE, h_end));
    local.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, h_end));
    local.step_fixed(60, 16);
    assert_eq!(
        local.tree.state_attr(local_panel, "data-snap-point"),
        Some("1")
    );
    assert!(local.swipe_offset("panel").abs() < 0.5);
    assert_eq!(local.wake(), WakeDemand::Parked);

    // 2. Extern host-owned two-way (`HostPath`): emits proposal + programmatic C^1 mid-flight reversal.
    let host_source = r#"@fret(1)
extern shown: Bool
extern snap: Number
export component Main() {
    col(w: 480px, h: 400px) {
        drawer(
            key: "drawer",
            open <=> shown,
            side: .bottom,
            snap_points: [0.25, 0.5, 0.75, 1.0],
            active_snap_point <=> snap,
        ) {
            col(key: "panel", w: 480px, h: 320px) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
            }
        }
    }
}
"#;
    // Programmatic C^1 mid-flight reversal across BOTH 60Hz (16ms) and 120Hz (8ms):
    // 1.0 -> 0.25 @ 48ms (live velocity ~+1731 px/s downward), then reverse to 1.0.
    // Must preserve BOTH position AND non-zero positive carryover momentum (overshoot before turnaround)!
    for dt_ms in [16u64, 8u64] {
        let mut rev_scene = Scene::new(
            host_source,
            &[("shown", true.into()), ("snap", UiValue::F64(1.0))],
        );
        rev_scene.set("snap", UiValue::F64(0.25));
        let steps_48ms = (48 / dt_ms) as usize;
        rev_scene.step_fixed(steps_48ms - 1, dt_ms);
        let pre_offset = rev_scene.swipe_offset("panel");
        rev_scene.step_ms(dt_ms);
        let before_reversal = rev_scene.swipe_offset("panel");
        let approx_vel_before = (before_reversal - pre_offset) / (dt_ms as f32 / 1000.0);
        assert!(
            before_reversal > 25.0 && before_reversal < 220.0 && approx_vel_before > 800.0,
            "dt={dt_ms}ms expected vigorous downward mid-flight velocity, got pos={before_reversal} vel~={approx_vel_before}"
        );
        rev_scene.set("snap", UiValue::F64(1.0));
        let right_after_reversal = rev_scene.swipe_offset("panel");
        assert!(
            (right_after_reversal - before_reversal).abs() < 0.5,
            "dt={dt_ms}ms C^1 reversal must not teleport: before={before_reversal} after={right_after_reversal}"
        );
        // Tiny-dt (1ms) probe matches incoming live velocity (proving velocity was NOT zeroed!).
        rev_scene.step_ms(1);
        let after_1ms = rev_scene.swipe_offset("panel");
        let vel_after = (after_1ms - right_after_reversal) / 0.001;
        assert!(
            vel_after > 800.0,
            "dt={dt_ms}ms C^1 reversal must preserve non-zero carryover velocity (~1731 px/s), got vel_after={vel_after} (before={before_reversal}, after_1ms={after_1ms})"
        );
        // One more frame continues moving positively (carryover overshoot) before smoothly reversing to 0.
        rev_scene.step_ms(dt_ms);
        let after_frame = rev_scene.swipe_offset("panel");
        assert!(
            after_frame > before_reversal + 5.0,
            "dt={dt_ms}ms carryover momentum must overshoot downward before turning around: before={before_reversal} after_frame={after_frame}"
        );
        rev_scene.step_fixed((1000 / dt_ms) as usize, dt_ms);
        assert!(rev_scene.swipe_offset("panel").abs() < 0.5);
        assert_eq!(rev_scene.wake(), WakeDemand::Parked);
    }

    let mut scene = Scene::new(
        host_source,
        &[("shown", true.into()), ("snap", UiValue::F64(1.0))],
    );

    // Host rejection of a proposed snap point rebounds smoothly back to the authoritative `snap` (1.0).
    let h_rej = scene.center("handle");
    scene.at(0);
    let t_rej = scene.time_ms;
    scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h_rej));
    scene.at(t_rej + 10);
    let h_rej_end = [h_rej[0], h_rej[1] + 40.0];
    scene.dispatch(PointerPhase::Move([0.0, 40.0]).at(MOUSE, h_rej_end));
    let actions = scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, h_rej_end));
    let occupant = scene.tree.occupant_id(scene.node("drawer")).unwrap();
    let tx = actions
        .iter()
        .find_map(|action| match action {
            UiAction::SetPath {
                tx,
                mode: fret_core::EditMode::Absolute(UiValue::F64(val)),
                ..
            } if (*val - 0.25).abs() < 1e-4 => Some(*tx),
            _ => None,
        })
        .expect("expected HostPath snap proposal to 0.25");
    assert!(scene.base.settle_layer_snap_request(
        &mut scene.tree,
        occupant,
        tx,
        fret_data::frame::SettlementOutcome::Rejected,
    ));
    scene.step_fixed(60, 16);
    assert_eq!(
        scene
            .tree
            .state_attr(scene.node("panel"), "data-snap-point"),
        Some("1")
    );
    assert!(
        scene.swipe_offset("panel").abs() < 0.5,
        "host rejection must rebound smoothly to 1.0, got offset={}",
        scene.swipe_offset("panel")
    );
    assert_eq!(scene.wake(), WakeDemand::Parked);
}

#[test]
fn controlled_active_snap_point_one_way_event_and_readonly_rebound() {
    let source = r#"@fret(1)
action snap_requested(Number)
extern readonly accept_snap: Bool
export component Main() {
    state open: Bool = true
    state snap: Number = 0.5
    col(w: 480px, h: 400px) {
        drawer(
            key: "drawer",
            open <=> open,
            side: .bottom,
            snap_points: [0.5, 1.0],
            active_snap_point: snap,
        ) {
            on active_snap_point_change(next) => emit snap_requested(next)
            col(key: "panel", w: 480px, h: 300px) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source, &[("accept_snap", false.into())]);
    let panel = scene.node("panel");
    assert_eq!(scene.tree.state_attr(panel, "data-snap-point"), Some("0.5"));
    assert!((scene.swipe_offset("panel") - 150.0).abs() < 0.5);

    // Drag up toward 1.0: emits active_snap_point_change(1.0), host does not mutate `snap`, rebounds to 0.5.
    let start = scene.center("handle");
    scene.at(0);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, start));
    scene.at(80);
    let end = [start[0], start[1] - 120.0];
    scene.dispatch(PointerPhase::Move([0.0, -120.0]).at(MOUSE, end));
    let actions = scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, end));
    assert!(
        actions.iter().any(|action| matches!(
            action,
            UiAction::Trigger { action: id, payload: Some(UiValue::F64(val)), .. }
                if scene.store.action_interner().resolve(*id) == Some("snap_requested")
                    && (*val - 1.0).abs() < 1e-4
        )),
        "expected snap_requested(1.0), got {actions:?}"
    );
    scene.step_fixed(60, 16);
    assert_eq!(scene.tree.state_attr(panel, "data-snap-point"), Some("0.5"));
    assert!((scene.swipe_offset("panel") - 150.0).abs() < 0.5);
    assert_eq!(scene.wake(), WakeDemand::Parked);

    // Read-only controlled snap point (no handler) also rebounds cleanly.
    let ro_source = r#"@fret(1)
export component Main() {
    state open: Bool = true
    col(w: 480px, h: 400px) {
        drawer(
            key: "drawer",
            open <=> open,
            side: .bottom,
            snap_points: [0.5, 1.0],
            active_snap_point: 0.5,
        ) {
            col(key: "panel", w: 480px, h: 300px) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
            }
        }
    }
}
"#;
    let mut ro = Scene::new(ro_source, &[]);
    let h = ro.center("handle");
    ro.at(0);
    ro.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h));
    ro.at(80);
    ro.dispatch(PointerPhase::Move([0.0, -120.0]).at(MOUSE, [h[0], h[1] - 120.0]));
    ro.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, [h[0], h[1] - 120.0]));
    ro.step_fixed(60, 16);
    assert_eq!(
        ro.tree.state_attr(ro.node("panel"), "data-snap-point"),
        Some("0.5")
    );
    assert!((ro.swipe_offset("panel") - 150.0).abs() < 0.5);
    assert_eq!(ro.wake(), WakeDemand::Parked);
}

#[test]
fn uncontrolled_snap_points_reset_to_default_on_reopen() {
    let source = r#"@fret(1)
extern shown: Bool
export component Main() {
    col(w: 480px, h: 400px) {
        drawer(
            key: "drawer",
            open <=> shown,
            side: .bottom,
            snap_points: [0.5, 1.0],
            default_snap_point: 0.5,
        ) {
            col(key: "panel", w: 480px, h: 300px) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source, &[("shown", true.into())]);
    let panel = scene.node("panel");
    assert_eq!(scene.tree.state_attr(panel, "data-snap-point"), Some("0.5"));

    let h = scene.center("handle");
    scene.at(0);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h));
    scene.at(80);
    scene.dispatch(PointerPhase::Move([0.0, -130.0]).at(MOUSE, [h[0], h[1] - 130.0]));
    scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, [h[0], h[1] - 130.0]));
    scene.step_fixed(60, 16);
    assert_eq!(scene.tree.state_attr(panel, "data-snap-point"), Some("1"));

    // Close and reopen -> resets back to default_snap_point (0.5).
    scene.set("shown", false.into());
    scene.set("shown", true.into());
    assert_eq!(scene.tree.state_attr(panel, "data-snap-point"), Some("0.5"));
    assert!((scene.swipe_offset("panel") - 150.0).abs() < 0.5);
}

#[test]
fn controlled_snap_point_source_and_fretb_bundle_parity() {
    let source = r#"@fret(1)
export component Main() {
    state open: Bool = true
    state snap: Number = 0.5
    col(w: 480px, h: 400px) {
        drawer &drw(
            open <=> open,
            side: .bottom,
            snap_points: [0.5, 1.0],
            active_snap_point <=> snap,
        ) {
            col &panel(w: 480px, h: 300px) @wire(headless::Drawer::Content) as part content {
                frame &handle(w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
            }
        }
    }
}
"#;
    let program = parse_blueprint(source)
        .unwrap()
        .compile(CONTROL_TAGS)
        .unwrap();
    let bundle =
        FretBundle::from_fretb(program.fretb_bytes().unwrap(), &Default::default()).unwrap();

    let mut results = Vec::new();
    for is_bundle in [false, true] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut base = BaseRuntime::default();
        let (root, panel, handle, mut src, mut bnd): (
            NodeId,
            NodeId,
            NodeId,
            Option<MountedBlueprint>,
            Option<MountedBundle>,
        ) = if !is_bundle {
            let mount = program
                .mount(
                    &mut tree,
                    &mut store,
                    "Main",
                    MountOptions {
                        track_changes: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            base.attach(&mut tree, &mut store, &mount).unwrap();
            (
                mount.root(),
                mount.named_node("panel").unwrap(),
                mount.named_node("handle").unwrap(),
                Some(mount),
                None,
            )
        } else {
            let mount = bundle
                .mount(
                    "Main",
                    &mut tree,
                    &mut store,
                    BundleMountOptions::default()
                        .with_tags(CONTROL_TAGS)
                        .with(|opt| opt.capture_properties = true),
                )
                .unwrap();
            base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
            (
                mount.root(),
                mount.named_node("panel").unwrap(),
                mount.named_node("handle").unwrap(),
                None,
                Some(mount),
            )
        };
        let sync = |base: &mut BaseRuntime,
                    tree: &mut UiTree,
                    store: &mut DataStore,
                    src: &mut Option<MountedBlueprint>,
                    bnd: &mut Option<MountedBundle>| {
            for _ in 0..3 {
                if let Some(m) = src.as_mut() {
                    base.flush(tree, store, m).unwrap();
                    let _ = store.publish_frame(tree, [&mut *m]).unwrap();
                    base.flush(tree, store, m).unwrap();
                } else if let Some(m) = bnd.as_mut() {
                    let batch = store.publish_frame(tree, []).unwrap();
                    base.flush_bundle(tree, store, m).unwrap();
                    base.settle_bundle_edits(tree, store, m, &batch.settlements);
                }
                tree.layout(LayoutPass::new(ViewportMetrics::new(VIEWPORT)));
                base.sync_layout(tree);
            }
        };
        sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
        assert_eq!(tree.state_attr(panel, "data-snap-point"), Some("0.5"));

        let rect = tree.visual_bounds(handle).unwrap();
        let start = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
        base.sample_timer_time(&tree, 0);
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PRIMARY).at(MOUSE, start),
            Default::default(),
        );
        sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
        base.sample_timer_time(&tree, 80_000_000);
        let end = [start[0], start[1] - 130.0];
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Move([0.0, -130.0]).at(MOUSE, end),
            Default::default(),
        );
        sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Up(PRIMARY).at(MOUSE, end),
            Default::default(),
        );
        sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
        for frame in 1..=60u64 {
            base.sample_timer_time(&tree, (80 + frame * 16) * 1_000_000);
            base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
            sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
        }
        results.push(tree.state_attr(panel, "data-snap-point").map(str::to_owned));
    }
    assert_eq!(results[0].as_deref(), Some("1"));
    assert_eq!(results[0], results[1], "source and .fretb parity");
}

#[test]
fn half_height_viewport_clip_sync_scrolls_to_bottom_and_clears_on_drag_and_resize() {
    let source = r#"@fret(1)
action bottom_hit()
export component Main() {
    state open: Bool = true
    state snap: Number = 0.5
    col(w: 480px, h: 400px) {
        drawer(
            key: "drawer",
            open <=> open,
            side: .bottom,
            snap_points: [0.5, 1.0],
            active_snap_point <=> snap,
        ) {
            flow(
                key: "panel",
                dir: .col,
                wrap: false,
                w: 480px,
                h: clamp(0dp, .fit, 320dp),
                pad: 12dp,
                gap: 8dp,
            ) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle", w: 100%, h: 24dp) @wire(headless::Drawer::Handle) as part handle
                scroll_view(
                    key: "vp",
                    w: 100%,
                    h: clamp(0dp, .fit, 1fr),
                    axis: .y,
                    overscroll: .contain,
                ) @wire(headless::Drawer::DrawerViewport) as part drawer_viewport {
                    col(w: 100%, h: .fit, gap: 8dp) {
                        for idx in [1, 2, 3, 4, 5, 6, 7, 8] key idx {
                            frame(w: 100%, h: 40dp)
                        }
                        base_button(key: "bottom_btn", w: 120dp, h: 32dp) {
                            on press => emit bottom_hit()
                            frame(w: 120dp, h: 32dp) @wire(headless::Button::Trigger) as part trigger
                        }
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source, &[]);
    let panel = scene.node("panel");
    let vp = scene.node("vp");
    let bottom_btn = scene.node("bottom_btn");

    // At 0.5 snap: content stays locked at E_full (~320dp), while scroll_viewport shrinks inside visible half.
    let panel_rect = scene.tree.bounds(panel).unwrap();
    let vp_rect = scene.tree.bounds(vp).unwrap();
    assert!(
        (panel_rect.height - 320.0).abs() < 1.0,
        "content height must stay locked at E_full=320 to avoid Zeno loop: {panel_rect:?}"
    );
    assert!(
        vp_rect.height < 140.0 && vp_rect.y + vp_rect.height <= VIEWPORT[1] + 1.0,
        "drawer_viewport must clip within visible half: {vp_rect:?}"
    );
    let max_scroll = scene.tree.scroll_limit(vp)[1];
    assert!(
        max_scroll > 200.0,
        "expected positive scroll limit: {max_scroll}"
    );

    // Scroll to bottom and click bottom_btn inside visible screen!
    assert!(scene.tree.set_scroll_offset(vp, [0.0, max_scroll]));
    scene.layout();
    let btn_rect = scene.tree.visual_bounds(bottom_btn).unwrap();
    assert!(
        btn_rect.y >= 0.0 && btn_rect.y + btn_rect.height <= VIEWPORT[1] + 1.0,
        "scrolled bottom button must be inside visible viewport: {btn_rect:?}"
    );
    let btn_pt = [
        btn_rect.x + btn_rect.width * 0.5,
        btn_rect.y + btn_rect.height * 0.5,
    ];
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(MOUSE, btn_pt));
    scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, btn_pt));
    let actions = scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, btn_pt));
    assert!(
        scene
            .trigger_names(&actions)
            .iter()
            .any(|n| n == "bottom_hit"),
        "bottom button must be clickable at 0.5 snap"
    );

    // Upward swipe claim immediately clears viewport cap (zero blank void during upward drag!).
    let h_start = scene.center("handle");
    scene.at(0);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h_start));
    scene.at(40);
    let h_mid = [h_start[0], h_start[1] - 40.0];
    scene.dispatch(PointerPhase::Move([0.0, -40.0]).at(MOUSE, h_mid));
    assert_eq!(scene.tree.state_attr(panel, "data-swiping"), Some("true"));
    let vp_during_drag = scene.tree.bounds(vp).unwrap();
    assert!(
        vp_during_drag.height > vp_rect.height + 50.0,
        "viewport cap must clear immediately on drag claim: before={vp_rect:?} during={vp_during_drag:?}"
    );
    scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, h_start));
    scene.step_fixed(60, 16);

    // Resize & 2.0x font scale re-measures cleanly without NaN or negative bounds.
    scene.resize([480.0, 220.0], 2.0);
    let vp_short = scene.tree.bounds(vp).unwrap();
    assert!(vp_short.height >= 0.0 && vp_short.height.is_finite());
    assert!(scene.tree.scroll_limit(vp)[1].is_finite());
}

#[test]
fn non_modal_drawer_allows_background_clicks_wheel_swipe_and_blocks_under_modal() {
    let source = r#"@fret(1)
action bg_pressed()
extern modal_open: Bool
export component Main() {
    state tray_open: Bool = true
    col(w: 480px, h: 400px, gap: 8dp) {
        base_button(key: "bg_btn", w: 120px, h: 32px) {
            on press => emit bg_pressed()
            frame(w: 120px, h: 32px) @wire(headless::Button::Trigger) as part trigger
        }
        scroll_view(key: "bg_scroll", w: 480px, h: 100px, axis: .y) {
            col(w: 480px, h: 300px)
        }
        drawer(key: "tray", open <=> tray_open, modal: false, side: .bottom) {
            frame(key: "tray_trigger", w: 80px, h: 24px) @wire(headless::Drawer::Trigger) as part trigger
            col(key: "tray_panel", w: 480px, h: 160px) @wire(headless::Drawer::Content) as part content {
                frame(key: "tray_handle", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
            }
        }
        dialog(key: "blocker", open <=> modal_open) {
            col(key: "blocker_panel", w: 200px, h: 120px) @wire(headless::Dialog::Content) as part content {
                button(key: "blocker_close", w: 60px, h: 24px) @wire(headless::Dialog::Close) as part close
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source, &[("modal_open", false.into())]);
    let tray_panel = scene.node("tray_panel");
    let bg_scroll = scene.node("bg_scroll");
    assert_eq!(
        scene.tree.state_attr(tray_panel, "data-presented"),
        Some("true")
    );
    // Flush against viewport bottom edge (gap = 0, margin = 0).
    let rect = scene.tree.visual_bounds(tray_panel).unwrap();
    assert!(
        (rect.y + rect.height - VIEWPORT[1]).abs() < 1.0,
        "non-modal bottom drawer must dock flush at y+h=400, got {rect:?}"
    );

    // Click background button -> fires action AND keeps non-modal drawer open.
    let bg_pt = scene.center("bg_btn");
    scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(MOUSE, bg_pt));
    scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, bg_pt));
    let actions = scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, bg_pt));
    assert!(
        scene
            .trigger_names(&actions)
            .iter()
            .any(|n| n == "bg_pressed"),
        "background button must activate through non-modal drawer"
    );
    assert_eq!(
        scene.tree.state_attr(tray_panel, "data-presented"),
        Some("true")
    );

    // Wheel scroll background scroll_view works (occlude = false).
    let scroll_pt = scene.center("bg_scroll");
    scene.dispatch(InputEvent::Wheel {
        id: MOUSE,
        point: scroll_pt,
        delta: [0.0, 64.0],
        modifiers: Modifiers::default(),
    });
    assert!(
        scene.tree.scroll_offset(bg_scroll)[1] > 0.0,
        "background wheel scroll must not be occluded"
    );

    // Open a modal dialog above -> blocks swiping the non-modal drawer.
    scene.set("modal_open", true.into());
    let h_start = scene.center("tray_handle");
    scene.at(0);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h_start));
    scene.at(40);
    scene.dispatch(PointerPhase::Move([0.0, 90.0]).at(MOUSE, [h_start[0], h_start[1] + 90.0]));
    assert_eq!(
        scene.tree.state_attr(tray_panel, "data-swiping"),
        None,
        "modal above non-modal drawer must block swipe"
    );
    scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, [h_start[0], h_start[1] + 90.0]));

    // Close modal dialog -> non-modal drawer swipes to dismiss freely!
    scene.set("modal_open", false.into());
    let h2 = scene.center("tray_handle");
    scene.at(100);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h2));
    scene.at(140);
    let h2_end = [h2[0], h2[1] + 100.0];
    scene.dispatch(PointerPhase::Move([0.0, 100.0]).at(MOUSE, h2_end));
    assert_eq!(
        scene.tree.state_attr(tray_panel, "data-swiping"),
        Some("true")
    );
    scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, h2_end));
    assert_eq!(scene.tree.state_attr(tray_panel, "data-presented"), None);
}

#[test]
fn handle_only_guards_all_pointer_types_preserves_inner_slider_and_blocks_modal_trap() {
    let source = r#"@fret(1)
export component Main() {
    state open: Bool = true
    state slider_val: Number = 20.0
    col(w: 480px, h: 400px) {
        drawer(key: "drawer", open <=> open, side: .bottom, handle_only: true) {
            col(key: "panel", w: 480px, h: 240px, gap: 12dp) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                slider(
                    key: "inner_slider",
                    value <=> slider_val,
                    min: 0,
                    max: 100,
                    step: 1,
                    w: 240px,
                    h: 28px,
                ) {
                    frame(key: "track", w: 240px, h: 8px) @wire(headless::Slider::Track) as part track
                    frame(key: "thumb", w: 16px, h: 16px) @wire(headless::Slider::Thumb) as part thumb
                }
                frame(key: "body_area", w: 480px, h: 140px)
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source, &[]);
    let panel = scene.node("panel");
    assert_eq!(
        scene.tree.state_attr(panel, "data-handle-only"),
        Some("true")
    );

    // Mouse, Touch, and Pen drags on body_area must NOT initiate drawer swipe!
    let body_pt = scene.center("body_area");
    for (idx, pointer) in [MOUSE, TOUCH, PEN].into_iter().enumerate() {
        let base_t = (idx as u64) * 200;
        scene.at(base_t);
        scene.dispatch(PointerPhase::Down(PRIMARY).at(pointer, body_pt));
        scene.at(base_t + 40);
        let moved = [body_pt[0], body_pt[1] + 80.0];
        scene.dispatch(PointerPhase::Move([0.0, 80.0]).at(pointer, moved));
        assert_eq!(
            scene.tree.state_attr(panel, "data-swiping"),
            None,
            "{pointer:?} drag on body must not start swipe under handle_only: true"
        );
        scene.dispatch(PointerPhase::Up(PRIMARY).at(pointer, moved));
    }

    // Dragging the inner Slider works cleanly without initiating drawer swipe AND updates slider value!
    let slider_node = scene.node("inner_slider");
    let slider_id = scene.base.control(slider_node).expect("slider control");
    let before_num = match scene.base.state(slider_id).unwrap().accepted_value() {
        UiValue::F64(v) => *v,
        other => panic!("expected numeric slider value, got {other:?}"),
    };
    let thumb_pt = scene.center("thumb");
    scene.at(600);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, thumb_pt));
    scene.at(620);
    let thumb_end = [thumb_pt[0] + 96.0, thumb_pt[1]];
    scene.dispatch(PointerPhase::Move([96.0, 0.0]).at(MOUSE, thumb_end));
    assert_eq!(scene.tree.state_attr(panel, "data-swiping"), None);
    scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, thumb_end));
    let after_num = match scene.base.state(slider_id).unwrap().accepted_value() {
        UiValue::F64(v) => *v,
        other => panic!("expected numeric slider value, got {other:?}"),
    };
    assert!(
        after_num > before_num + 20.0,
        "expected inner Slider value to increase substantially above {before_num}, got {after_num}"
    );

    // Dragging HANDLE moves and dismisses the drawer cleanly.
    let h_pt = scene.center("handle");
    scene.at(700);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(TOUCH, h_pt));
    scene.at(740);
    let h_end = [h_pt[0], h_pt[1] + 120.0];
    scene.dispatch(PointerPhase::Move([0.0, 120.0]).at(TOUCH, h_end));
    assert_eq!(scene.tree.state_attr(panel, "data-swiping"), Some("true"));
    scene.dispatch(PointerPhase::Up(PRIMARY).at(TOUCH, h_end));
    assert_eq!(scene.tree.state_attr(panel, "data-presented"), None);

    // Modal trap safety: handle_only: true with delegate_dismiss, no escape/backdrop/close/handle refuses presentation.
    let trap_source = r#"@fret(1)
action on_dismiss()
export component Main() {
    state open: Bool = true
    col(w: 480px, h: 400px) {
        drawer(
            key: "trap_drawer",
            open <=> open,
            handle_only: true,
            delegate_dismiss: true,
            dismiss_on_escape: false,
            dismiss_on_backdrop: false,
        ) {
            col(key: "trap_panel", w: 480px, h: 200px) @wire(headless::Drawer::Content) as part content {
                on dismiss => emit on_dismiss()
            }
        }
    }
}
"#;
    let trap = Scene::new(trap_source, &[]);
    assert_eq!(
        trap.tree
            .state_attr(trap.node("trap_panel"), "data-presented"),
        None,
        "modal trap with handle_only + missing HANDLE must refuse presentation"
    );
}

#[test]
fn should_scale_background_60hz_120hz_invariance_drag_interpolation_and_reduced_motion() {
    let source = r#"@fret(1)
extern shown: Bool
export component Main() {
    col(w: 480px, h: 400px) {
        drawer(
            key: "drawer",
            open <=> shown,
            side: .bottom,
            should_scale_background: true,
        ) {
            col(key: "panel", w: 480px, h: 220px) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
            }
        }
    }
}
"#;
    // Compare 60Hz (16ms x 30 = 480ms) vs 120Hz (8ms x 60 = 480ms) backdrop scale convergence!
    let mut s60 = Scene::new(source, &[("shown", false.into())]);
    let mut s120 = Scene::new(source, &[("shown", false.into())]);
    s60.set("shown", true.into());
    s120.set("shown", true.into());
    s60.step_fixed(10, 16); // 160ms
    s120.step_fixed(20, 8); // 160ms
    let scale_at = |scene: &Scene| {
        scene
            .tree
            .surface_layers(scene.surface())
            .find(|layer| layer.root == scene.node("panel"))
            .unwrap()
            .backdrop_scale
    };
    let mid_60 = scale_at(&s60);
    let mid_120 = scale_at(&s120);
    assert!(
        mid_60 < 0.99 && (mid_60 - mid_120).abs() < 0.005,
        "60Hz ({mid_60}) vs 120Hz ({mid_120}) must match analytically"
    );
    s60.step_fixed(60, 16);
    s120.step_fixed(120, 8);
    assert_eq!(s60.wake(), WakeDemand::Parked);
    assert_eq!(s120.wake(), WakeDemand::Parked);
    let settled_60 = scale_at(&s60);
    let settled_120 = scale_at(&s120);
    assert!((settled_60 - settled_120).abs() < 1e-4);
    assert!(
        (0.92..=0.96).contains(&settled_60),
        "settled backdrop_scale out of Vaul range: {settled_60}"
    );

    // Dragging halfway down interpolates effective DrawList transform halfway back to 1.0!
    let mut text = TextLayoutCache::new();
    let mut cache = PaintCache::new();
    let mut list_rest = DrawList::new();
    extract_draw_list_unobserved(
        &s60.tree,
        s60.surface(),
        &mut text,
        &mut cache,
        1.0,
        &mut list_rest,
    );
    let rest_scale = list_rest
        .commands()
        .iter()
        .find_map(|cmd| match *cmd {
            DrawCmd::PushTransform(id) => Some(list_rest.transform(id).unwrap()[0][0]),
            _ => None,
        })
        .expect("backdrop transform at rest");
    assert!((rest_scale - settled_60).abs() < 1e-4);

    let h = s60.center("handle");
    s60.at(2000);
    s60.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h));
    s60.at(2040);
    s60.dispatch(PointerPhase::Move([0.0, 110.0]).at(MOUSE, [h[0], h[1] + 110.0]));
    let mut list_drag = DrawList::new();
    extract_draw_list_unobserved(
        &s60.tree,
        s60.surface(),
        &mut text,
        &mut cache,
        1.0,
        &mut list_drag,
    );
    let drag_scale = list_drag
        .commands()
        .iter()
        .find_map(|cmd| match *cmd {
            DrawCmd::PushTransform(id) => Some(list_drag.transform(id).unwrap()[0][0]),
            _ => None,
        })
        .expect("backdrop transform during drag");
    assert!(
        drag_scale > rest_scale + 0.01 && drag_scale < 1.0,
        "dragging down must smoothly interpolate backdrop scale toward 1.0: rest={rest_scale} drag={drag_scale}"
    );

    // Reduced motion suppresses backdrop scaling and parks immediately.
    let mut reduced = Scene::with_env(source, &[("shown", true.into())], VIEWPORT, 1.0, true);
    assert_eq!(reduced.wake(), WakeDemand::Parked);
    assert_eq!(scale_at(&reduced), 1.0);
    let mut list_rm = DrawList::new();
    extract_draw_list_unobserved(
        &reduced.tree,
        reduced.surface(),
        &mut text,
        &mut cache,
        1.0,
        &mut list_rm,
    );
    assert!(
        !list_rm.commands().iter().any(|cmd| matches!(
            *cmd,
            DrawCmd::PushTransform(id)
                if list_rm.transform(id).is_some_and(|m| m[0][0] < 0.999)
        )),
        "reduced_motion must emit zero scaled backdrop transforms"
    );
    reduced.set("shown", false.into());
    assert_eq!(reduced.wake(), WakeDemand::Parked);
}

#[test]
fn nested_drawer_retreat_tracks_depth_drag_progress_rtl_and_lifo_escape() {
    let source = r#"@fret(1)
extern open_a: Bool
extern open_b: Bool
extern open_c: Bool
extern open_side: Bool
export component Main() {
    col(w: 480px, h: 400px) {
        drawer(key: "drawer_a", open <=> open_a, side: .bottom) {
            col(key: "panel_a", w: 480px, h: 240px) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle_a", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                drawer(key: "drawer_b", open <=> open_b, side: .bottom) {
                    col(key: "panel_b", w: 480px, h: 200px) @wire(headless::Drawer::Content) as part content {
                        frame(key: "handle_b", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                        drawer(key: "drawer_c", open <=> open_c, side: .bottom) {
                            col(key: "panel_c", w: 480px, h: 160px) @wire(headless::Drawer::Content) as part content {
                                frame(key: "handle_c", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                            }
                        }
                    }
                }
                drawer(key: "drawer_side", open <=> open_side, side: .right) {
                    col(key: "panel_side", w: 200px, h: 400px) @wire(headless::Drawer::Content) as part content {
                        frame(key: "handle_side", w: 24px, h: 400px) @wire(headless::Drawer::Handle) as part handle
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = Scene::new(
        source,
        &[
            ("open_a", true.into()),
            ("open_b", false.into()),
            ("open_c", false.into()),
            ("open_side", false.into()),
        ],
    );
    let panel_a = scene.node("panel_a");
    let panel_b = scene.node("panel_b");
    let layout_a = scene.tree.visual_bounds(panel_a).unwrap();

    // Orthogonal Right drawer over Bottom drawer does NOT trigger Bottom retreat.
    scene.set("open_side", true.into());
    scene.step_fixed(20, 16);
    assert_eq!(scene.tree.state_attr(panel_a, "data-nested-depth"), None);
    assert_eq!(scene.tree.paint_bounds(panel_a).unwrap(), layout_a);
    scene.set("open_side", false.into());

    // Open 2nd level (B) -> A retreats to depth 1 (~0.95 scale, -14dp peek).
    scene.set("open_b", true.into());
    scene.step_fixed(60, 16);
    assert_eq!(
        scene.tree.state_attr(panel_a, "data-nested-depth"),
        Some("1")
    );
    let paint_a_d1 = scene.tree.paint_bounds(panel_a).unwrap();
    assert!((paint_a_d1.y - (layout_a.y - 14.0)).abs() < 1.0);
    assert!((paint_a_d1.width - layout_a.width * 0.95).abs() < 1.0);
    assert_eq!(scene.wake(), WakeDemand::Parked);

    // Open 3rd level (C) -> A retreats to depth 2 (~0.90 scale, -28dp peek), B retreats to depth 1.
    scene.set("open_c", true.into());
    scene.step_fixed(60, 16);
    assert_eq!(
        scene.tree.state_attr(panel_a, "data-nested-depth"),
        Some("2")
    );
    assert_eq!(
        scene.tree.state_attr(panel_b, "data-nested-depth"),
        Some("1")
    );
    let paint_a_d2 = scene.tree.paint_bounds(panel_a).unwrap();
    assert!((paint_a_d2.y - (layout_a.y - 28.0)).abs() < 1.0);
    assert!((paint_a_d2.width - layout_a.width * 0.90).abs() < 1.0);
    assert_eq!(scene.wake(), WakeDemand::Parked);

    // Drag C halfway down -> A & B continuously pull forward 1:1 with data-nested-swiping == "true"!
    let hc = scene.center("handle_c");
    scene.at(3000);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, hc));
    scene.at(3250);
    let hc_mid = [hc[0], hc[1] + 80.0];
    scene.dispatch(PointerPhase::Move([0.0, 80.0]).at(MOUSE, hc_mid));
    assert_eq!(
        scene.tree.state_attr(panel_a, "data-nested-swiping"),
        Some("true")
    );
    assert_eq!(
        scene.tree.state_attr(panel_b, "data-nested-swiping"),
        Some("true")
    );
    let paint_a_mid = scene.tree.paint_bounds(panel_a).unwrap();
    assert!(
        paint_a_mid.y > paint_a_d2.y + 5.0 && paint_a_mid.y < paint_a_d1.y + 1.0,
        "dragging C halfway must interpolate A between depth 2 and depth 1: d2={paint_a_d2:?} mid={paint_a_mid:?} d1={paint_a_d1:?}"
    );
    // Drag C back to its resting position and release gently so C stays open for LIFO Escape.
    scene.at(3500);
    scene.dispatch(PointerPhase::Move([0.0, -80.0]).at(MOUSE, hc));
    scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, hc));
    scene.step_fixed(60, 16);
    assert_eq!(scene.get("open_c"), Some(true.into()));

    // LIFO Escape closes C -> B -> A and restores paint_transform to identity.
    let esc_c = scene.dispatch(key_down(KeyCode::Escape));
    assert_eq!(scene.accept_proposals(&esc_c), 1);
    scene.step_fixed(60, 16);
    assert_eq!(scene.get("open_c"), Some(false.into()));
    assert_eq!(
        scene.tree.state_attr(panel_a, "data-nested-depth"),
        Some("1")
    );
    let esc_b = scene.dispatch(key_down(KeyCode::Escape));
    assert_eq!(scene.accept_proposals(&esc_b), 1);
    scene.step_fixed(60, 16);
    assert_eq!(scene.get("open_b"), Some(false.into()));
    assert_eq!(scene.tree.state_attr(panel_a, "data-nested-depth"), None);
    assert_eq!(scene.tree.paint_bounds(panel_a).unwrap(), layout_a);
    assert_eq!(scene.wake(), WakeDemand::Parked);

    // RTL logical .end nested drawers resolve to physical Left and retreat rightward (+peek);
    // RTL logical .start resolves to physical Right and retreats leftward (-peek).
    let rtl_source = r#"@fret(1)
extern open_outer: Bool
extern open_inner: Bool
extern open_start_outer: Bool
extern open_start_inner: Bool
export component Main() {
    col(w: 480px, h: 400px, direction: .rtl) {
        drawer(key: "outer", open <=> open_outer, side: .end) {
            col(key: "outer_panel", w: 220px, h: 400px) @wire(headless::Drawer::Content) as part content {
                drawer(key: "inner", open <=> open_inner, side: .end) {
                    col(key: "inner_panel", w: 180px, h: 400px) @wire(headless::Drawer::Content) as part content
                }
            }
        }
        drawer(key: "start_outer", open <=> open_start_outer, side: .start) {
            col(key: "start_outer_panel", w: 220px, h: 400px) @wire(headless::Drawer::Content) as part content {
                drawer(key: "start_inner", open <=> open_start_inner, side: .start) {
                    col(key: "start_inner_panel", w: 180px, h: 400px) @wire(headless::Drawer::Content) as part content
                }
            }
        }
    }
}
"#;
    let mut rtl = Scene::with_env(
        rtl_source,
        &[
            ("open_outer", true.into()),
            ("open_inner", true.into()),
            ("open_start_outer", false.into()),
            ("open_start_inner", false.into()),
        ],
        VIEWPORT,
        1.0,
        false,
    );
    rtl.step_fixed(60, 16);
    let outer_panel = rtl.node("outer_panel");
    assert_eq!(rtl.tree.state_attr(outer_panel, "data-edge"), Some("left"));
    let rtl_layout = rtl.tree.visual_bounds(outer_panel).unwrap();
    let rtl_paint = rtl.tree.paint_bounds(outer_panel).unwrap();
    assert!(
        rtl_paint.x + rtl_paint.width > rtl_layout.x + rtl_layout.width + 10.0,
        "RTL .end nested drawer must resolve to physical Left and peek rightward (+peek): layout={rtl_layout:?} paint={rtl_paint:?}"
    );
    rtl.set("open_inner", false.into());
    rtl.set("open_outer", false.into());
    rtl.set("open_start_outer", true.into());
    rtl.set("open_start_inner", true.into());
    rtl.step_fixed(60, 16);
    let start_outer_panel = rtl.node("start_outer_panel");
    assert_eq!(
        rtl.tree.state_attr(start_outer_panel, "data-edge"),
        Some("right")
    );
    let start_layout = rtl.tree.visual_bounds(start_outer_panel).unwrap();
    let start_paint = rtl.tree.paint_bounds(start_outer_panel).unwrap();
    assert!(
        start_paint.x < start_layout.x - 10.0,
        "RTL .start nested drawer must resolve to physical Right and peek leftward (-peek): layout={start_layout:?} paint={start_paint:?}"
    );
    assert_eq!(rtl.wake(), WakeDemand::Parked);
}

#[test]
fn settled_vaul_drawers_allocate_zero_bytes_in_steady_state() {
    let source = r#"@fret(1)
export component Main() {
    state open_a: Bool = true
    state open_b: Bool = true
    state snap: Number = 0.5
    col(w: 480px, h: 400px) {
        drawer(
            key: "drawer_a",
            open <=> open_a,
            side: .bottom,
            should_scale_background: true,
            snap_points: [0.5, 1.0],
            active_snap_point <=> snap,
        ) {
            col(key: "panel_a", w: 480px, h: 240px) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle_a", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                drawer(key: "drawer_b", open <=> open_b, side: .bottom) {
                    col(key: "panel_b", w: 480px, h: 180px) @wire(headless::Drawer::Content) as part content {
                        frame(key: "handle_b", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source, &[]);
    // Warm one active animation frame (backdrop scale + nested retreat smoothing active),
    // then verify active animation frames perform 0 heap allocations!
    scene.step_ms(16);
    assert_ne!(scene.wake(), WakeDemand::Parked);
    let active_anim_info = measure(|| {
        for _ in 0..8 {
            scene.frame += 1;
            scene.time_ms += 16;
            scene.base.advance(
                &mut scene.tree,
                &mut scene.store,
                scene.frame,
                Duration::from_millis(16),
            );
            scene.base.sync_layout(&mut scene.tree);
        }
    });
    assert_eq!(
        active_anim_info.bytes_current, 0,
        "active Vaul backdrop/retreat animation must hold 0 B net heap delta: {active_anim_info:?}"
    );
    assert_eq!(
        active_anim_info.count_total, 0,
        "active Vaul backdrop/retreat animation must perform 0 heap allocations: {active_anim_info:?}"
    );

    scene.step_fixed(80, 16);
    assert_eq!(scene.wake(), WakeDemand::Parked);

    // Warm steady-state frame, then measure 0 B allocations across idle ticks & layout sync!
    scene.step_ms(16);
    let root = scene.surface();
    let adv_info = measure(|| {
        for _ in 0..10 {
            scene.frame += 1;
            scene.time_ms += 16;
            scene.base.advance(
                &mut scene.tree,
                &mut scene.store,
                scene.frame,
                Duration::from_millis(16),
            );
        }
    });
    let overlay_sync_info = measure(|| {
        for _ in 0..10 {
            scene.base.sync_overlay_layout(&mut scene.tree, root);
        }
    });
    let sync_info = measure(|| {
        for _ in 0..10 {
            scene.base.sync_layout(&mut scene.tree);
        }
    });
    assert_eq!(
        adv_info.bytes_current + overlay_sync_info.bytes_current + sync_info.bytes_current,
        0,
        "steady-state Vaul drawer stack must hold 0 B net heap delta: adv={adv_info:?} overlay={overlay_sync_info:?} sync={sync_info:?}"
    );
    assert_eq!(
        adv_info.count_total + overlay_sync_info.count_total + sync_info.count_total,
        0,
        "steady-state Vaul drawer stack must perform 0 heap allocations: adv={adv_info:?} overlay={overlay_sync_info:?} sync={sync_info:?}"
    );
}

#[test]
fn snap_receipt_settlement_is_order_independent_across_source_and_bundle() {
    let source = r#"@fret(1)
extern shown: Bool
extern snap: Number
export component Main() {
    col(w: 480px, h: 400px) {
        drawer &drw(
            open <=> shown,
            side: .bottom,
            snap_points: [0.25, 0.5, 0.75, 1.0],
            active_snap_point <=> snap,
        ) {
            col &panel(w: 480px, h: 320px) @wire(headless::Drawer::Content) as part content {
                frame &handle(w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
            }
        }
    }
}
"#;
    let program = parse_blueprint(source)
        .unwrap()
        .compile(CONTROL_TAGS)
        .unwrap();
    let bundle =
        FretBundle::from_fretb(program.fretb_bytes().unwrap(), &Default::default()).unwrap();

    // Test all 4 cases across BOTH source and .fretb bundle mounts:
    // (a) readback-before-receipt, (b) receipt-before-readback,
    // (c) normalized host acceptance (request 0.5 -> host writes 0.75),
    // (d) subsequent external override + duplicate terminal receipt rejection.
    for is_bundle in [false, true] {
        for readback_first in [false, true] {
            for normalized in [false, true] {
                let mut tree = UiTree::new();
                let mut store = DataStore::new();
                let shown = store.path("shown");
                let snap = store.path("snap");
                assert!(store.set(shown, true.into()));
                assert!(store.set(snap, UiValue::F64(1.0)));
                let mut base = BaseRuntime::default();
                let (root, drw, panel, handle, mut src, mut bnd): (
                    NodeId,
                    NodeId,
                    NodeId,
                    NodeId,
                    Option<MountedBlueprint>,
                    Option<MountedBundle>,
                ) = if !is_bundle {
                    let mount = program
                        .mount(
                            &mut tree,
                            &mut store,
                            "Main",
                            MountOptions {
                                track_changes: true,
                                ..Default::default()
                            },
                        )
                        .unwrap();
                    base.attach(&mut tree, &mut store, &mount).unwrap();
                    (
                        mount.root(),
                        mount.named_node("drw").unwrap(),
                        mount.named_node("panel").unwrap(),
                        mount.named_node("handle").unwrap(),
                        Some(mount),
                        None,
                    )
                } else {
                    let paths = [shown, snap];
                    let mount = bundle
                        .mount(
                            "Main",
                            &mut tree,
                            &mut store,
                            BundleMountOptions::default()
                                .with_extern_paths(&paths)
                                .with_tags(CONTROL_TAGS)
                                .with(|opt| opt.capture_properties = true),
                        )
                        .unwrap();
                    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
                    (
                        mount.root(),
                        mount.named_node("drw").unwrap(),
                        mount.named_node("panel").unwrap(),
                        mount.named_node("handle").unwrap(),
                        None,
                        Some(mount),
                    )
                };
                let sync = |base: &mut BaseRuntime,
                            tree: &mut UiTree,
                            store: &mut DataStore,
                            src: &mut Option<MountedBlueprint>,
                            bnd: &mut Option<MountedBundle>|
                 -> Vec<UiAction> {
                    let mut actions = Vec::new();
                    for _ in 0..3 {
                        if let Some(m) = src.as_mut() {
                            base.flush(tree, store, m).unwrap();
                            let batch = store.publish_frame(tree, [&mut *m]).unwrap();
                            actions.extend(batch.into_actions());
                            base.flush(tree, store, m).unwrap();
                        } else if let Some(m) = bnd.as_mut() {
                            let batch = store.publish_frame(tree, []).unwrap();
                            base.flush_bundle(tree, store, m).unwrap();
                            base.settle_bundle_edits(tree, store, m, &batch.settlements);
                            actions.extend(batch.into_actions());
                        }
                        tree.layout(LayoutPass::new(ViewportMetrics::new(VIEWPORT)));
                        base.sync_layout(tree);
                    }
                    actions
                };
                sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);

                // Drag from 1.0 down ~160px toward 0.5 slowly.
                let rect = tree.visual_bounds(handle).unwrap();
                let start = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
                base.sample_timer_time(&tree, 0);
                base.dispatch(
                    &mut tree,
                    &mut store,
                    root,
                    PointerPhase::Down(PRIMARY).at(MOUSE, start),
                    Default::default(),
                );
                sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
                base.sample_timer_time(&tree, 300_000_000);
                let end = [start[0], start[1] + 160.0];
                base.dispatch(
                    &mut tree,
                    &mut store,
                    root,
                    PointerPhase::Move([0.0, 160.0]).at(MOUSE, end),
                    Default::default(),
                );
                let swiping_mid = tree.state_attr(panel, "data-swiping").map(str::to_owned);
                let offset_mid = tree
                    .state_attr(panel, "data-swipe-offset")
                    .map(str::to_owned);
                sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
                base.dispatch(
                    &mut tree,
                    &mut store,
                    root,
                    PointerPhase::Up(PRIMARY).at(MOUSE, end),
                    Default::default(),
                );
                let actions = sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
                let tx = actions
                    .iter()
                    .find_map(|action| match action {
                        UiAction::SetPath {
                            tx,
                            mode: fret_core::EditMode::Absolute(UiValue::F64(v)),
                            ..
                        } if (*v - 0.5).abs() < 1e-4 => Some(*tx),
                        _ => None,
                    })
                    .unwrap_or_else(|| {
                        panic!(
                            "expected HostPath snap proposal 0.5 (bundle={is_bundle} readback_first={readback_first} normalized={normalized}): actions={actions:?} swiping_mid={swiping_mid:?} offset_mid={offset_mid:?} offset_end={:?} snap_attr={:?} start={start:?} rect={rect:?}",
                            tree.state_attr(panel, "data-swipe-offset"),
                            tree.state_attr(panel, "data-snap-point"),
                        )
                    });
                let occ = tree.occupant_id(drw).unwrap();
                let host_value = if normalized { 0.75 } else { 0.5 };
                let expected_offset = (1.0 - host_value as f32) * 320.0;

                if readback_first {
                    assert!(store.set(snap, UiValue::F64(host_value)));
                    let rev = store.revision(snap).unwrap();
                    sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
                    assert!(base.settle_layer_snap_request(
                        &mut tree,
                        occ,
                        tx,
                        fret_data::frame::SettlementOutcome::Applied { revision: rev },
                    ));
                } else {
                    assert!(store.set(snap, UiValue::F64(host_value)));
                    let rev = store.revision(snap).unwrap();
                    assert!(base.settle_layer_snap_request(
                        &mut tree,
                        occ,
                        tx,
                        fret_data::frame::SettlementOutcome::Applied { revision: rev },
                    ));
                    // Duplicate receipt before readback must be rejected!
                    assert!(!base.settle_layer_snap_request(
                        &mut tree,
                        occ,
                        tx,
                        fret_data::frame::SettlementOutcome::Applied { revision: rev },
                    ));
                    sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
                }
                // Duplicate receipt after full settlement must be rejected!
                assert!(!base.settle_layer_snap_request(
                    &mut tree,
                    occ,
                    tx,
                    fret_data::frame::SettlementOutcome::Applied {
                        revision: store.revision(snap).unwrap(),
                    },
                ));
                for frame in 1..=80u64 {
                    tree.admit_anim_frame_requests(root);
                    base.sample_timer_time(&tree, (300 + frame * 16) * 1_000_000);
                    base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
                    sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
                }
                let off: f32 = tree
                    .state_attr(panel, "data-swipe-offset")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0);
                assert!(
                    (off - expected_offset).abs() < 1.0,
                    "bundle={is_bundle} readback_first={readback_first} normalized={normalized}: expected offset {expected_offset}, got {off}"
                );

                // Subsequent external override must smoothly move drawer (proving no stale pending!).
                assert!(store.set(snap, UiValue::F64(0.25)));
                sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
                for frame in 81..=160u64 {
                    tree.admit_anim_frame_requests(root);
                    base.sample_timer_time(&tree, (300 + frame * 16) * 1_000_000);
                    base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
                    sync(&mut base, &mut tree, &mut store, &mut src, &mut bnd);
                }
                let ext_off: f32 = tree
                    .state_attr(panel, "data-swipe-offset")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0.0);
                assert!(
                    (ext_off - 240.0).abs() < 1.0,
                    "subsequent external override to 0.25 failed (stale pending!): bundle={is_bundle} readback_first={readback_first} normalized={normalized} off={ext_off}"
                );
            }
        }
    }

    // Also verify `.fretb` `LocalPath` (`state snap`) settles cleanly through `finish_bundle_flush`
    // where readback happens before `settle_bundle_edits` without leaving stale `pending`.
    let local_source = r#"@fret(1)
export component Main() {
    state shown: Bool = true
    state snap: Number = 1.0
    col(w: 480px, h: 400px) {
        drawer &drw(
            open <=> shown,
            side: .bottom,
            snap_points: [0.5, 1.0],
            active_snap_point <=> snap,
        ) {
            col &panel(w: 480px, h: 320px) @wire(headless::Drawer::Content) as part content {
                frame &handle(w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
            }
        }
    }
}
"#;
    let local_bundle =
        FretBundle::compile_single_module_with_tags(local_source, CONTROL_TAGS).unwrap();
    let mut ui = fret_base::UiSession::new();
    let mut mount = ui
        .mount_bundle(
            &local_bundle,
            "Main",
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with(|opt| opt.capture_properties = true),
        )
        .unwrap();
    let root = mount.root();
    let panel = mount.named_node("panel").unwrap();
    let handle = mount.named_node("handle").unwrap();
    let step_input =
        fret_data::frame::SurfaceFrameInput::new(root, ViewportMetrics::new(VIEWPORT), 1.0, 0.016);
    for _ in 0..3 {
        ui.step_bundle(&mut mount, step_input).unwrap();
    }
    let rect = ui.tree().visual_bounds(handle).unwrap();
    let start = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    let end = [start[0], start[1] + 140.0];
    ui.dispatch(
        root,
        PointerPhase::Down(PRIMARY).at(MOUSE, start),
        Default::default(),
    );
    ui.step_bundle(&mut mount, step_input).unwrap();
    for step in 1..=14u32 {
        let y = start[1] + (step as f32) * 10.0;
        ui.dispatch(
            root,
            PointerPhase::Move([0.0, 10.0]).at(MOUSE, [start[0], y]),
            Default::default(),
        );
        ui.step_bundle(&mut mount, step_input).unwrap();
    }
    // Pause before release so velocity decays below fling/snap thresholds.
    for _ in 0..10 {
        ui.step_bundle(&mut mount, step_input).unwrap();
    }
    ui.dispatch(
        root,
        PointerPhase::Up(PRIMARY).at(MOUSE, end),
        Default::default(),
    );
    for _ in 1..=80u64 {
        ui.step_bundle(&mut mount, step_input).unwrap();
    }
    let settled_off: f32 = ui
        .tree()
        .state_attr(panel, "data-swipe-offset")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    assert!(
        ui.tree().state_attr(panel, "data-presented") == Some("true")
            && (settled_off - 160.0).abs() < 1.0
            && ui.tree().state_attr(panel, "data-snap-point") == Some("0.5"),
        "bundle LocalPath snap must settle cleanly through finish_bundle_flush: presented={:?} off={settled_off} attr={:?}",
        ui.tree().state_attr(panel, "data-presented"),
        ui.tree().state_attr(panel, "data-snap-point")
    );
    // Second drag back up to 1.0 must also settle cleanly (no stale pending left behind).
    let rect2 = ui.tree().visual_bounds(handle).unwrap();
    let start2 = [rect2.x + rect2.width * 0.5, rect2.y + rect2.height * 0.5];
    let end2 = [start2[0], start2[1] - 140.0];
    ui.dispatch(
        root,
        PointerPhase::Down(PRIMARY).at(MOUSE, start2),
        Default::default(),
    );
    ui.step_bundle(&mut mount, step_input).unwrap();
    for step in 1..=14u32 {
        let y = start2[1] - (step as f32) * 10.0;
        ui.dispatch(
            root,
            PointerPhase::Move([0.0, -10.0]).at(MOUSE, [start2[0], y]),
            Default::default(),
        );
        ui.step_bundle(&mut mount, step_input).unwrap();
    }
    for _ in 0..10 {
        ui.step_bundle(&mut mount, step_input).unwrap();
    }
    ui.dispatch(
        root,
        PointerPhase::Up(PRIMARY).at(MOUSE, end2),
        Default::default(),
    );
    for _ in 1..=80u64 {
        ui.step_bundle(&mut mount, step_input).unwrap();
    }
    let settled_back: f32 = ui
        .tree()
        .state_attr(panel, "data-swipe-offset")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0);
    assert!(
        settled_back.abs() < 1.0 && ui.tree().state_attr(panel, "data-snap-point") == Some("1"),
        "subsequent bundle LocalPath snap back to 1.0 failed: off={settled_back} attr={:?}",
        ui.tree().state_attr(panel, "data-snap-point")
    );
}

#[test]
fn delayed_snap_receipt_holds_optimistic_offset_and_clip_beyond_spring_settle() {
    let source = r#"@fret(1)
extern shown: Bool
extern snap: Number
export component Main() {
    col(w: 480px, h: 400px) {
        drawer(
            key: "drawer",
            open <=> shown,
            side: .bottom,
            snap_points: [0.5, 1.0],
            active_snap_point <=> snap,
        ) {
            flow(key: "panel", dir: .col, wrap: false, w: 480px, h: 320px, pad: 12dp, gap: 8dp) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle", w: 100%, h: 24dp) @wire(headless::Drawer::Handle) as part handle
                scroll_view(key: "vp", w: 100%, h: clamp(0dp, .fit, 1fr), axis: .y) @wire(headless::Drawer::DrawerViewport) as part drawer_viewport {
                    col(w: 100%, h: 600dp)
                }
            }
        }
    }
}
"#;
    for accept in [true, false] {
        let mut scene = Scene::new(
            source,
            &[("shown", true.into()), ("snap", UiValue::F64(1.0))],
        );
        let h = scene.center("handle");
        scene.at(0);
        scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h));
        scene.at(250);
        let end = [h[0], h[1] + 140.0];
        scene.dispatch(PointerPhase::Move([0.0, 140.0]).at(MOUSE, end));
        let actions = scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, end));
        let tx = actions
            .iter()
            .find_map(|action| match action {
                UiAction::SetPath {
                    tx,
                    mode: fret_core::EditMode::Absolute(UiValue::F64(v)),
                    ..
                } if (*v - 0.5).abs() < 1e-4 => Some(*tx),
                _ => None,
            })
            .expect("expected 0.5 snap proposal");

        // Advance > 1.2s (80 frames x 16ms = 1280ms) WITHOUT delivering receipt.
        scene.step_fixed(80, 16);
        assert_eq!(scene.wake(), WakeDemand::Parked);
        let held_offset = scene.swipe_offset("panel");
        assert!(
            (held_offset - 160.0).abs() < 1.0,
            "accept={accept}: delayed receipt (>1.2s) must hold optimistic 0.5 offset (160px), got {held_offset}"
        );
        let vp_held = scene.tree.bounds(scene.node("vp")).unwrap();
        assert!(
            vp_held.height < 140.0,
            "accept={accept}: SnapClip must hold half-height viewport while awaiting delayed receipt, got {vp_held:?}"
        );

        let occ = scene.tree.occupant_id(scene.node("drawer")).unwrap();
        if accept {
            let path = scene.store.path("snap");
            assert!(scene.store.set(path, UiValue::F64(0.5)));
            let rev = scene.store.revision(path).unwrap();
            assert!(scene.base.settle_layer_snap_request(
                &mut scene.tree,
                occ,
                tx,
                fret_data::frame::SettlementOutcome::Applied { revision: rev },
            ));
            scene.flush_and_layout();
            // Commits in-place with zero second jump!
            assert!((scene.swipe_offset("panel") - 160.0).abs() < 0.5);
            assert_eq!(scene.wake(), WakeDemand::Parked);
        } else {
            assert!(scene.base.settle_layer_snap_request(
                &mut scene.tree,
                occ,
                tx,
                fret_data::frame::SettlementOutcome::Rejected,
            ));
            // Must spring smoothly back from held 160.0 (not teleport to 0.0!).
            let immediate = scene.swipe_offset("panel");
            assert!(
                immediate > 150.0,
                "delayed reject must start spring smoothly from held 160px offset, got {immediate}"
            );
            scene.step_ms(16);
            let mid = scene.swipe_offset("panel");
            assert!(
                mid > 20.0 && mid < 158.0,
                "delayed reject must animate smoothly toward 0.0, got {mid}"
            );
            scene.step_fixed(80, 16);
            assert!(scene.swipe_offset("panel").abs() < 0.5);
            assert_eq!(scene.wake(), WakeDemand::Parked);
        }
    }
}

#[test]
fn unclaimed_pointer_down_sub_slop_scroll_and_cancel_preserve_half_snap_scroll_offset() {
    let source = r#"@fret(1)
action item_hit()
export component Main() {
    state open: Bool = true
    state snap: Number = 0.5
    col(w: 480px, h: 400px) {
        drawer(
            key: "drawer",
            open <=> open,
            side: .bottom,
            snap_points: [0.5, 1.0],
            active_snap_point <=> snap,
        ) {
            flow(
                key: "panel",
                dir: .col,
                wrap: false,
                w: 480px,
                h: 320px,
                pad: 12dp,
                gap: 8dp,
            ) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle", w: 100%, h: 24dp) @wire(headless::Drawer::Handle) as part handle
                scroll_view(
                    key: "vp",
                    w: 100%,
                    h: clamp(0dp, .fit, 1fr),
                    axis: .y,
                    overscroll: .contain,
                ) @wire(headless::Drawer::DrawerViewport) as part drawer_viewport {
                    col(w: 100%, h: .fit, gap: 8dp) {
                        for idx in [1, 2, 3, 4, 5, 6, 7, 8] key idx {
                            frame(w: 100%, h: 40dp)
                        }
                        base_button(key: "bottom_btn", w: 120dp, h: 32dp) {
                            on press => emit item_hit()
                            frame(w: 120dp, h: 32dp) @wire(headless::Button::Trigger) as part trigger
                        }
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source, &[]);
    let vp = scene.node("vp");
    let vp_height_before = scene.tree.bounds(vp).unwrap().height;
    let max_scroll = scene.tree.scroll_limit(vp)[1];
    assert!(max_scroll > 200.0);
    assert!(scene.tree.set_scroll_offset(vp, [0.0, max_scroll]));
    scene.layout();
    let scrolled_y = scene.tree.scroll_offset(vp)[1];
    assert!((scrolled_y - max_scroll).abs() < 1.0);

    // 1. Touch PointerDown inside content (unclaimed candidate) must NOT clear viewport_size_cap or reset scroll!
    let btn_pt = scene.center("bottom_btn");
    scene.at(0);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(TOUCH, btn_pt));
    assert!(
        (scene.tree.bounds(vp).unwrap().height - vp_height_before).abs() < 0.5,
        "unclaimed PointerDown must preserve half-height viewport_size_cap"
    );
    assert!(
        (scene.tree.scroll_offset(vp)[1] - scrolled_y).abs() < 1.0,
        "unclaimed PointerDown must preserve scroll offset"
    );
    // 2. Sub-slop move + tap Up preserves scroll offset & activates button!
    scene.at(16);
    scene.dispatch(PointerPhase::Move([0.0, 2.0]).at(TOUCH, [btn_pt[0], btn_pt[1] + 2.0]));
    assert!((scene.tree.bounds(vp).unwrap().height - vp_height_before).abs() < 0.5);
    let actions = scene.dispatch(PointerPhase::Up(PRIMARY).at(TOUCH, [btn_pt[0], btn_pt[1] + 2.0]));
    assert!(
        scene
            .trigger_names(&actions)
            .iter()
            .any(|n| n == "item_hit"),
        "tap after sub-slop touch must activate bottom button"
    );
    assert!((scene.tree.scroll_offset(vp)[1] - scrolled_y).abs() < 1.0);

    // 3. Touch PointerDown + Cancel preserves clip & scroll offset!
    scene.at(100);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(TOUCH, btn_pt));
    scene.dispatch(InputEvent::PointerCancel { id: TOUCH });
    assert!((scene.tree.bounds(vp).unwrap().height - vp_height_before).abs() < 0.5);
    assert!((scene.tree.scroll_offset(vp)[1] - scrolled_y).abs() < 1.0);

    // 4. Touch ScrollPan win (dragging up/down while scrolled inside list) keeps half-height clip!
    let vp_mid = scene.center("vp");
    scene.at(200);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(TOUCH, vp_mid));
    scene.at(220);
    scene.dispatch(PointerPhase::Move([0.0, 40.0]).at(TOUCH, [vp_mid[0], vp_mid[1] + 40.0]));
    assert!(
        (scene.tree.bounds(vp).unwrap().height - vp_height_before).abs() < 0.5,
        "ScrollPan win must keep half-height viewport clip intact"
    );
    scene.dispatch(PointerPhase::Up(PRIMARY).at(TOUCH, [vp_mid[0], vp_mid[1] + 40.0]));
    assert!((scene.tree.bounds(vp).unwrap().height - vp_height_before).abs() < 0.5);
}

#[test]
fn repeated_window_resize_at_half_snap_remeasures_fresh_full_extent_and_keeps_last_item_clickable()
{
    let source = r#"@fret(1)
action last_hit()
export component Main() {
    state open: Bool = true
    state snap: Number = 0.5
    col(w: 100vw, h: 100vh) {
        drawer(
            key: "drawer",
            open <=> open,
            side: .bottom,
            snap_points: [0.5, 1.0],
            active_snap_point <=> snap,
        ) {
            flow(
                key: "panel",
                dir: .col,
                wrap: false,
                w: 100vw,
                h: 80vh,
                pad: 12dp,
                gap: 8dp,
            ) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle", w: 100%, h: 24dp) @wire(headless::Drawer::Handle) as part handle
                scroll_view(
                    key: "vp",
                    w: 100%,
                    h: clamp(0dp, .fit, 1fr),
                    axis: .y,
                    overscroll: .contain,
                ) @wire(headless::Drawer::DrawerViewport) as part drawer_viewport {
                    col(w: 100%, h: .fit, gap: 8dp) {
                        for idx in [1, 2, 3, 4, 5, 6, 7, 8] key idx {
                            frame(w: 100%, h: 36dp)
                        }
                        base_button(key: "last_btn", w: 120dp, h: 32dp) {
                            on press => emit last_hit()
                            frame(w: 120dp, h: 32dp) @wire(headless::Button::Trigger) as part trigger
                        }
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source, &[]);
    let panel = scene.node("panel");
    let vp = scene.node("vp");
    let last_btn = scene.node("last_btn");

    for height in [400.0_f32, 260.0, 520.0, 300.0] {
        scene.resize([480.0, height], 1.0);
        let expected_full = height * 0.8;
        let panel_rect = scene.tree.bounds(panel).unwrap();
        assert!(
            (panel_rect.height - expected_full).abs() < 2.0,
            "resize vh={height}: expected freshly measured full_extent={expected_full}, got {panel_rect:?}"
        );
        let vp_visual = scene.tree.visual_bounds(vp).unwrap();
        assert!(
            vp_visual.y >= 0.0 && vp_visual.y + vp_visual.height <= height + 1.5,
            "resize vh={height}: viewport must fit visible half: {vp_visual:?}"
        );
        let max_scroll = scene.tree.scroll_limit(vp)[1];
        assert!(
            max_scroll > 0.0,
            "resize vh={height}: expected scrollable viewport"
        );
        let _ = scene.tree.set_scroll_offset(vp, [0.0, max_scroll]);
        assert!(
            (scene.tree.scroll_offset(vp)[1] - max_scroll).abs() < 0.5,
            "resize vh={height}: viewport must reach bottom scroll limit {max_scroll}"
        );
        scene.layout();
        let btn_rect = scene.tree.visual_bounds(last_btn).unwrap();
        assert!(
            btn_rect.y >= 0.0 && btn_rect.y + btn_rect.height <= height + 1.5,
            "resize vh={height}: last button must scroll into visible bounds: {btn_rect:?}"
        );
        let pt = [
            btn_rect.x + btn_rect.width * 0.5,
            btn_rect.y + btn_rect.height * 0.5,
        ];
        scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(MOUSE, pt));
        scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, pt));
        let actions = scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, pt));
        assert!(
            scene
                .trigger_names(&actions)
                .iter()
                .any(|n| n == "last_hit"),
            "resize vh={height}: last item must remain clickable"
        );
    }
}

#[test]
fn top_bottom_left_right_and_rtl_half_snap_viewports_are_visible_and_clickable() {
    for (label, dir_attr, side_attr) in [
        ("top", "", ".top"),
        ("bottom", "", ".bottom"),
        ("left", "", ".left"),
        ("right", "", ".right"),
        ("rtl_start", "direction: .rtl, ", ".start"),
        ("rtl_end", "direction: .rtl, ", ".end"),
    ] {
        let horizontal = matches!(side_attr, ".top" | ".bottom");
        let panel_size = if horizontal {
            "w: 480px, h: 320px"
        } else {
            "w: 320px, h: 400px"
        };
        let handle_size = if horizontal {
            "w: 100%, h: 24px"
        } else {
            "w: 24px, h: 100%"
        };
        let flow_dir = if horizontal { ".col" } else { ".row" };
        let reverse = matches!(side_attr, ".top" | ".left" | ".start");
        let stack_size = if horizontal {
            "w: 100%, h: 1fr"
        } else {
            "w: 1fr, h: 100%"
        };
        let source = format!(
            r#"@fret(1)
action item_hit()
export component Main() {{
    state open: Bool = true
    state snap: Number = 0.5
    col({dir_attr}w: 480px, h: 400px) {{
        sheet(
            key: "sheet",
            open <=> open,
            side: {side_attr},
            swipe: true,
            snap_points: [0.5, 1.0],
            active_snap_point <=> snap,
        ) {{
            flow(
                key: "panel",
                dir: {flow_dir},
                wrap: false,
                reverse: {reverse},
                {panel_size},
                pad: 12dp,
                gap: 8dp,
            ) @wire(headless::Sheet::Content) as part content {{
                frame(key: "handle", {handle_size}) @wire(headless::Sheet::Handle) as part handle
                stack({stack_size}) {{
                    scroll_view(key: "vp", w: 100%, h: 100%, axis: .y, overscroll: .contain) @wire(headless::Sheet::DrawerViewport) as part drawer_viewport {{
                        col(w: 100%, h: .fit, gap: 8dp) {{
                            for idx in [1, 2, 3, 4, 5, 6, 7, 8] key idx {{
                                frame(w: 100%, h: 36dp)
                            }}
                            base_button(key: "last_btn", w: 80dp, h: 32dp) {{
                                on press => emit item_hit()
                                frame(w: 80dp, h: 32dp) @wire(headless::Button::Trigger) as part trigger
                            }}
                        }}
                    }}
                }}
            }}
        }}
    }}
}}
"#
        );
        let mut scene = Scene::new(&source, &[]);
        let vp = scene.node("vp");
        let last_btn = scene.node("last_btn");
        let vp_visual = scene.tree.visual_bounds(vp).unwrap();
        assert!(
            vp_visual.x >= -1.0
                && vp_visual.y >= -1.0
                && vp_visual.x + vp_visual.width <= VIEWPORT[0] + 1.5
                && vp_visual.y + vp_visual.height <= VIEWPORT[1] + 1.5
                && vp_visual.width > 40.0
                && vp_visual.height > 40.0,
            "{label}: scroll_viewport must intersect visible surface region: {vp_visual:?}"
        );
        let max_scroll = scene.tree.scroll_limit(vp)[1];
        assert!(max_scroll > 0.0, "{label}: expected scrollable viewport");
        let _ = scene.tree.set_scroll_offset(vp, [0.0, max_scroll]);
        assert!(
            (scene.tree.scroll_offset(vp)[1] - max_scroll).abs() < 0.5,
            "{label}: viewport must reach bottom scroll limit {max_scroll}"
        );
        scene.layout();
        let btn_rect = scene.tree.visual_bounds(last_btn).unwrap();
        assert!(
            btn_rect.x >= -1.0
                && btn_rect.y >= -1.0
                && btn_rect.x + btn_rect.width <= VIEWPORT[0] + 1.5
                && btn_rect.y + btn_rect.height <= VIEWPORT[1] + 1.5,
            "{label}: last item must be visible inside viewport at 0.5 snap: {btn_rect:?}"
        );
        let pt = [
            btn_rect.x + btn_rect.width * 0.5,
            btn_rect.y + btn_rect.height * 0.5,
        ];
        scene.dispatch(PointerPhase::Move([0.0, 0.0]).at(MOUSE, pt));
        scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, pt));
        let actions = scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, pt));
        assert!(
            scene
                .trigger_names(&actions)
                .iter()
                .any(|n| n == "item_hit"),
            "{label}: last item must be clickable at 0.5 snap"
        );
    }
}

#[test]
fn handle_only_modal_trap_checks_writable_open_and_live_hittable_handle() {
    // 1. Writable `open <=> open` with delegate_dismiss: false, no escape/backdrop/close, and missing HANDLE -> refuses!
    let missing_handle = r#"@fret(1)
export component Main() {
    state open: Bool = true
    col(w: 480px, h: 400px) {
        drawer(
            key: "d",
            open <=> open,
            handle_only: true,
            dismiss_on_escape: false,
            dismiss_on_backdrop: false,
        ) {
            col(key: "panel", w: 480px, h: 200px) @wire(headless::Drawer::Content) as part content
        }
    }
}
"#;
    let scene_missing = Scene::new(missing_handle, &[]);
    assert_eq!(
        scene_missing
            .tree
            .state_attr(scene_missing.node("panel"), "data-presented"),
        None,
        "handle_only modal with writable open and no HANDLE must refuse presentation"
    );

    // 2. Outside-CONTENT HANDLE -> refuses!
    let outside_handle = r#"@fret(1)
export component Main() {
    state open: Bool = true
    col(w: 480px, h: 400px) {
        drawer(
            key: "d",
            open <=> open,
            handle_only: true,
            dismiss_on_escape: false,
            dismiss_on_backdrop: false,
        ) {
            frame(key: "outside_h", w: 100px, h: 24px, hit: .opaque) @wire(headless::Drawer::Handle) as part handle
            col(key: "panel", w: 480px, h: 200px) @wire(headless::Drawer::Content) as part content
        }
    }
}
"#;
    let scene_outside = Scene::new(outside_handle, &[]);
    assert_eq!(
        scene_outside
            .tree
            .state_attr(scene_outside.node("panel"), "data-presented"),
        None,
        "HANDLE outside CONTENT must not satisfy handle_only exit check"
    );

    // 3. Dynamic visibility / disabled / hit:.none / Display::Contents empty-vs-hittable child!
    let dynamic_handle = r#"@fret(1)
extern h_vis: Bool
extern h_dis: Bool
extern h_hit: Bool
extern show_child: Bool
export component Main() {
    state open: Bool = true
    col(w: 480px, h: 400px) {
        drawer(
            key: "d",
            open <=> open,
            handle_only: true,
            dismiss_on_escape: false,
            dismiss_on_backdrop: false,
        ) {
            col(key: "panel", w: 480px, h: 200px) @wire(headless::Drawer::Content) as part content {
                col(key: "wrap", display: .contents, visible: h_vis, disabled: h_dis) @wire(headless::Drawer::Handle) as part handle {
                    if show_child {
                        frame(key: "grab", w: 100px, h: 24px, hit: h_hit ? .opaque : .none)
                    }
                }
            }
        }
    }
}
"#;
    let mut dyn_scene = Scene::new(
        dynamic_handle,
        &[
            ("h_vis", true.into()),
            ("h_dis", false.into()),
            ("h_hit", true.into()),
            ("show_child", false.into()),
        ],
    );
    let panel = dyn_scene.node("panel");
    assert_eq!(
        dyn_scene.tree.state_attr(panel, "data-presented"),
        None,
        "empty Display::Contents HANDLE must refuse presentation"
    );
    // Add hittable child -> presents!
    dyn_scene.set("show_child", true.into());
    let wrap = dyn_scene.node("wrap");
    let children = dyn_scene.tree.children(wrap).to_vec();
    assert_eq!(
        dyn_scene.tree.state_attr(panel, "data-presented"),
        Some("true"),
        "wrap={wrap:?} children={children:?} wrap_elig={:?} child_eligs={:?} wrap_disp={:?}",
        dyn_scene.tree.eligibility(wrap),
        children
            .iter()
            .map(|&c| (
                c,
                dyn_scene.tree.eligibility(c),
                dyn_scene.tree.effective_layout_display(c)
            ))
            .collect::<Vec<_>>(),
        dyn_scene.tree.effective_layout_display(wrap),
    );
    // Make child hit:.none -> parks!
    dyn_scene.set("h_hit", false.into());
    assert_eq!(dyn_scene.tree.state_attr(panel, "data-presented"), None);
    // Restore hit:.opaque, disable handle -> parks!
    dyn_scene.set("h_hit", true.into());
    assert_eq!(
        dyn_scene.tree.state_attr(panel, "data-presented"),
        Some("true")
    );
    dyn_scene.set("h_dis", true.into());
    assert_eq!(dyn_scene.tree.state_attr(panel, "data-presented"), None);
    // Re-enable, then hide handle -> parks!
    dyn_scene.set("h_dis", false.into());
    assert_eq!(
        dyn_scene.tree.state_attr(panel, "data-presented"),
        Some("true")
    );
    dyn_scene.set("h_vis", false.into());
    assert_eq!(dyn_scene.tree.state_attr(panel, "data-presented"), None);
}

#[test]
fn active_drag_snap_recovery_and_five_deep_nested_stack_allocate_zero_bytes() {
    let source = r#"@fret(1)
export component Main() {
    state o1: Bool = true
    state o2: Bool = true
    state o3: Bool = true
    state o4: Bool = true
    state o5: Bool = true
    state snap1: Number = 0.5
    state snap5: Number = 0.5
    col(w: 480px, h: 400px) {
        drawer(
            key: "d1",
            open <=> o1,
            side: .bottom,
            should_scale_background: true,
            handle_only: true,
            snap_points: [0.5, 1.0],
            active_snap_point <=> snap1,
        ) {
            col(key: "p1", w: 480px, h: 280px) @wire(headless::Drawer::Content) as part content {
                frame(key: "h1", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                drawer(key: "d2", open <=> o2, side: .bottom) {
                    col(key: "p2", w: 480px, h: 250px) @wire(headless::Drawer::Content) as part content {
                        drawer(key: "d3", open <=> o3, side: .bottom) {
                            col(key: "p3", w: 480px, h: 220px) @wire(headless::Drawer::Content) as part content {
                                drawer(key: "d4", open <=> o4, side: .bottom) {
                                    col(key: "p4", w: 480px, h: 190px) @wire(headless::Drawer::Content) as part content {
                                        drawer(
                                            key: "d5",
                                            open <=> o5,
                                            side: .bottom,
                                            handle_only: true,
                                            snap_points: [0.5, 1.0],
                                            active_snap_point <=> snap5,
                                        ) {
                                            col(key: "p5", w: 480px, h: 160px) @wire(headless::Drawer::Content) as part content {
                                                frame(key: "h5", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source, &[]);
    scene.step_fixed(80, 16);
    assert_eq!(scene.wake(), WakeDemand::Parked);
    assert_eq!(
        scene.tree.state_attr(scene.node("p1"), "data-nested-depth"),
        Some("4")
    );

    // Begin drag on deepest (5th) drawer, warm 2 PointerMove frames, then measure continuous PointerMove = 0 B!
    let h5 = scene.center("h5");
    scene.at(2000);
    scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h5));
    scene.at(2016);
    scene.dispatch(PointerPhase::Move([0.0, 16.0]).at(MOUSE, [h5[0], h5[1] + 16.0]));
    scene.at(2032);
    scene.dispatch(PointerPhase::Move([0.0, 4.0]).at(MOUSE, [h5[0], h5[1] + 20.0]));
    assert_eq!(
        scene.tree.state_attr(scene.node("p5"), "data-swiping"),
        Some("true")
    );
    assert_eq!(
        scene
            .tree
            .state_attr(scene.node("p1"), "data-nested-swiping"),
        Some("true")
    );

    let surface = scene.surface();
    let drag_info = measure(|| {
        for step in 1..=8u64 {
            let y = h5[1] + 20.0 + (step as f32) * 2.0;
            scene.time_ms = 2032 + step * 16;
            scene
                .base
                .sample_timer_time(&scene.tree, scene.time_ms * 1_000_000);
            scene.base.dispatch(
                &mut scene.tree,
                &mut scene.store,
                surface,
                PointerPhase::Move([0.0, 2.0]).at(MOUSE, [h5[0], y]),
                Default::default(),
            );
        }
    });
    assert_eq!(
        drag_info.bytes_total, 0,
        "continuous nested drawer PointerMove must allocate 0 total bytes: {drag_info:?}"
    );
    assert_eq!(
        drag_info.count_total, 0,
        "continuous nested drawer PointerMove must perform 0 heap allocations: {drag_info:?}"
    );

    // Release gently (< 48px dismiss threshold) to enter active snap recovery on 5-deep stack,
    // warm 2 frames, then assert 0 B!
    scene.at(2400);
    scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, [h5[0], h5[1] + 36.0]));
    scene.step_ms(16);
    scene.step_ms(16);
    assert_eq!(
        scene
            .tree
            .state_attr(scene.node("p5"), "data-swipe-recovering"),
        Some("true")
    );
    let rec_info = measure(|| {
        for _ in 0..6 {
            scene.tree.admit_anim_frame_requests(surface);
            scene.frame += 1;
            scene.time_ms += 16;
            scene.base.advance(
                &mut scene.tree,
                &mut scene.store,
                scene.frame,
                Duration::from_millis(16),
            );
            scene.base.sync_layout(&mut scene.tree);
        }
    });
    assert_eq!(
        rec_info.bytes_total, 0,
        "5-deep drawer snap recovery frames must allocate 0 total bytes: {rec_info:?}"
    );
    assert_eq!(
        rec_info.count_total, 0,
        "5-deep drawer snap recovery frames must perform 0 heap allocations: {rec_info:?}"
    );
}

#[test]
fn compiler_restricts_edge_overlay_props_and_removes_unwired_active_snap_point_output() {
    // Unwired `&drw.active_snap_point` output must be rejected by the compiler.
    let unwired = r#"@fret(1)
export component Main() {
    state open: Bool = true
    out current: Number = &drw.active_snap_point
    drawer &drw(open <=> open, snap_points: [0.5, 1.0]) {
        col @wire(headless::Drawer::Content) as part content
    }
}
"#;
    assert!(
        parse_blueprint(unwired)
            .and_then(|bp| bp.compile(CONTROL_TAGS))
            .is_err(),
        "unwired `&drw.active_snap_point` output must be rejected"
    );

    // Edge-only props must be rejected on non-edge overlays like `dialog` and `popover`.
    for (tag, prop) in [
        ("dialog", "snap_points: [0.5, 1.0]"),
        ("dialog", "active_snap_point: 0.5"),
        ("dialog", "default_snap_point: 0.5"),
        ("dialog", "handle_only: true"),
        ("dialog", "should_scale_background: true"),
        ("popover", "snap_points: [0.5, 1.0]"),
        ("popover", "handle_only: true"),
    ] {
        let controller = if tag == "dialog" { "Dialog" } else { "Popover" };
        let bad = format!(
            r#"@fret(1)
export component Main() {{
    state open: Bool = false
    {tag}(open <=> open, {prop}) {{
        frame @wire(headless::{controller}::Trigger) as part trigger
        col @wire(headless::{controller}::Content) as part content
    }}
}}
"#
        );
        assert!(
            parse_blueprint(&bad)
                .and_then(|bp| bp.compile(CONTROL_TAGS))
                .is_err(),
            "`{tag}` must reject edge-only prop `{prop}`"
        );
    }

    // Both `drawer` and `sheet` accept edge props and `active_snap_point_change`.
    for (tag, controller) in [("drawer", "Drawer"), ("sheet", "Sheet")] {
        let good = format!(
            r#"@fret(1)
action snap_evt(Number)
export component Main() {{
    state open: Bool = true
    state snap: Number = 0.5
    {tag}(
        open <=> open,
        snap_points: [0.5, 1.0],
        default_snap_point: 0.5,
        active_snap_point <=> snap,
        handle_only: true,
        should_scale_background: true,
    ) {{
        on active_snap_point_change(next) => emit snap_evt(next)
        col @wire(headless::{controller}::Content) as part content {{
            frame @wire(headless::{controller}::Handle) as part handle
        }}
    }}
}}
"#
        );
        parse_blueprint(&good)
            .unwrap()
            .compile(CONTROL_TAGS)
            .unwrap_or_else(|err| panic!("`{tag}` must accept edge props: {err:#?}"));
    }
}

#[test]
fn pending_snap_request_revokes_on_close_port_rebind_and_target_removal() {
    let source = r#"@fret(1)
extern shown: Bool
extern use_alt: Bool
extern snap_a: Number
extern snap_b: Number
export component Main() {
    col(w: 480px, h: 400px) {
        if use_alt {
            drawer(
                key: "drawer",
                open <=> shown,
                side: .bottom,
                snap_points: [0.5, 1.0],
                active_snap_point <=> snap_b,
            ) {
                col(key: "panel", w: 480px, h: 300px) @wire(headless::Drawer::Content) as part content {
                    frame(key: "handle", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                }
            }
        } else {
            drawer(
                key: "drawer",
                open <=> shown,
                side: .bottom,
                snap_points: [0.5, 1.0],
                active_snap_point <=> snap_a,
            ) {
                col(key: "panel", w: 480px, h: 300px) @wire(headless::Drawer::Content) as part content {
                    frame(key: "handle", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                }
            }
        }
    }
}
"#;
    // 1. Revoke on close: closing drawer invalidates pending request -> late receipt returns false!
    let mut close_scene = Scene::new(
        source,
        &[
            ("shown", true.into()),
            ("use_alt", false.into()),
            ("snap_a", UiValue::F64(1.0)),
            ("snap_b", UiValue::F64(1.0)),
        ],
    );
    let h = close_scene.center("handle");
    close_scene.at(0);
    close_scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h));
    close_scene.at(200);
    close_scene.dispatch(PointerPhase::Move([0.0, 140.0]).at(MOUSE, [h[0], h[1] + 140.0]));
    let actions = close_scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, [h[0], h[1] + 140.0]));
    let tx = actions
        .iter()
        .find_map(|action| match action {
            UiAction::SetPath { tx, .. } => Some(*tx),
            _ => None,
        })
        .expect("snap proposal tx");
    let occ = close_scene
        .tree
        .occupant_id(close_scene.node("drawer"))
        .unwrap();
    close_scene.set("shown", false.into());
    close_scene.set("shown", true.into());
    assert!(
        !close_scene.base.settle_layer_snap_request(
            &mut close_scene.tree,
            occ,
            tx,
            fret_data::frame::SettlementOutcome::Applied { revision: 99 },
        ),
        "late receipt after close/reopen must be rejected (opening generation changed)"
    );

    // 2. Revoke on target removal / branch swap -> late receipt returns false!
    let mut swap_scene = Scene::new(
        source,
        &[
            ("shown", true.into()),
            ("use_alt", false.into()),
            ("snap_a", UiValue::F64(1.0)),
            ("snap_b", UiValue::F64(1.0)),
        ],
    );
    let h2 = swap_scene.center("handle");
    swap_scene.at(0);
    swap_scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h2));
    swap_scene.at(200);
    swap_scene.dispatch(PointerPhase::Move([0.0, 140.0]).at(MOUSE, [h2[0], h2[1] + 140.0]));
    let actions2 = swap_scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, [h2[0], h2[1] + 140.0]));
    let tx2 = actions2
        .iter()
        .find_map(|action| match action {
            UiAction::SetPath { tx, .. } => Some(*tx),
            _ => None,
        })
        .expect("snap proposal tx2");
    let occ2 = swap_scene
        .tree
        .occupant_id(swap_scene.node("drawer"))
        .unwrap();
    swap_scene.set("use_alt", true.into());
    assert!(
        !swap_scene.base.settle_layer_snap_request(
            &mut swap_scene.tree,
            occ2,
            tx2,
            fret_data::frame::SettlementOutcome::Applied { revision: 99 },
        ),
        "late receipt after branch swap/removal must be rejected"
    );
}

#[test]
fn explicit_null_and_out_of_range_active_snap_point_stay_controlled() {
    for authored in ["null", "5.0"] {
        let source = format!(
            r#"@fret(1)
export component Main() {{
    state open: Bool = true
    col(w: 480px, h: 400px) {{
        drawer(
            key: "drawer",
            open <=> open,
            side: .bottom,
            snap_points: [0.5, 1.0],
            default_snap_point: 0.5,
            active_snap_point: {authored},
        ) {{
            col(key: "panel", w: 480px, h: 300px) @wire(headless::Drawer::Content) as part content {{
                frame(key: "handle", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
            }}
        }}
    }}
}}
"#
        );
        let mut scene = Scene::new(&source, &[]);
        let panel = scene.node("panel");
        assert_eq!(scene.tree.state_attr(panel, "data-snap-point"), Some("0.5"));
        let h = scene.center("handle");
        scene.at(0);
        scene.dispatch(PointerPhase::Down(PRIMARY).at(MOUSE, h));
        scene.at(80);
        scene.dispatch(PointerPhase::Move([0.0, -130.0]).at(MOUSE, [h[0], h[1] - 130.0]));
        scene.dispatch(PointerPhase::Up(PRIMARY).at(MOUSE, [h[0], h[1] - 130.0]));
        scene.step_fixed(60, 16);
        assert_eq!(
            scene.tree.state_attr(panel, "data-snap-point"),
            Some("0.5"),
            "explicit read-only active_snap_point: {authored} must stay controlled and rebound"
        );
        assert!((scene.swipe_offset("panel") - 150.0).abs() < 0.5);
        assert_eq!(scene.wake(), WakeDemand::Parked);
    }
}

#[test]
fn live_reduced_motion_and_high_contrast_toggles_suppress_and_restore_settled_drawers() {
    let source = r#"@fret(1)
export component Main() {
    state open_a: Bool = true
    state open_b: Bool = true
    col(w: 480px, h: 400px) {
        drawer(
            key: "drawer_a",
            open <=> open_a,
            side: .bottom,
            should_scale_background: true,
        ) {
            col(key: "panel_a", w: 480px, h: 240px) @wire(headless::Drawer::Content) as part content {
                frame(key: "handle_a", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                drawer(key: "drawer_b", open <=> open_b, side: .bottom) {
                    col(key: "panel_b", w: 480px, h: 180px) @wire(headless::Drawer::Content) as part content {
                        frame(key: "handle_b", w: 480px, h: 24px) @wire(headless::Drawer::Handle) as part handle
                    }
                }
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source, &[]);
    scene.step_fixed(80, 16);
    assert_eq!(scene.wake(), WakeDemand::Parked);
    let panel_a = scene.node("panel_a");
    let layout_a = scene.tree.visual_bounds(panel_a).unwrap();
    let scale_of = |scene: &Scene| {
        scene
            .tree
            .surface_layers(scene.surface())
            .find(|l| l.root == panel_a)
            .unwrap()
            .backdrop_scale
    };
    assert!(scale_of(&scene) < 0.98);
    assert!(scene.tree.paint_bounds(panel_a).unwrap().y < layout_a.y - 10.0);

    // 1. Live toggle high_contrast = true AFTER drawers have settled -> immediately suppresses BOTH backdrop & retreat!
    scene.set_high_contrast(true);
    scene.step_ms(16);
    assert_eq!(scale_of(&scene), 1.0);
    assert_eq!(scene.tree.paint_bounds(panel_a).unwrap(), layout_a);
    assert_eq!(scene.wake(), WakeDemand::Parked);

    // 2. Live restore high_contrast = false -> smoothly restores BOTH backdrop scaling & nested retreat!
    scene.set_high_contrast(false);
    scene.step_fixed(80, 16);
    assert!(scale_of(&scene) < 0.98);
    assert!(scene.tree.paint_bounds(panel_a).unwrap().y < layout_a.y - 10.0);
    assert_eq!(scene.wake(), WakeDemand::Parked);

    // 3. Live toggle reduced_motion = true AFTER drawers have settled -> immediately suppresses BOTH & parks!
    scene.tree.set_reduced_motion(true);
    scene.step_ms(16);
    assert_eq!(scale_of(&scene), 1.0);
    assert_eq!(scene.tree.paint_bounds(panel_a).unwrap(), layout_a);
    assert_eq!(scene.wake(), WakeDemand::Parked);

    // 4. Live restore reduced_motion = false -> smoothly restores BOTH!
    scene.tree.set_reduced_motion(false);
    scene.step_fixed(80, 16);
    assert!(scale_of(&scene) < 0.98);
    assert!(scene.tree.paint_bounds(panel_a).unwrap().y < layout_a.y - 10.0);
    assert_eq!(scene.wake(), WakeDemand::Parked);
}

#[test]
fn side_by_side_portal_local_modal_drawers_do_not_trigger_cross_pane_retreat() {
    let source = r#"@fret(1)
export component Main() {
    state open_a: Bool = true
    state open_b: Bool = true
    row(w: 480px, h: 400px) {
        col &pane_a(key: "pane_a", w: 240px, h: 400px) @portal_host(space: .local, clip: .panel, modal: .local) {
            drawer(key: "drawer_a", open <=> open_a, side: .bottom) {
                col(key: "panel_a", w: 240px, h: 180px) @wire(headless::Drawer::Content) as part content
                    @portal(to: &pane_a)
            }
        }
        col &pane_b(key: "pane_b", w: 240px, h: 400px) @portal_host(space: .local, clip: .panel, modal: .local) {
            drawer(key: "drawer_b", open <=> open_b, side: .bottom) {
                col(key: "panel_b", w: 240px, h: 180px) @wire(headless::Drawer::Content) as part content
                    @portal(to: &pane_b)
            }
        }
    }
}
"#;
    let mut scene = Scene::new(source, &[]);
    scene.step_fixed(60, 16);
    let panel_a = scene.node("panel_a");
    let panel_b = scene.node("panel_b");
    assert_eq!(
        scene.tree.state_attr(panel_a, "data-nested-depth"),
        None,
        "independent PortalModal::Local pane_b drawer must NOT trigger retreat on pane_a drawer"
    );
    assert_eq!(scene.tree.state_attr(panel_b, "data-nested-depth"), None);
    assert_eq!(
        scene.tree.paint_bounds(panel_a).unwrap(),
        scene.tree.visual_bounds(panel_a).unwrap()
    );
    assert_eq!(scene.wake(), WakeDemand::Parked);
}

#[test]
fn content_node_swap_revokes_stale_retreat_paint_transform() {
    let source = r#"@fret(1)
extern swap_content: Bool
extern open_inner: Bool
export component Main() {
    state open_outer: Bool = true
    col(w: 480px, h: 400px) {
        drawer(key: "outer", open <=> open_outer, side: .bottom) {
            if !swap_content {
                col(key: "panel_old", w: 480px, h: 240px) @wire(headless::Drawer::Content) as part content {
                    drawer(key: "inner", open <=> open_inner, side: .bottom) {
                        col(key: "panel_inner", w: 480px, h: 180px) @wire(headless::Drawer::Content) as part content
                    }
                }
            } else {
                col(key: "panel_new", w: 480px, h: 240px) @wire(headless::Drawer::Content) as part content
            }
        }
    }
}
"#;
    let mut scene = Scene::new(
        source,
        &[("swap_content", false.into()), ("open_inner", true.into())],
    );
    scene.step_fixed(60, 16);
    let panel_old = scene.node("panel_old");
    assert_eq!(
        scene.tree.state_attr(panel_old, "data-nested-depth"),
        Some("1")
    );
    assert!(
        scene.tree.paint_bounds(panel_old).unwrap().y
            < scene.tree.visual_bounds(panel_old).unwrap().y - 10.0
    );

    // Swap CONTENT to a brand-new node -> old retreat state resets cleanly and new node has identity transform!
    scene.set("swap_content", true.into());
    scene.step_fixed(20, 16);
    let panel_new = scene.node("panel_new");
    assert_eq!(scene.tree.state_attr(panel_new, "data-nested-depth"), None);
    assert_eq!(
        scene.tree.paint_bounds(panel_new).unwrap(),
        scene.tree.visual_bounds(panel_new).unwrap()
    );
    assert_eq!(scene.wake(), WakeDemand::Parked);
}
