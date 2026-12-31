use super::{
    common::{center, click_events, key_down},
    fixture::find_by_key,
    menu_trigger_activation::collect_files,
};
use allocation_counter::measure;
use fret_base::{BaseRuntime, RowKey, TreeRow, UiSurfaceRuntime};
use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId, PointerButton, PointerId,
    PseudoState, SeatId, UiAction, UiTree, WakeDemand,
    input::PointerPhase,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiBlueprint,
    frame::SurfaceFrame,
    patch::{EnvironmentScope, MountOptions},
    runtime::MountedBundle,
};
use std::{path::Path, time::Duration};

const APP_MANIFEST: &str = r#"
[package]
name = "studio_compounds"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/studio" = { path = "../registries/fret-ui-studio" }
"@fret_ui/app" = { path = "../registries/fret-ui-app" }
"@fret_ui/icons" = { path = "../registries/fret-ui-icons" }
"#;

fn studio_blueprint(source: &str) -> UiBlueprint {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![
        ("test/fret.toml".into(), APP_MANIFEST.as_bytes().to_vec()),
        ("test/src/main.fret".into(), source.as_bytes().to_vec()),
    ];
    for package in [
        "registries/fret-ui-studio",
        "registries/fret-ui-app",
        "registries/fret-ui-icons",
    ] {
        collect_files(&workspace, package, &mut files);
    }
    files[2..].sort_unstable_by(|left, right| left.0.cmp(&right.0));
    UiBlueprint::from_package_files("test", files).unwrap()
}

struct Workbench {
    base: BaseRuntime,
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    actions: Vec<UiAction>,
    viewport: [f32; 2],
    frame: u64,
    now_ns: u64,
}

impl Workbench {
    fn new(source: &str) -> Self {
        Self::with_options(source, [640.0, 480.0], DataStore::new())
    }

    fn with_options(source: &str, viewport: [f32; 2], store: DataStore) -> Self {
        let mut base = BaseRuntime::default();
        let mut tree = UiTree::new();
        let mut store = store;
        tree.set_reduced_motion(true);
        let env = SurfaceEnvironment::new(ViewportMetrics::new(viewport), 1.0, 1.0);
        let mount = base
            .mount(
                &mut tree,
                &mut store,
                studio_blueprint(source),
                "Main",
                MountOptions::default()
                    .with(|options| options.environment = EnvironmentScope::Initial(env)),
            )
            .unwrap();
        let mut scene = Self {
            base,
            tree,
            store,
            mount,
            actions: Vec::new(),
            viewport,
            frame: 0,
            now_ns: 0,
        };
        scene.flush();
        scene
    }

    fn flush(&mut self) {
        for _ in 0..3 {
            let batch = UiSurfaceRuntime::new(
                SurfaceFrame {
                    tree: &mut self.tree,
                    store: &mut self.store,
                    text: &mut Default::default(),
                    paint_cache: &mut Default::default(),
                    draw_list: &mut Default::default(),
                },
                &mut self.base,
            )
            .publish([&mut self.mount], |_, _, _, _| {})
            .unwrap();
            self.actions.extend(batch.into_actions());
            self.tree
                .layout(LayoutPass::new(ViewportMetrics::new(self.viewport)));
            self.base.sync_layout(&mut self.tree);
        }
    }

    fn node(&self, key: &str) -> NodeId {
        find_by_key(&self.tree, &self.store, &self.mount, self.mount.root(), key)
            .unwrap_or_else(|| panic!("missing node `{key}`"))
    }

    fn dispatch(&mut self, event: InputEvent) {
        self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            event,
            Default::default(),
        );
        self.flush();
    }

    fn advance(&mut self, elapsed: Duration) {
        self.tree.admit_anim_frame_requests(self.mount.root());
        self.frame += 1;
        self.now_ns = self.now_ns.saturating_add(elapsed.as_nanos() as u64);
        self.tree.sample_frame_time(self.now_ns);
        let _ = self.tree.tick_animations(elapsed.as_secs_f32());
        let _ = self.tree.advance_keymap_clock(elapsed);
        self.base
            .advance(&mut self.tree, &mut self.store, self.frame, elapsed);
        self.flush();
    }

    fn wake_demand(&self) -> WakeDemand {
        self.tree
            .surface_wake_demand(self.mount.root(), self.now_ns)
            .demand
    }

    fn click(&mut self, target: NodeId) {
        for event in click_events(center(&self.tree, target)) {
            self.dispatch(event);
        }
    }

    fn right_click(&mut self, point: [f32; 2]) {
        self.dispatch(PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, point));
        self.dispatch(PointerPhase::Down(PointerButton::Secondary).at(PointerId::Mouse, point));
        self.dispatch(PointerPhase::Up(PointerButton::Secondary).at(PointerId::Mouse, point));
    }

    fn action_names(&mut self) -> Vec<String> {
        std::mem::take(&mut self.actions)
            .into_iter()
            .filter_map(|action| match action {
                UiAction::Trigger { action, .. } => self
                    .store
                    .action_interner()
                    .resolve(action)
                    .map(str::to_string),
                _ => None,
            })
            .collect()
    }

    fn key(&mut self, key: KeyCode) {
        self.dispatch(key_down(key.clone()));
        self.dispatch(InputEvent::KeyUp {
            stroke: KeyStroke::logical(key, Modifiers::default()),
        });
    }
    fn focus(&mut self, key: &str) {
        assert!(
            self.tree.set_focus_in(self.mount.root(), self.node(key)),
            "{key}"
        );
    }
    fn open(&self, key: &str) -> bool {
        self.tree
            .pseudo_state(self.node(key))
            .contains(PseudoState::OPEN)
    }
    fn parked(&mut self) {
        for _ in 0..4 {
            self.advance(Duration::from_millis(250));
        }
        let timers = self
            .base
            .surface_timer_wake_demand(&self.tree, self.mount.root(), self.now_ns)
            .demand;
        assert_eq!(self.wake_demand().combine(timers), WakeDemand::Parked);
    }
}

