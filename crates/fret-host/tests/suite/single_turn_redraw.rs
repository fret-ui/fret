use std::time::{Duration, Instant};

use fret_base::CONTROL_TAGS;
use fret_core::{
    CursorIcon, InputEvent, NodeId, PointerButton, PointerId, PseudoState, WakeDemand,
    input::PointerPhase, layout::ViewportMetrics, semantics::SemanticsRole, text::TextLayoutCache,
};
use fret_data::{
    ColorScheme, DataStore, SurfaceEnvironment, UiValue, frame::SurfaceFrameInput,
    patch::MountOptions, runtime::MountedBundle,
};
use fret_host::{
    ClipboardService, HostApp, SurfaceId,
    driver_core::{HostSessionDriver, PlatformEffect},
    session::HostedSurface,
};
use fret_render::UiSurface;

use super::common::test_text;
use super::package;

struct SingleTurnApp {
    mount: MountedBundle,
}

impl HostApp for SingleTurnApp {
    fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
        std::iter::once(&mut self.mount)
    }
}

struct LiveTurnHarness {
    ui: HostedSurface,
    app: SingleTurnApp,
    text: TextLayoutCache,
    now: Instant,
    start: Instant,
    cursor: CursorIcon,
    viewport: [f32; 2],
}

impl LiveTurnHarness {
    fn mount(source: &str, viewport: [f32; 2]) -> Self {
        let blueprint = package::compile(
            "scene.fret",
            &[("scene.fret", source)],
            &[("app", "fret-ui-app")],
            CONTROL_TAGS,
        )
        .expect("compile single-turn scene");
        let compiled = blueprint.compile(CONTROL_TAGS).expect("compile tags");
        let mut tree = fret_core::UiTree::new();
        let mut store = DataStore::new();
        let mut controls = fret_base::BaseRuntime::default();
        let mut environment = SurfaceEnvironment::new(ViewportMetrics::new(viewport), 1.0, 1.0);
        environment.color_scheme = Some(ColorScheme::Dark);
        environment.reduced_motion = Some(false);
        let mount = compiled
            .mount(
                &mut tree,
                &mut store,
                "Scene",
                MountOptions::default().with(|options| {
                    options.track_changes = true;
                    options.environment = fret_data::patch::EnvironmentScope::Initial(environment);
                }),
            )
            .expect("mount scene");
        controls
            .attach(&mut tree, &mut store, &mount)
            .expect("attach controls");
        let root = mount.root();
        let mut ui = HostedSurface::new(tree, store, controls, root);
        let mut app = SingleTurnApp { mount };
        let mut text = test_text();
        let start = Instant::now();
        let input = Self::frame_input(root, viewport, 0.0);
        ui.store
            .set_surface_environment(&ui.tree, root, environment);
        let first = ui
            .step_with_app_at(SurfaceId::ROOT, input, start, &mut text, &mut app)
            .expect("initial frame");
        assert!(first.repainted(), "initial frame must paint");
        Self {
            ui,
            app,
            text,
            now: start,
            start,
            cursor: CursorIcon::Default,
            viewport,
        }
    }

    fn frame_input(root: NodeId, viewport: [f32; 2], delta_seconds: f32) -> SurfaceFrameInput {
        let screen = UiSurface::Offscreen {
            width: viewport[0],
            height: viewport[1],
            scale_factor: 1.0,
        };
        SurfaceFrameInput::new(root, ViewportMetrics::new(viewport), 1.0, delta_seconds)
            .for_surface(screen)
    }

    fn monotonic_ns(&self) -> u64 {
        self.now.saturating_duration_since(self.start).as_nanos() as u64
    }