#[test]
fn inspector_swap_sibling_tools_nested_collapse_and_focus_recovery() {
    let mut ui = Workbench::new(
        r#"@fret(1)
import "@fret_ui/studio" as s
action toggled(Bool)
export component Main() {
 state alt: Bool = false
 state shown: Bool = true
 col(w: 420px, h: 420px) {
 s::InspectorSectionRoot(key: "outer", expanded: shown, reveal_duration: 0ms) {
 on toggle(next) => { set shown = next
 emit toggled(next) }
 fill trigger { s::InspectorSectionTrigger(as_child: true) {
 if alt { frame(key: "alternate", w: 120px, h: 30px, focusable: true, hit: .opaque) {} }
 else { frame(key: "original", w: 120px, h: 30px, focusable: true, hit: .opaque) {} }
 } }
 fill tools { s::InspectorSectionTools() { s::IconButton(key: "swap", label: "Swap") { on activate => set alt = !alt } } }
 fill { s::InspectorSectionContent() {
 s::InspectorSectionRoot(key: "nested", reveal_duration: 0ms) {
 fill trigger { s::InspectorSectionTrigger(key: "inner_trigger") }
 fill { s::InspectorSectionContent() {text("Nested")} }
 }
 } }
 }
 }
}"#,
    );
    assert!(ui.open("original"));
    ui.click(ui.node("swap"));
    assert!(ui.open("alternate"));
    assert!(ui.action_names().is_empty());
    ui.focus("inner_trigger");
    ui.key(KeyCode::Enter);
    assert!(ui.open("alternate") && !ui.open("inner_trigger"));
    ui.click(ui.node("alternate"));
    assert_eq!(ui.tree.focused(), Some(ui.node("alternate")));
    for key in [KeyCode::Space, KeyCode::Enter, KeyCode::Space] {
        ui.key(key);
    }
    assert!(ui.open("alternate"));
    assert_eq!(ui.action_names(), ["toggled"; 4]);
    ui.parked();
}

#[test]
fn controlled_inspector_veto_preserves_visible_content() {
    let mut ui = Workbench::new(
        r#"@fret(1)
import "@fret_ui/studio" as s
action request(Bool)
export component Main() {
 s::InspectorSectionRoot(expanded: true, w: 300px) {
 on toggle(next) => emit request(next)
 fill trigger { s::InspectorSectionTrigger(key: "toggle") }
 fill { s::InspectorSectionContent() { text("Retained") } }
 }
}"#,
    );
    ui.focus("toggle");
    ui.key(KeyCode::Enter);
    assert!(ui.open("toggle"));
    assert_eq!(ui.action_names(), ["request"]);
    ui.parked();
}

#[test]
fn wide_toolbar_has_one_roving_owner_and_one_activation_and_allocates_zero_when_warm() {
    let mut ui = Workbench::new(
        r#"@fret(1)
import "@fret_ui/studio" as s
action run(RowKey)
export component Main() {
 col(w: 600px, h: 160px) {
 s::ToolStripRoot() {
 s::ToolStripItem(item: {id: 1u64, label: "Move", shortcut: "M", checked: null}) {
 row(w: .fit) {
 for i in [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20] key i { frame(w: 1px, h: 1px, hit: .none) {} }
 tooltip() {
 row(display: .contents) @wire(headless::Tooltip::Trigger) as part trigger { s::IconButton(label: "Move", key: "move") { on activate => emit run(1u64) } }
 text("Move") @wire(headless::Tooltip::Content) as part content
 }
 }
 }
 s::ToolStripItem(item: {id: 2u64, label: "Scale", shortcut: "S", checked: null}) { on activate(key) => emit run(key) }
 }
 s::IconButton(key: "after", label: "After")
 }
}"#,
    );
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("move")));
    ui.key(KeyCode::Arrow(NavDirection::Right));
    assert_ne!(ui.tree.focused(), Some(ui.node("move")));
    ui.key(KeyCode::Enter);
    assert_eq!(ui.action_names(), ["run"]);
    ui.key(KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(ui.node("after")));
    ui.parked();
    let info = measure(|| {
        for i in 20..52 {
            ui.base
                .advance(&mut ui.tree, &mut ui.store, i, Duration::from_millis(8));
            ui.base.sync_layout(&mut ui.tree);
        }
    });
    assert_eq!(info.bytes_total, 0);
    ui.parked();
}

#[test]
fn menu_bar_and_context_pointer_keyboard_checks_radio_submenu_and_return() {
    let mut ui = Workbench::new(
        r#"@fret(1)
import "@fret_ui/studio" as s
action checked(Bool)
action picked(RowKey)
action nested(RowKey)
export component Main() {
 col(w: 600px, h: 400px) {
 s::MenuBarRoot() {
 s::MenuBarMenu() {
 s::MenuBarTrigger(key: "file", item_key: 1u64, label: "File")
 s::MenuBarContent(key: "file_panel") { s::MenuBarItem(item_key: 2u64, label: "Save", key: "save") { on select(k) => emit picked(k) } }
 }
 }
 s::ContextMenuPopupRoot() {
 fill target { s::ContextMenuTarget(key: "target", label: "Canvas", w: 180px, h: 64px) {text("Canvas")} }
 fill { s::ContextMenuPopupContent(key: "popup") {
 s::ContextMenuCheck(item_key: 3u64, label: "Grid", checked: false, key: "grid", close_on_select: false) {on check(r) => emit checked(r.checked)}
 s::ContextMenuRadio(item_key: 4u64, label: "A", key: "a", group: "view", default_checked: true, close_on_select: false)
 s::ContextMenuRadio(item_key: 5u64, label: "B", key: "b", group: "view", close_on_select: false)
 s::ContextMenuSubmenu(item_key: 6u64, label: "More") { on select(k) => emit nested(k)
 s::ContextMenuAction(key: "export", item_key: 7u64, label: "Export") {on select(k) => emit picked(k)} }
 } }
 }
 }
}"#,
    );
    ui.click(ui.node("file"));
    assert!(ui.tree.layer_surface(ui.node("file_panel")).is_some());
    ui.click(ui.node("save"));
    assert_eq!(ui.action_names(), ["picked"]);
    ui.right_click(center(&ui.tree, ui.node("target")));
    assert!(ui.tree.layer_surface(ui.node("popup")).is_some());
    ui.click(ui.node("grid"));
    assert_eq!(ui.action_names(), ["checked"]);
    ui.click(ui.node("b"));
    for (key, winner) in [("a", false), ("b", true)] {
        assert_eq!(
            ui.tree
                .pseudo_state(ui.node(key))
                .contains(PseudoState::CHECKED),
            winner
        );
    }
    ui.focus("b");
    ui.key(KeyCode::Arrow(NavDirection::Down));
    ui.key(KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.focused(), Some(ui.node("export")));
    ui.key(KeyCode::Enter);
    let mut picked = ui.action_names();
    picked.sort();
    assert_eq!(picked, ["nested", "picked"]);
    for (code, shift) in [(KeyCode::ContextMenu, false), (KeyCode::Function(10), true)] {
        ui.focus("target");
        ui.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke::logical(
                code,
                Modifiers {
                    shift,
                    ..Default::default()
                },
            ),
            repeat: false,
        });
        assert!(ui.tree.layer_surface(ui.node("popup")).is_some());
        ui.key(KeyCode::Escape);
        assert_eq!(ui.tree.focused(), Some(ui.node("target")));
    }
    ui.parked();
}

#[test]
fn dock_dirty_veto_then_accept_reflows_without_stealing_nested_tabs() {
    let mut store = DataStore::new();
    let path = store.path("show");
    assert!(store.set(path, true.into()));
    let mut ui = Workbench::with_options(
        r#"@fret(1)
import "@fret_ui/studio" as s
extern show: Bool
action request(String) = "dock.request"
export component Main() {

 tabs(default_value: "outer", w: 600px, h: 420px) {
 col(w: 1fr,h: 1fr) {
 row(item_key: "outer", key: "outside") @wire(headless::Tabs::Tab) as part tab { text("Scene") }
 col(item_key: "outer", w: 1fr, h: 360px) @wire(headless::Tabs::Panel) as part panel {
 s::DockTabBarRoot(key: "dock", default_active: "a", w: 580px, h: 300px) {
 on close(k) => emit request(k)
 fill strip { s::DockTabBarStrip() {
 s::DockTabBarTab(value: "a", label: "A", key: "a")
 if show {s::DockTabBarTab(key: "b", value: "b", label: "B", dirty: true, closable: true) { fill close { s::DockTabBarClose(value: "b", label: "B", key: "close_b") } }}
 s::DockTabBarTab(value: "c", label: "C", key: "c")
 } }
 fill { s::DockTabBarPanel(value: "a") {
 tabs(default_value: "nested") { row(item_key: "nested", key: "inside") @wire(headless::Tabs::Tab) as part tab {text("Inner")} }
 }
 if show {s::DockTabBarPanel(value: "b") {text("B")}}
 s::DockTabBarPanel(value: "c") {text("C")}
 }
 }
 }
 }
 }
}"#,
        [640.0, 480.0],
        store,
    );
    let x = |scene: &Workbench| scene.tree.visual_bounds(scene.node("c")).unwrap().x;
    let initial = x(&ui);
    for accepted in [false, true] {
        let tab = ui.node("b");
        ui.dispatch(PointerPhase::Move([1.0, 0.0]).at(PointerId::Mouse, center(&ui.tree, tab)));
        let close = ui.node("close_b");
        let pt = center(&ui.tree, close);
        assert_eq!(
            ui.tree.hit_test(ui.mount.root(), pt),
            Some(close),
            "{pt:?} {:?}",
            ui.tree.visual_bounds(close)
        );
        assert_eq!(
            ui.base.part_owner(close).unwrap().control,
            ui.base.control(ui.node("dock")).unwrap()
        );
        ui.click(close);
        assert_eq!(ui.action_names(), ["dock.request"]);
        if accepted {
            assert!(ui.store.set(path, false.into()));
            ui.flush();
        }
        ui.parked();
        assert_eq!(x(&ui) < initial, accepted);
        for key in ["outside", "a", "inside"] {
            assert!(
                ui.tree
                    .pseudo_state(ui.node(key))
                    .contains(PseudoState::SELECTED),
                "{key}"
            );
        }
    }
}