    fn node_center(&self, node: NodeId) -> [f32; 2] {
        let rect = self
            .ui
            .tree
            .visual_bounds(node)
            .unwrap_or_else(|| panic!("missing visual bounds for {node:?}"));
        [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
    }

    fn find_role_label(&self, role: SemanticsRole, label: &str) -> NodeId {
        self.ui
            .tree
            .node_ids()
            .find(|&node| {
                self.ui.tree.is_available(node)
                    && self
                        .ui
                        .tree
                        .semantic_node(node)
                        .is_some_and(|sem| sem.role == role && sem.label.as_deref() == Some(label))
            })
            .unwrap_or_else(|| panic!("missing node role={role:?} label={label:?}"))
    }

    fn find_key_under(&self, ancestor: NodeId, key: &str) -> NodeId {
        self.ui
            .tree
            .find_by_key(ancestor, key)
            .unwrap_or_else(|| panic!("missing key {key:?} under {ancestor:?}"))
    }

    fn dispatch_live(&mut self, event: InputEvent) -> bool {
        let input = Self::frame_input(self.ui.root, self.viewport, 0.0);
        self.ui
            .prepare_input_layout(
                SurfaceId::ROOT,
                &event,
                input,
                &mut self.text,
                &mut self.app,
            )
            .expect("prepare input layout");
        let mut response = self.ui.controls.dispatch(
            &mut self.ui.tree,
            &mut self.ui.store,
            self.ui.root,
            event.clone(),
            Default::default(),
        );
        let _ = self.ui.settle_input_with_app(
            &mut self.app,
            &mut ClipboardService::default(),
            (fret_host::HostWindowId::PRIMARY, SurfaceId::ROOT),
            Some(&event),
            &mut response,
            &mut self.text,
        );
        let next_cursor = self
            .ui
            .tree
            .cursor_icon_with(PointerId::Mouse, self.app.cursor_resolver(SurfaceId::ROOT));
        // Mirror real native `surface_dispatch.rs` exactly (`changed = false`) so consumed
        // events without visual invalidation NEVER mask missing redraw triggers (P2-11).
        let effects =
            HostSessionDriver::input_effects(&self.ui.tree, self.cursor, next_cursor, false);
        self.cursor = next_cursor;
        effects
            .into_iter()
            .any(|effect| matches!(effect, PlatformEffect::RequestRedraw))
    }

    /// Presents strictly ONE frame at 0ms elapsed time, honoring `PlatformEffect::RequestRedraw`
    /// or an immediately due `WakeDemand`. Never advances artificial timers.
    fn present_immediate_turn(&mut self, requested_redraw: bool) -> bool {
        let wake = HostSessionDriver::wake_demand(
            &self.ui.tree,
            &self.ui.controls,
            self.ui.root,
            self.monotonic_ns(),
        );
        let due = requested_redraw
            || HostSessionDriver::should_present(wake.demand(), self.monotonic_ns());
        assert!(
            due,
            "interactive turn must request an immediate redraw (requested={requested_redraw}, wake={:?})",
            wake.demand()
        );
        let _ = self.ui.tree.admit_anim_frame_requests(self.ui.root);
        let input = Self::frame_input(self.ui.root, self.viewport, 0.0);
        let result = self
            .ui
            .step_with_app_at(
                SurfaceId::ROOT,
                input,
                self.now,
                &mut self.text,
                &mut self.app,
            )
            .expect("present immediate frame");
        result.repainted()
    }

    /// Split-frame click (P2-12): presents `Move` and `Down` frames first so their own visual
    /// invalidations are settled, then dispatches `PointerUp` ALONE and verifies `PointerUp`
    /// independently triggers immediate presentation on Frame 0!
    fn click_split_frame(&mut self, node: NodeId) -> bool {
        let pt = self.node_center(node);
        let move_req = self.dispatch_live(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, pt));
        if move_req {
            let _ = self.present_immediate_turn(true);
        }
        let down_req =
            self.dispatch_live(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt));
        if down_req {
            let _ = self.present_immediate_turn(true);
        }
        let up_req =
            self.dispatch_live(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt));
        self.present_immediate_turn(up_req)
    }

    fn click_single_turn(&mut self, node: NodeId) -> bool {
        self.click_split_frame(node)
    }

    fn drain_animations(&mut self, max_frames: usize, require_parked: bool) {
        for _ in 0..max_frames {
            let now_ns = self.monotonic_ns();
            let wake = HostSessionDriver::wake_demand(
                &self.ui.tree,
                &self.ui.controls,
                self.ui.root,
                now_ns,
            );
            match wake.demand() {
                WakeDemand::Parked => return,
                WakeDemand::ContinuousFrame => {
                    let _ = self.ui.tree.admit_anim_frame_requests(self.ui.root);
                    self.now += Duration::from_millis(16);
                    let input = Self::frame_input(self.ui.root, self.viewport, 0.016);
                    let _ = self
                        .ui
                        .step_with_app_at(
                            SurfaceId::ROOT,
                            input,
                            self.now,
                            &mut self.text,
                            &mut self.app,
                        )
                        .expect("advance continuous animation frame");
                }
                WakeDemand::OneShotDeadline { deadline_ns } => {
                    if !require_parked && deadline_ns > now_ns {
                        return;
                    }
                    let _ = self.ui.tree.admit_anim_frame_requests(self.ui.root);
                    let delta_ns = deadline_ns.saturating_sub(now_ns);
                    let step = Duration::from_nanos(delta_ns.max(1));
                    self.now += step;
                    let input = Self::frame_input(self.ui.root, self.viewport, step.as_secs_f32());
                    let _ = self
                        .ui
                        .step_with_app_at(
                            SurfaceId::ROOT,
                            input,
                            self.now,
                            &mut self.text,
                            &mut self.app,
                        )
                        .expect("advance deadline frame");
                }
            }
        }
        let wake = HostSessionDriver::wake_demand(
            &self.ui.tree,
            &self.ui.controls,
            self.ui.root,
            self.monotonic_ns(),
        );
        if require_parked {
            assert_eq!(
                wake.demand(),
                WakeDemand::Parked,
                "surface failed to settle to WakeDemand::Parked within {max_frames} frames: wake={wake:?}, dirty_vis={}, anim={}, raf={}, layers={}",
                self.ui.tree.has_dirty_visuals(),
                self.ui.tree.has_active_animations(),
                self.ui.tree.has_anim_frame_request(),
                self.ui.tree.surface_layers(self.ui.root).count(),
            );
        } else {
            assert_ne!(
                wake.demand(),
                WakeDemand::ContinuousFrame,
                "surface animations failed to settle within {max_frames} frames"
            );
        }
    }

    fn state_val(&self, name: &str) -> Option<UiValue> {
        let path = self
            .app
            .mount
            .live_nodes()
            .find_map(|node| self.app.mount.state_path(Some(node), name))?;
        self.ui.store.get(path).cloned()
    }
}