#[test]
fn virtual_custom_columns_keep_one_pool_owner_for_expand_delete_rename_and_drop() {
    let mut ui = Workbench::new(
        r#"@fret(1)
import "@fret_ui/studio" as s
action expanded(Bool) = "tree.expanded"
action deleted()
action renamed()
action dropped()
export component CustomRow() wraps headless::TreeView::Item {
 state row_key: String = ""
 state label: String = ""
 state variable_row_height: Bool = false
 s::TreeOutlinerViewport(row_key: row_key, label: label, variable_row_height: variable_row_height) {
 fill accessories { s::TreeOutlinerColumns() { text("Mesh") }
 s::TreeOutlinerAccessories() { text("Visible") } }
 }
}
export component Main() {
 s::TreeOutlinerRoot(w: 440px, row_template: "CustomRow", drag_kind: 7, variable_row_height: true) {
 on expand(_, next) => emit expanded(next)
 on delete(_) => emit deleted()
 on rename(_, _) => emit renamed()
 on drop(_, _, _) => emit dropped()
 }
}"#,
    );
    let root = ui.node("outline");
    let control = ui.base.control(root).unwrap();
    let mut child = TreeRow::new_typed(2u64, "Child");
    child.parent = Some(RowKey::Uint(1));
    ui.base
        .set_tree_view_rows_by_key(
            &mut ui.tree,
            &mut ui.store,
            control,
            [
                TreeRow::new_typed(1u64, "Branch"),
                child,
                TreeRow::new_typed(3u64, "Peer"),
            ],
        )
        .unwrap();
    ui.flush();
    let view = ui.base.tree_view(control).unwrap();
    let row = view.row_node_by_key(&RowKey::Uint(1)).unwrap();
    let (_, mount) = view.row_slots().find(|(_, m)| m.is_live_node(row)).unwrap();
    for name in [
        "item",
        "trigger",
        "input",
        "indent",
        "studio_tree_outliner_columns",
        "studio_tree_outliner_accessories",
    ] {
        assert_eq!(
            mount
                .live_nodes()
                .filter(|&n| mount
                    .wire_attachment(n)
                    .and_then(|w| fret_base::CONTROL_TAGS
                        .iter()
                        .find(|s| s.tag == "tree_view")
                        .unwrap()
                        .wire_role(w))
                    .or_else(|| mount.part(n))
                    == Some(name))
                .count(),
            1,
            "{name}"
        );
    }
    assert!(ui.tree.set_focus_in(ui.mount.root(), root));
    let expand = fret_core::semantics::SemanticActionRequest::new(
        &ui.tree,
        row,
        fret_core::semantics::SemanticsActions::EXPAND,
        None,
    );
    assert!(
        ui.base
            .dispatch_semantic(
                &mut ui.tree,
                &mut ui.store,
                ui.mount.root(),
                SeatId::PRIMARY,
                expand
            )
            .is_some()
    );
    ui.flush();
    assert!(
        ui.base
            .tree_view(control)
            .unwrap()
            .row_node_by_key(&RowKey::Uint(2))
            .is_some()
    );
    assert!(ui.actions.iter().any(|a| matches!(
        a,
        UiAction::Trigger {
            payload: Some(fret_data::UiValue::Bool(true)),
            ..
        }
    )));
    assert_eq!(ui.action_names(), ["tree.expanded"]);
    for (action, expected) in [
        (fret_core::semantics::SemanticsActions::COLLAPSE, false),
        (fret_core::semantics::SemanticsActions::EXPAND, true),
    ] {
        let req = fret_core::semantics::SemanticActionRequest::new(&ui.tree, row, action, None);
        assert!(
            ui.base
                .dispatch_semantic(
                    &mut ui.tree,
                    &mut ui.store,
                    ui.mount.root(),
                    SeatId::PRIMARY,
                    req
                )
                .is_some()
        );
        ui.flush();
        assert!(ui.actions.iter().any(|a|matches!(a,UiAction::Trigger{payload:Some(fret_data::UiValue::Bool(v)),..} if *v==expected)));
        assert_eq!(ui.action_names(), ["tree.expanded"]);
    }
    ui.click(row);
    ui.key(KeyCode::Delete);
    assert_eq!(ui.action_names(), ["deleted"]);
    ui.key(KeyCode::Function(2));
    ui.dispatch(InputEvent::TextCommit("Renamed".into()));
    ui.key(KeyCode::Enter);
    assert_eq!(ui.action_names(), ["renamed"]);
    ui.dispatch(InputEvent::GamepadButton {
        seat: SeatId::PRIMARY,
        button: KeyCode::GamepadR1,
        pressed: true,
        repeat: false,
    });
    assert_eq!(ui.action_names(), ["dropped"]);
    ui.parked();
}

#[test]
fn overlay_content_and_menu_target_stay_with_their_nearest_owner() {
    let mut ui = Workbench::new(
        r#"@fret(1)
import "@fret_ui/studio" as s
import "@fret_ui/app" as app
export component Main() {
 col(w: 560px, h: 380px) {
 app::DialogRoot(key: "dialog") {
 app::DialogTrigger(key: "open_dialog", label: "Properties")
 app::DialogContent(key: "properties") {
 s::PropertyRowRoot(label: "Gain", reason: "Linked") {
 s::PropertyRowControl(key: "control") { fill control { text("100") } }
 }
 }
 }
 app::DrawerRoot(key: "drawer") {
 app::DrawerTrigger(key: "open_drawer", label: "Inspector")
 app::DrawerContent(key: "inspector") {
 s::InspectorSectionRoot(key: "section", reveal_duration: 0ms) {
 fill trigger {s::InspectorSectionTrigger(key: "section_trigger")}
 fill {s::InspectorSectionContent(key: "section_content") {text("Contents")}}
 }
 }
 }
 s::MenuBarMenu(key: "parent") {
 s::MenuBarTrigger(item_key: 1u64, label: "File", key: "parent_trigger")
 s::MenuBarContent(key: "parent_content") {
 s::ContextMenuPopupRoot(key: "context") {
 fill target { s::ContextMenuTarget(key: "child_trigger") { text("Recent") } }
 fill { s::ContextMenuPopupContent(key: "child_content") {s::ContextMenuAction(item_key: 2u64,label: "Pin")} }
 }
 }
 }
 }
}"#,
    );
    for (owner, node) in [
        ("dialog", "properties"),
        ("drawer", "inspector"),
        ("section", "section_trigger"),
        ("section", "section_content"),
        ("parent", "parent_trigger"),
        ("parent", "parent_content"),
        ("context", "child_trigger"),
        ("context", "child_content"),
    ] {
        assert_eq!(
            ui.base.part_owner(ui.node(node)).unwrap().control,
            ui.base.control(ui.node(owner)).unwrap(),
            "{node}"
        );
    }
    for (open, panel) in [("open_dialog", "properties"), ("open_drawer", "inspector")] {
        ui.click(ui.node(open));
        assert!(ui.tree.layer_surface(ui.node(panel)).is_some());
        if panel == "inspector" {
            assert!(ui.open("section_trigger"));
            ui.click(ui.node("section_trigger"));
            assert!(!ui.open("section_trigger"));
            assert!(ui.tree.layer_surface(ui.node(panel)).is_some());
        }
        ui.key(KeyCode::Escape);
        ui.parked();
        assert!(ui.tree.layer_surface(ui.node(panel)).is_none());
    }
}

#[test]
fn controlled_context_reports_one_open_request_and_one_dismissal() {
    let mut ui = Workbench::new(
        r#"@fret(1)
import "@fret_ui/studio" as s
action opened()
action dismissed()
export component Main() {
 state visible: Bool = false
 s::ContextMenuPopupRoot(open: visible) {
 on open_change(next) => set visible = next
 on open => emit opened()
 on dismiss => emit dismissed()
 fill target { s::ContextMenuTarget(key: "target", w: 140px, h: 42px) { text("Canvas") } }
 fill { s::ContextMenuPopupContent(key: "panel") {
 s::ContextMenuAction(label: "Copy", item_key: 1u64)
 } }
 }
}"#,
    );
    ui.focus("target");
    ui.key(KeyCode::ContextMenu);
    assert!(ui.tree.layer_surface(ui.node("panel")).is_some());
    assert_eq!(ui.action_names(), ["opened"]);
    ui.key(KeyCode::Escape);
    ui.parked();
    assert!(ui.tree.layer_surface(ui.node("panel")).is_none());
    assert_eq!(ui.action_names(), ["dismissed"]);
    assert_eq!(ui.tree.focused(), Some(ui.node("target")));
}

#[test]
fn dock_order_grips_emit_one_move_without_changing_selected_tab() {
    let mut ui = Workbench::new(
        r#"@fret(1)
import "@fret_ui/studio" as s
action moved(RowKey)
action selected()
export component Main() {
 s::DockTabBarRoot(default_active: 1u64, w: 520dp, h: 180dp) {
 on change(_) => emit selected()
 fill strip { s::DockTabBarStrip() {
 s::DockTabBarTab(key: "first", value: 1u64, label: "Scene")
 s::DockTabBarTab(value: 2u64, label: "Material")
 } }
 fill tools { s::DockTabBarTools(reorder_tabs: [{id: 1u64, label: "Scene"}, {id: 2u64, label: "Material"}]) {
 on reorder(request) => emit moved(request.key)
 } }
 }
}"#,
    );
    let mut handles: Vec<_> = ui
        .mount
        .live_nodes()
        .filter(|&id| ui.mount.controller_part(id) == Some("sortable_handle"))
        .collect();
    assert_eq!(handles.len(), 2);
    handles.sort_by_key(|&id| ui.tree.bounds(id).unwrap().x as i32);
    assert!(ui.tree.set_focus_in(ui.mount.root(), handles[0]));
    ui.key(KeyCode::Space);
    ui.key(KeyCode::Arrow(NavDirection::Right));
    ui.key(KeyCode::Space);
    assert_eq!(ui.action_names(), ["moved"]);
    assert!(
        ui.tree
            .pseudo_state(ui.node("first"))
            .contains(PseudoState::SELECTED)
    );
    ui.parked();
}

#[test]
fn tree_view_warm_scroll_source_and_fretb_paint_five_resident_pools_without_allocating() {
    use fret_base::CONTROL_TAGS;
    use fret_data::{frame::SurfaceFrameInput, patch::CompiledModule, runtime::FretBundle};
    let source = r#"@fret(1)
export component PerfRow() wraps headless::TreeView::Item{
 state row_key: RowKey = 0u64
 state label: String = ""
 row(w:240px,h:28px)  as part item {
 frame(w:12px,h:12px) @wire(headless::TreeView::Trigger) as part trigger {}
 frame(w:8px,h:12px) @wire(headless::TreeView::Indent) as part indent {}
 text(label,selectable:false)
 frame(w:12px,h:12px,checked:false) @wire(headless::TreeView::Toggle) as part toggle {}
 }
}
export component Main() {
 row(w: 1200px,h: 480px) {
 for n in [0,1,2,3,4] key n {
 tree_view(w:240px,h:392px,row_height:28,row_template:"PerfRow",row_capacity:32,row_overscan:2){
 scroll_view(key:"rows",w:100%,h:100%,axis:.y){host_slot(key:"canvas") @wire(headless::TreeView::Content) as part content}
 }
 }
 }
}"#;
    for binary in [false, true] {
        for resident in [false, true] {
            // Exercise recycling with normal overscan, then scroll by whole rows
            // through a window that fits entirely in the resident slot budget.
            let source = source.replace(
                "row_overscan:2",
                if resident {
                    "row_overscan:32"
                } else {
                    "row_overscan:2"
                },
            );
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let mut base = BaseRuntime::default();
            let bp = studio_blueprint(&source);
            let source_module = bp.compile(CONTROL_TAGS).unwrap();
            let module = if binary {
                let image = FretBundle::from_fretb(
                    source_module.fretb_bytes().unwrap(),
                    &Default::default(),
                )
                .unwrap();
                CompiledModule::from_verified_bundle(image, CONTROL_TAGS).unwrap()
            } else {
                source_module
            };
            let mut live = module
                .mount(
                    &mut tree,
                    &mut store,
                    "Main",
                    MountOptions::default().with(|options| options.track_changes = true),
                )
                .unwrap();
            base.attach(&mut tree, &mut store, &live).unwrap();
            let root = live.root();
            tree.set_reduced_motion(true);
            let mut nodes = vec![root];
            let mut pools = Vec::new();
            while let Some(node) = nodes.pop() {
                if let Some(id) = base.control(node)
                    && base.tree_view(id).is_some()
                {
                    pools.push((id, tree.find_by_key(node, "rows").unwrap()));
                }
                nodes.extend_from_slice(tree.children(node));
            }
            assert_eq!(pools.len(), 5);
            for &(id, _) in &pools {
                base.set_tree_view_rows_by_key(
                    &mut tree,
                    &mut store,
                    id,
                    (0..if resident { 32u64 } else { 96u64 })
                        .map(|n| TreeRow::new_typed(n, "Mesh")),
                )
                .unwrap();
            }
            let mut text = Default::default();
            let mut paint_cache = Default::default();
            let mut draw_list = fret_render::DrawList::default();
            let mut tick = |pixels: u32| {
                tree.admit_anim_frame_requests(root);
                let offset = pixels as f32;
                let step = pixels / 28;
                for &(_, scroll) in &pools {
                    let _ = tree.set_scroll_offset(scroll, [0.0, offset]);
                }
                let result = UiSurfaceRuntime::new(
                    SurfaceFrame {
                        tree: &mut tree,
                        store: &mut store,
                        text: &mut text,
                        paint_cache: &mut paint_cache,
                        draw_list: &mut draw_list,
                    },
                    &mut base,
                )
                .step_with_measure(
                    SurfaceFrameInput::new(root, ViewportMetrics::new([1200.0, 480.0]), 1.0, 0.016),
                    [&mut live],
                    |_, _, _, _, _| Default::default(),
                )
                .unwrap();
                assert!(!draw_list.commands().is_empty());
                if pixels > 56 {
                    for &(id, scroll) in &pools {
                        let count = base.tree_view(id).unwrap().mounted_rows().count();
                        assert!(
                            count >= 12,
                            "binary={binary} step {step} count={count} {:?}",
                            tree.bounds(scroll)
                        );
                        assert_eq!(tree.scroll_offset_f64(scroll)[1], f64::from(offset));
                        let view = base.tree_view(id).unwrap();
                        assert!(
                            view.row_node_by_key(&RowKey::Uint(u64::from(step)))
                                .is_some()
                        );
                        if resident {
                            assert_eq!(count, 32);
                        } else if step >= 3 {
                            assert!(
                                view.row_node_by_key(&RowKey::Uint(u64::from(step - 3)))
                                    .is_none()
                            );
                        }
                    }
                }
                result.wake
            };
            tick(0);
            if resident {
                for row in (1..=17).chain((1..17).rev()) {
                    tick(row * 28);
                }
            } else {
                for row in 1..40 {
                    tick(row * 28);
                }
            }
            // Rebinding new keys is a publication. Measure continuous layout and
            // paint only once the new window is resident, at three scroll depths.
            let mut last = 0;
            for start in [40, 56, 72] {
                let (origin, stride) = if resident {
                    (28, 28)
                } else {
                    (start * 28 + 1, 1)
                };
                tick(origin);
                tick(origin + stride);
                let stats = measure(|| {
                    for frame in 2..16 {
                        tick(origin + frame * stride);
                    }
                });
                eprintln!("5 trees, binary={binary}, origin={origin}, stride={stride}: {stats:?}");
                assert_eq!(stats.bytes_total, 0, "binary={binary}: {stats:?}");
                last = origin + 15 * stride;
            }
            for _ in 0..60 {
                tick(last);
            }
            assert_eq!(tick(last), WakeDemand::Parked);
        }
    }
}