#[test]
fn single_turn_live_presentation_updates_all_interactive_controls_on_frame_zero() {
    let source = r#"@fret(1)
import {
    AppTokens,
    Button,
    Checkbox,
    Combobox,
    Dialog,
    Menu,
    NumberField,
    SegmentedControl,
    Select,
    Switch,
    Tabs,
    dark,
} from "@fret_ui/app"

export component Scene() {
    state quality: RowKey? = 2u64
    state quality_open: Bool? = false
    state combo_val: RowKey? = 1u64
    state combo_open: Bool? = false
    state menu_open: Bool? = false
    state menu_picked: RowKey? = null
    state samples: Number? = 8.0
    state auto_save: Bool = false
    state show_grid: Bool? = false
    state active_tab: RowKey? = 1u64
    state view_mode: RowKey? = 1u64
    state dialog_open: Bool = false

    col(w: 960px, h: 720px, pad: 16dp, gap: 12dp, bg: $AppTokens.surface.base) @theme(apply: dark) {
        row(w: 100%, gap: 12dp) {
            Select(
                label: "Quality",
                value <=> quality,
                open <=> quality_open,
                options: [
                    { id: 1u64, label: "Draft" },
                    { id: 2u64, label: "Balanced" },
                    { id: 3u64, label: "High" },
                ],
                w: 220dp,
            )
            Combobox(
                label: "Preset",
                value <=> combo_val,
                open <=> combo_open,
                items: [
                    { id: 1u64, label: "Studio" },
                    { id: 2u64, label: "Cinema" },
                ],
                w: 220dp,
            )
            Menu(
                trigger_label: "Actions",
                open <=> menu_open,
                items: [
                    { id: 1u64, label: "Duplicate" },
                    { id: 2u64, label: "Reset" },
                ],
            ) {
                on select(key) => set menu_picked = key
            }
            NumberField(
                label: "Samples",
                value <=> samples,
                min: 1,
                max: 64,
                step: 1,
                w: 180dp,
            )
        }
        row(w: 100%, gap: 16dp, align_y: .center) {
            Switch(label: "Auto-save", checked <=> auto_save)
            Checkbox(label: "Show grid", checked <=> show_grid)
            Button(label: "Open export") {
                on activate => set dialog_open = true
            }
        }
        Tabs(
            label: "Sections",
            selected <=> active_tab,
            items: [
                { id: 1u64, label: "Overview", content: "Overview body" },
                { id: 2u64, label: "History", content: "History body" },
            ],
        )
        SegmentedControl(
            label: "Density",
            selected <=> view_mode,
            items: [
                { id: 1u64, label: "Compact" },
                { id: 2u64, label: "Cozy" },
            ],
        )
        Dialog(
            title: "Export Preview",
            open <=> dialog_open,
            show_cancel: true,
        ) {
            fill body {
                text("Ready to export.")
            }
        }
    }
}
"#;

    let mut host = LiveTurnHarness::mount(source, [960.0, 720.0]);

    // 1. Select (with 100ms PopupMotionSkin exit animation): Quality "Balanced" -> "High" on Frame 0!
    let select_trigger = host.find_role_label(SemanticsRole::ComboBox, "Quality");
    let select_value = host.find_key_under(select_trigger, "select_value");
    assert_eq!(
        host.ui
            .tree
            .text_content(select_value)
            .map(|t| t.as_str().to_owned()),
        Some("Balanced".to_owned())
    );
    assert!(host.click_single_turn(select_trigger));
    host.drain_animations(25, true);
    let high_option = host.find_role_label(SemanticsRole::Option, "High");
    assert!(host.click_single_turn(high_option));
    // ZERO ms artificial delay: trigger label MUST already be "High"!
    assert_eq!(
        host.ui
            .tree
            .text_content(select_value)
            .map(|t| t.as_str().to_owned()),
        Some("High".to_owned()),
        "Select value_label must update to High immediately on Frame 0 (0ms) without waiting for popup exit"
    );
    assert_eq!(host.state_val("quality"), Some(UiValue::U64(3)));
    host.drain_animations(25, true);
    assert_eq!(
        host.ui.tree.surface_layers(host.ui.root).count(),
        0,
        "Select popup must retire completely after exit animation"
    );

    // 2. Combobox: "Studio" -> "Cinema" immediately on Frame 0!
    let combo_trigger = host.find_role_label(SemanticsRole::ComboBox, "Preset");
    let combo_value = host
        .ui
        .tree
        .children(combo_trigger)
        .iter()
        .copied()
        .find(|&n| host.app.mount.part(n) == Some("value_label"))
        .expect("missing Combobox value_label");
    assert!(host.click_single_turn(combo_trigger));
    host.drain_animations(25, false);
    let cinema = host.find_role_label(SemanticsRole::Option, "Cinema");
    assert!(host.click_single_turn(cinema));
    assert_eq!(host.state_val("combo_val"), Some(UiValue::U64(2)));
    assert_eq!(
        host.ui
            .tree
            .text_content(combo_value)
            .map(|t| t.as_str().to_owned()),
        Some("Cinema".to_owned()),
        "Combobox trigger value_label must reflect Cinema immediately on Frame 0"
    );
    host.drain_animations(25, false);

    // 3. Menu: open & pick "Duplicate" on single turn.
    let menu_trigger = host.find_role_label(SemanticsRole::Button, "Actions");
    assert!(host.click_single_turn(menu_trigger));
    host.drain_animations(25, true);
    let dup = host.find_role_label(SemanticsRole::MenuItem, "Duplicate");
    assert!(host.click_single_turn(dup));
    assert_eq!(host.state_val("menu_picked"), Some(UiValue::U64(1)));
    host.drain_animations(25, true);
    assert_eq!(host.ui.tree.surface_layers(host.ui.root).count(), 0);

    // 4. NumberField: step increase & decrease immediately on Frame 0.
    let inc = host.find_key_under(host.ui.root, "number_increase");
    let dec = host.find_key_under(host.ui.root, "number_decrease");
    assert!(host.click_single_turn(inc));
    assert_eq!(host.state_val("samples"), Some(UiValue::F64(9.0)));
    assert!(host.click_single_turn(dec));
    assert_eq!(host.state_val("samples"), Some(UiValue::F64(8.0)));

    // 5. Switch: toggles immediately on Frame 0.
    let sw = host.find_role_label(SemanticsRole::Switch, "Auto-save");
    assert!(host.click_single_turn(sw));
    assert!(host.ui.tree.pseudo_state(sw).contains(PseudoState::CHECKED));
    assert_eq!(host.state_val("auto_save"), Some(UiValue::Bool(true)));

    // 6. Checkbox: toggles immediately on Frame 0.
    let cb = host.find_role_label(SemanticsRole::CheckBox, "Show grid");
    assert!(host.click_single_turn(cb));
    assert!(host.ui.tree.pseudo_state(cb).contains(PseudoState::CHECKED));
    assert_eq!(host.state_val("show_grid"), Some(UiValue::Bool(true)));

    // 7. Tabs: selects "History" immediately on Frame 0.
    let history_tab = host.find_role_label(SemanticsRole::Tab, "History");
    assert!(host.click_single_turn(history_tab));
    assert!(
        host.ui
            .tree
            .pseudo_state(history_tab)
            .contains(PseudoState::SELECTED)
    );
    assert_eq!(host.state_val("active_tab"), Some(UiValue::U64(2)));

    // 8. SegmentedControl: selects "Cozy" immediately on Frame 0.
    let cozy = host.find_role_label(SemanticsRole::RadioButton, "Cozy");
    assert!(host.click_single_turn(cozy));
    assert!(
        host.ui
            .tree
            .pseudo_state(cozy)
            .contains(PseudoState::CHECKED)
    );
    assert_eq!(host.state_val("view_mode"), Some(UiValue::U64(2)));

    // 9. Dialog: opens immediately on Frame 0 and closes via Cancel immediately on Frame 0.
    let open_btn = host.find_role_label(SemanticsRole::Button, "Open export");
    assert!(host.click_single_turn(open_btn));
    assert_eq!(host.state_val("dialog_open"), Some(UiValue::Bool(true)));
    assert!(
        host.ui.tree.surface_layers(host.ui.root).count() >= 1,
        "Dialog layer must be open immediately on Frame 0"
    );
    host.drain_animations(25, true);
    let cancel_btn = host.find_role_label(SemanticsRole::Button, "Cancel");
    assert!(host.click_single_turn(cancel_btn));
    assert_eq!(host.state_val("dialog_open"), Some(UiValue::Bool(false)));
    host.drain_animations(25, true);
    assert_eq!(host.ui.tree.surface_layers(host.ui.root).count(), 0);

    // 10. Negative control (P2-11): a no-op event on empty background (no visual invalidation,
    //     no cursor change) must NOT trigger a spurious PlatformEffect::RequestRedraw or due wake!
    let _ = host.dispatch_live(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [4.0, 4.0]));
    host.drain_animations(5, true);
    let spurious =
        host.dispatch_live(PointerPhase::Move([0.0; 2]).at(PointerId::Mouse, [4.0, 4.0]));
    let wake = HostSessionDriver::wake_demand(
        &host.ui.tree,
        &host.ui.controls,
        host.ui.root,
        host.monotonic_ns(),
    );
    assert!(
        !spurious && !HostSessionDriver::should_present(wake.demand(), host.monotonic_ns()),
        "stationary no-op event with zero visual invalidation must not trigger spurious immediate redraw (spurious={spurious}, wake={:?})",
        wake.demand()
    );
}