impl Workbench {
    fn parts(&self, part: &str) -> Vec<NodeId> {
        let mut nodes: Vec<_> = self
            .mount
            .live_nodes()
            .filter(|&n| self.mount.controller_part(n) == Some(part))
            .collect();
        nodes.sort_by_key(|&n| {
            let b = self.tree.bounds(n).unwrap();
            (b.y as i32, b.x as i32)
        });
        nodes
    }
}

#[test]
fn slotted_menu_keys_reach_item_and_nearest_owner_once() {
    for (root, item) in [(true, false), (false, true), (true, true)] {
        let src=r#"@fret(1)
import "@fret_ui/studio" as s
action owner(RowKey)
action leaf(RowKey)
export component Main() {
 col(w: 520dp,h: 420dp){
 s::MenuBarRoot(){ ROOT
 s::MenuBarMenu(){
 s::MenuBarTrigger(key: "file", label: "File", item_key: 1u64)
 s::MenuBarContent(){s::MenuBarItem(key: "save",label: "Save",item_key: 23u64){ ITEM }}
 }}
 s::ContextMenuPopupRoot(){ ROOT
 fill target {s::ContextMenuTarget(key: "target", w:150dp,h:50dp){text("Target")}}
 fill {s::ContextMenuPopupContent(){s::ContextMenuAction(key:"copy",label:"Copy",item_key:23u64){ ITEM }}}
 }
 }
}"#.replace("ROOT",if root {"on select(k) => emit owner(k)"} else {""}).replace("ITEM", if item {"on select(k) => emit leaf(k)"} else {""});
        let mut ui = Workbench::new(&src);
        for button in ["save", "copy"] {
            if button == "save" {
                ui.click(ui.node("file"));
            } else {
                ui.right_click(center(&ui.tree, ui.node("target")));
            }
            ui.click(ui.node(button));
            for action in &ui.actions {
                if let UiAction::Trigger { payload, .. } = action {
                    assert_eq!(payload.as_ref(), Some(&fret_data::UiValue::from(23u64)));
                }
            }
            let mut actions = ui.action_names();
            actions.sort();
            let mut expected = vec![];
            if item {
                expected.push("leaf");
            }
            if root {
                expected.push("owner");
            }
            assert_eq!(actions, expected, "{button}");
        }
    }
}

#[test]
fn tool_id_change_revokes_pointer_and_keyboard_press() {
    let mut store = DataStore::new();
    let id = store.path("id");
    assert!(store.set(id, 1u64.into()));
    let mut ui = Workbench::with_options(
        r#"@fret(1)
import "@fret_ui/studio" as s
extern id: RowKey
action run(RowKey)
export component Main(){s::ToolStripRoot(){s::ToolStripItem(item:{id:id, label:"Tool",shortcut:"",checked:null}){on activate(k) => emit run(k)}}}
"#,
        [320., 120.],
        store,
    );
    ui.key(KeyCode::Tab);
    let tool = ui.tree.focused().unwrap();
    let point = center(&ui.tree, tool);
    for (next, keyboard) in [(2u64, true), (3u64, false)] {
        let [down, up] = if keyboard {
            [
                key_down(KeyCode::Space),
                InputEvent::KeyUp {
                    stroke: KeyStroke::logical(KeyCode::Space, Modifiers::default()),
                },
            ]
        } else {
            click_events(point)
        };
        ui.dispatch(down);
        assert!(ui.store.set(id, next.into()));
        ui.flush();
        ui.dispatch(up);
        assert!(ui.action_names().is_empty());
        for event in click_events(point) {
            ui.dispatch(event);
        }
        assert_eq!(ui.action_names(), ["run"]);
    }
}

#[test]
fn keyframe_writes_respect_driven_state_for_mouse_and_keyboard() {
    let mut ui = Workbench::new(
        r#"@fret(1)
import "@fret_ui/studio" as s
action keyed()
const states: List<s::KeyframeState> = [.None,.Keyed,.Animated,.Driven]
export component Main(){ col(w:360px,h:300px){
 for k,i in states key i {
 s::PropertyRowRoot(label:"Gain"){fill { text("Field") } fill actions {s::PropertyRowActions(keyframe_state:k){on keyframe => emit keyed()}}}
 }
}}
"#,
    );
    let buttons = ui
        .parts("studio_property_row_actions")
        .into_iter()
        .map(|n| ui.tree.children(n)[0])
        .collect::<Vec<_>>();
    assert_eq!(buttons.len(), 4);
    for (i, button) in buttons.into_iter().enumerate() {
        // An unkeyed row reveals its actions on hover before accepting a click.
        ui.dispatch(PointerPhase::Move([0., 0.]).at(PointerId::Mouse, center(&ui.tree, button)));
        ui.click(button);
        if i == 3 {
            assert!(ui.action_names().is_empty());
            assert!(!ui.tree.set_focus_in(ui.mount.root(), button));
        } else {
            assert_eq!(ui.action_names(), ["keyed"]);
            assert!(ui.tree.set_focus_in(ui.mount.root(), button));
            ui.key(KeyCode::Space);
            assert_eq!(ui.action_names(), ["keyed"]);
        }
    }
}

#[test]
fn tree_view_swipe_default_template_disabled_cancel_and_rebind() {
    let mut ui = Workbench::new(
        r#"@fret(1)
import "@fret_ui/studio" as s
action toggled(RowKey)
export component Main(){s::TreeOutlinerRoot(w:400px,view_height:144px,swipe_toggle:true){on toggle(key,_) => emit toggled(key)}}"#,
    );
    let id = ui.base.control(ui.node("outline")).unwrap();
    ui.base
        .set_tree_view_rows_by_key(
            &mut ui.tree,
            &mut ui.store,
            id,
            (1..56u64).map(|k| {
                let mut r = TreeRow::new_typed(k, "Mesh");
                r.disabled = k == 2;
                r
            }),
        )
        .unwrap();
    ui.flush();
    let point = |ui: &Workbench, k: u64| {
        let view = ui.base.tree_view(id).unwrap();
        let row = view.row_node_by_key(&RowKey::Uint(k)).unwrap_or_else(|| {
            panic!(
                "missing row {k}, mounted {:?}",
                view.mounted_rows().map(|(key, _)| key).collect::<Vec<_>>()
            )
        });
        let (_, m) = view.row_slots().find(|(_, m)| m.is_live_node(row)).unwrap();
        let n = m
            .live_nodes()
            .find(|&n| {
                m.wire_attachment(n).and_then(|w| {
                    fret_base::CONTROL_TAGS
                        .iter()
                        .find(|s| s.tag == "tree_view")
                        .unwrap()
                        .wire_role(w)
                }) == Some("toggle")
            })
            .unwrap();
        center(&ui.tree, n)
    };
    let down = PointerPhase::Down(PointerButton::Primary);
    ui.dispatch(down.at(PointerId::Mouse, point(&ui, 2)));
    ui.dispatch(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, point(&ui, 2)));
    assert!(ui.action_names().is_empty());
    let first = point(&ui, 1);
    let third = point(&ui, 3);
    ui.dispatch(down.at(PointerId::Mouse, first));
    ui.dispatch(PointerPhase::Move([0., 54.]).at(PointerId::Mouse, third));
    assert_eq!(ui.action_names(), ["toggled", "toggled"]);
    ui.dispatch(InputEvent::PointerCancel {
        id: PointerId::Mouse,
    });
    assert!(ui.tree.pointer_capture(PointerId::Mouse).is_none());
    assert!(ui.tree.set_scroll_offset(ui.node("rows"), [0., 700.]));
    ui.base
        .refresh_tree_view(&mut ui.tree, &mut ui.store, id)
        .unwrap();
    ui.flush();
    assert!(
        ui.base
            .tree_view(id)
            .unwrap()
            .row_node_by_key(&RowKey::Uint(1))
            .is_none()
    );
    let fresh_key = (4..56u64)
        .find(|k| {
            ui.base
                .tree_view(id)
                .unwrap()
                .row_node_by_key(&RowKey::Uint(*k))
                .is_some_and(|row| {
                    let y = center(&ui.tree, row)[1];
                    y > 48. && y < 140.
                })
        })
        .unwrap();
    let fresh = point(&ui, fresh_key);
    ui.dispatch(down.at(PointerId::Mouse, fresh));
    assert!(ui.actions.iter().any(|a|matches!(a,UiAction::Trigger{payload:Some(k),..} if k==&fret_data::UiValue::from(fresh_key))));
}