#[test]
fn inline_single_and_multi_combobox_update_immediately_on_single_turn_and_park() {
    let source = r#"
@fret(1)
import { AppTokens, dark } from "@fret_ui/app"

component InlineSingleCombo(inout? value: String?) wraps headless::Combobox {
    col(key: "single_combo", w: 260px, value <=>? value) {
        row(key: "single_anchor", w: 260px, h: 32px) @wire(headless::Combobox::Anchor) {
            text_input(key: "single_input", w: 1fr, h: 32px) @wire(headless::Combobox::Input)
            frame(key: "single_trigger", w: 24px, h: 24px, hit: .opaque, bg: #333333) @wire(headless::Combobox::Trigger)
        }
        col(key: "single_content", w: 260px, bg: #222222) @wire(headless::Combobox::Content) {
            row(key: "s_alpha", item_key: "alpha", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("Alpha") @wire(headless::Combobox::OptionLabel)
            }
            row(key: "s_beta", item_key: "beta", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("Beta") @wire(headless::Combobox::OptionLabel)
            }
        }
    }
}

component InlineMultiCombo(inout value: List<String> = state([])) wraps headless::Combobox {
    col(key: "multi_combo", w: 260px, multiple: true, value <=>? value) {
        row(key: "multi_anchor", w: 260px, h: 32px) @wire(headless::Combobox::Anchor) {
            for item in value key item {
                row(key: item, item_key: item, w: 60px, h: 24px, bg: #444444) @wire(headless::Combobox::Chip) {
                    text(item)
                }
            }
            text_input(key: "multi_input", w: 1fr, h: 28px) @wire(headless::Combobox::Input)
            frame(key: "multi_trigger", w: 24px, h: 24px, hit: .opaque, bg: #333333) @wire(headless::Combobox::Trigger)
        }
        col(key: "multi_content", w: 260px, bg: #222222) @wire(headless::Combobox::Content) {
            row(key: "m_one", item_key: "one", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("One") @wire(headless::Combobox::OptionLabel)
            }
            row(key: "m_two", item_key: "two", w: 100%, h: 28px, hit: .opaque) @wire(headless::Combobox::Option) {
                text("Two") @wire(headless::Combobox::OptionLabel)
            }
        }
    }
}

export component Scene() {
    state single_val: String? = "alpha"
    state multi_val: List<String> = ["one"]
    col(w: 100vw, h: 100vh, pad: 16px, gap: 16px, bg: #111111) @theme(apply: [dark]) {
        InlineSingleCombo(value <=> single_val)
        InlineMultiCombo(value <=> multi_val)
    }
}
"#;
    let mut host = LiveTurnHarness::mount(source, [640.0, 480.0]);
    let s_combo = host.find_key_under(host.ui.root, "single_combo");
    let s_id = host.ui.controls.control(s_combo).unwrap();
    let s_trig = host.find_key_under(host.ui.root, "single_trigger");
    let s_beta = host.find_key_under(host.ui.root, "s_beta");

    // 1. Single-select inline Combobox: open -> select Beta -> immediate Frame 0 editor update + clear query + parked!
    assert!(host.click_split_frame(s_trig));
    assert!(host.click_split_frame(s_beta));
    assert_eq!(host.state_val("single_val"), Some(UiValue::from("beta")));
    assert_eq!(
        host.ui
            .controls
            .collection(s_id)
            .unwrap()
            .inline_input_value(),
        "Beta",
        "inline single-select Combobox must update inline_input_value immediately on Frame 0"
    );
    assert_eq!(
        host.ui.controls.collection(s_id).unwrap().filter_query(),
        ""
    );
    // While inline `text_input` holds focus, its caret blink timer is a legitimate future OneShotDeadline
    // with zero dirty visuals, zero animations, and zero open layers; blurring must reach Parked.
    assert_eq!(host.ui.tree.surface_layers(host.ui.root).count(), 0);
    assert!(!host.ui.tree.has_dirty_surface_visuals(host.ui.root));
    assert!(!host.ui.tree.has_active_animations());
    let focused_wake = HostSessionDriver::wake_demand(
        &host.ui.tree,
        &host.ui.controls,
        host.ui.root,
        host.monotonic_ns(),
    );
    assert!(
        matches!(
            focused_wake.demand(),
            WakeDemand::Parked | WakeDemand::OneShotDeadline { .. }
        ) && !HostSessionDriver::should_present(focused_wake.demand(), host.monotonic_ns()),
        "settled focused inline Combobox must only carry Parked or a future caret deadline, got {:?}",
        focused_wake.demand()
    );
    host.ui
        .tree
        .clear_focus_for_seat(fret_core::SeatId::PRIMARY);
    host.drain_animations(10, true);

    // 2. Multi-select inline Combobox: open -> select Two -> chip appears immediately on Frame 0 + query cleared!
    let m_combo = host.find_key_under(host.ui.root, "multi_combo");
    let m_id = host.ui.controls.control(m_combo).unwrap();
    let m_trig = host.find_key_under(host.ui.root, "multi_trigger");
    let m_two = host.find_key_under(host.ui.root, "m_two");
    assert!(host.click_split_frame(m_trig));
    assert!(host.click_split_frame(m_two));
    assert_eq!(
        host.state_val("multi_val"),
        Some(UiValue::List(std::sync::Arc::from([
            UiValue::from("one"),
            UiValue::from("two"),
        ])))
    );
    assert_eq!(
        host.ui.controls.collection(m_id).unwrap().filter_query(),
        ""
    );
    assert!(
        host.ui.tree.find_by_key(host.ui.root, "two").is_some(),
        "multi-select inline Combobox must mount new chip immediately on Frame 0"
    );
}