#[test]
fn tree_view_controlled_veto_coercion_accept_and_two_way() {
    for inline in [false, true] {
        for bound in [false, true] {
            let src=r#"@fret(1)
import "@fret_ui/studio" as s
action proposed()
action accepted()
export component Main(){
 state keys:List<RowKey> = []
 state policy:Int = 0
 col(w:440dp,h:380dp){
 s::TreeOutlinerRoot(mode: MODE,selection BIND keys,items:[{id:1u64,label:"One"},{id:2u64,label:"Two"}]){
 on change(next) => {
 emit proposed()
 POLICY
 }
 on select(_) => emit accepted()
 }
 s::IconButton(key:"coerce",label:"Coerce"){on activate => set keys=[2u64]}
 s::IconButton(key:"accept",label:"Accept"){on activate => set policy=2}
 }
}"#.replace("MODE",if inline {".Inline"}else{".Virtual"}).replace("BIND",if bound {"<=>"}else{":"}).replace("POLICY",if bound {""}else{"if policy == 2 {set keys=next}"});
            let mut ui = Workbench::new(&src);
            let (one, two) = if inline {
                let rows = ui.parts("option");
                (rows[0], rows[1])
            } else {
                let id = ui.base.control(ui.node("outline")).unwrap();
                ui.base
                    .set_tree_view_rows_by_key(
                        &mut ui.tree,
                        &mut ui.store,
                        id,
                        [
                            TreeRow::new_typed(1u64, "One"),
                            TreeRow::new_typed(2u64, "Two"),
                        ],
                    )
                    .unwrap();
                ui.flush();
                let view = ui.base.tree_view(id).unwrap();
                (
                    view.row_node_by_key(&RowKey::Uint(1)).unwrap(),
                    view.row_node_by_key(&RowKey::Uint(2)).unwrap(),
                )
            };
            let selected =
                |ui: &Workbench, row| ui.tree.pseudo_state(row).contains(PseudoState::SELECTED);
            if !bound {
                ui.click(one);
                assert_eq!(ui.action_names(), ["proposed"], "veto inline={inline}");
                assert!(!selected(&ui, one));
                ui.click(ui.node("coerce"));
                ui.advance(Duration::from_millis(700));
                assert!(
                    selected(&ui, two) && !selected(&ui, one),
                    "external coercion inline={inline}"
                );
                assert!(ui.action_names().is_empty());
                ui.click(ui.node("accept"));
                ui.advance(Duration::from_millis(700));
            }
            ui.click(one);
            let actions = ui.action_names();
            assert!(selected(&ui, one), "{inline} {bound} {actions:?}");
            assert_eq!(
                actions.iter().filter(|s| *s == "accepted").count(),
                1,
                "{inline} {bound} {actions:?}"
            );
            assert_eq!(
                actions.iter().filter(|s| *s == "proposed").count(),
                usize::from(!bound),
                "{inline} {bound} {actions:?}"
            );
        }
    }
}

#[test]
fn sortable_lifecycle_escape_focus_loss_rejection_and_pointer_move() {
    for mode in ["escape", "blur", "disabled", "rejected", "pointer"] {
        let src=r#"@fret(1)
import "@fret_ui/studio" as s
action lifted()
action over()
action cancelled()
action moved()
export component Main(){s::DockTabBarRoot(default_active:1u64,w:520dp,h:100dp){
 fill strip {s::DockTabBarStrip(){s::DockTabBarTab(value:1u64,label:"Scene")}}
 fill tools {s::DockTabBarTools(enabled: ENABLED,preview_rejected: REJECT,preview_target:2u64,reorder_tabs:[{id:1u64,label:"One"},{id:2u64,label:"Two"}]){
 on drag_start(_) => emit lifted()
 on drag_over(_) => emit over()
 on cancel(_) => emit cancelled()
 on reorder(_) => emit moved()
 }}
}}"#.replace("ENABLED",if mode=="disabled" {"false"}else{"true"}).replace("REJECT",if mode=="rejected" {"true"}else{"false"});
        let mut ui = Workbench::new(&src);
        let grips = ui.parts("sortable_handle");
        let start = center(&ui.tree, grips[0]);
        let end = center(&ui.tree, grips[1]);
        ui.dispatch(PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, start));
        ui.dispatch(PointerPhase::Move([10., 0.]).at(PointerId::Mouse, [start[0] + 10., start[1]]));
        ui.dispatch(
            PointerPhase::Move([end[0] - start[0] - 8., 0.])
                .at(PointerId::Mouse, [end[0] + 2., end[1]]),
        );
        match mode {
            "escape" => ui.key(KeyCode::Escape),
            "blur" => ui.dispatch(InputEvent::WindowFocus(false)),
            _ => {}
        }
        ui.dispatch(
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, [end[0] + 2., end[1]]),
        );
        let events = ui.action_names();
        let count = |name: &str| events.iter().filter(|e| *e == name).count();
        assert_eq!(
            count("moved"),
            usize::from(mode == "pointer"),
            "{mode} {events:?}"
        );
        assert_eq!(
            count("lifted"),
            usize::from(mode != "disabled"),
            "{mode} {events:?}"
        );
        if mode == "pointer" {
            assert!(count("over") > 0);
        }
        if matches!(mode, "escape" | "blur") {
            assert_eq!(count("cancelled"), 1, "{mode} {events:?}");
        }
    }
}

#[test]
fn configured_and_nested_menu_selections_have_one_owner() {
    let mut ui = Workbench::new(
        r#"@fret(1)
import "@fret_ui/studio" as s
action root_pick(RowKey)
action sub_pick(RowKey)
export component Main() {
 col(w:520px,h:400px) {
 s::ContextMenuPopupRoot(items:[{id:1u64,label:"Save"}]) {
 on select(k) => emit root_pick(k)
 fill target {s::ContextMenuTarget(key:"config",w:150px,h:42px){text("Config")}}
 }
 s::ContextMenuPopupRoot() {
 on select(k) => emit root_pick(k)
 fill target {s::ContextMenuTarget(key:"custom",w:150px,h:42px){text("Custom")}}
 fill {s::ContextMenuPopupContent(){s::ContextMenuSubmenu(item_key:2u64,label:"More"){
 on select(k) => emit sub_pick(k)
 s::ContextMenuAction(item_key:3u64,label:"Export")
 }}}
 }
 }
}"#,
    );
    for (key, expected) in [("config", "root_pick"), ("custom", "sub_pick")] {
        ui.focus(key);
        ui.key(KeyCode::ContextMenu);
        if key == "custom" {
            ui.key(KeyCode::Arrow(NavDirection::Right));
        }
        ui.key(KeyCode::Enter);
        assert_eq!(ui.action_names(), [expected]);
    }
}
