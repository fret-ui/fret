use std::path::Path;
use std::time::Duration;

use allocation_counter::measure;
use fret_base::{BaseRuntime, CONTROL_TAGS, WriteOutcome, WriteRejection};
use fret_core::{
    ActiveInputDevice, FocusMode, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId,
    PointerButton, PointerId, PseudoState, SeatId, UiAction, UiTree, WakeDemand,
    input::{InputDeviceId, PointerPhase},
    layout::{Display, LayoutPass, ViewportMetrics},
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsRole},
};
use fret_data::{
    DataStore, UiBlueprint, UiValue,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};

use super::common::{center, click_events, key_down, mount};
use super::fixture::find_by_key;
use crate::menu_trigger_activation::collect_files;

fn key_up(key: KeyCode) -> InputEvent {
    InputEvent::KeyUp {
        stroke: KeyStroke::logical(key, Modifiers::default()),
    }
}

fn layout(tree: &mut UiTree) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
}

fn node(tree: &UiTree, store: &DataStore, mounted: &MountedBundle, key: &str) -> NodeId {
    find_by_key(tree, store, mounted, mounted.root(), key)
        .unwrap_or_else(|| panic!("missing node `{key}`"))
}

fn flush_all(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBundle,
) -> Vec<UiAction> {
    let root = mounted.root();
    let mut actions = Vec::new();
    for _ in 0..3 {
        tree.admit_anim_frame_requests(root);
        for _ in 0..2 {
            let batch = store.publish_frame(tree, [&mut *mounted]).unwrap();
            actions.extend(batch.into_actions());
        }
        base.flush(tree, store, mounted).unwrap();
        layout(tree);
        base.sync_layout(tree);
    }
    layout(tree);
    actions
}

fn click_node(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBundle,
    target: NodeId,
) -> Vec<UiAction> {
    let root = mounted.root();
    let pt = center(tree, target);
    for event in click_events(pt) {
        base.dispatch(tree, store, root, event, Default::default());
    }
    flush_all(base, tree, store, mounted)
}

fn press_key(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBundle,
    key: KeyCode,
) -> Vec<UiAction> {
    let root = mounted.root();
    base.dispatch(tree, store, root, key_down(key.clone()), Default::default());
    base.dispatch(tree, store, root, key_up(key), Default::default());
    flush_all(base, tree, store, mounted)
}

fn semantic_action(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    surface: NodeId,
    target: NodeId,
    action: SemanticsActions,
) -> fret_base::SemanticDispatch {
    let semantics_id = tree.semantics_id(target);
    base.dispatch_semantic_detailed(
        tree,
        store,
        surface,
        SeatId::PRIMARY,
        SemanticActionRequest {
            target,
            semantics_id,
            action,
            numeric: None,
        },
    )
}

fn wake_demand(tree: &UiTree, root: NodeId) -> WakeDemand {
    tree.surface_wake_demand(root, tree.frame_monotonic_ns())
        .demand
}

fn advance_until_settled(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBundle,
    frame: &mut u64,
    step: Duration,
    steps: usize,
) {
    let root = mounted.root();
    for _ in 0..steps {
        tree.admit_anim_frame_requests(root);
        *frame += 1;
        base.advance(tree, store, *frame, step);
        let _ = flush_all(base, tree, store, mounted);
        if wake_demand(tree, root) == WakeDemand::Parked {
            break;
        }
    }
}

fn app_package_blueprint(source: &str) -> UiBlueprint {
    let manifest = r#"
[package]
name = "compound_wave_d_test"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/app" = { path = "../registries/fret-ui-app" }
"#;
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = vec![
        ("test/fret.toml".into(), manifest.as_bytes().to_vec()),
        ("test/src/main.fret".into(), source.as_bytes().to_vec()),
    ];
    for package in ["registries/fret-ui-app", "registries/fret-ui-icons"] {
        collect_files(&workspace, package, &mut files);
    }
    files[2..].sort_unstable_by(|a, b| a.0.cmp(&b.0));
    UiBlueprint::from_package_files("test", files).unwrap()
}

fn text_of(tree: &UiTree, id: NodeId) -> Option<String> {
    tree.text_content(id)
        .map(|content| content.as_str().to_owned())
}

pub(super) fn mount_app_source(
    source: &str,
    store: DataStore,
) -> (BaseRuntime, UiTree, DataStore, MountedBundle) {
    let blueprint = app_package_blueprint(source);
    let mut tree = UiTree::new();
    let mut store = store;
    let mut base = BaseRuntime::default();
    let mut mounted = base
        .mount(&mut tree, &mut store, blueprint, "Main", Default::default())
        .unwrap();
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    (base, tree, store, mounted)
}

fn mount_app_bundle(
    source: &str,
    store: DataStore,
    extern_paths: &[fret_data::PathId],
) -> (BaseRuntime, UiTree, DataStore, MountedBundle) {
    let blueprint = app_package_blueprint(source);
    let compiled = blueprint.compile(CONTROL_TAGS).unwrap();
    let bundle =
        FretBundle::from_fretb(compiled.fretb_bytes().unwrap(), &Default::default()).unwrap();
    let mut tree = UiTree::new();
    let mut store = store;
    let mut base = BaseRuntime::default();
    let mut options = BundleMountOptions::default()
        .with_tags(CONTROL_TAGS)
        .with(|opts| opts.capture_properties = true);
    if !extern_paths.is_empty() {
        options = options.with_extern_paths(extern_paths);
    }
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
    flush_bundle_all(&mut base, &mut tree, &mut store, &mut mount);
    (base, tree, store, mount)
}

fn flush_bundle_all(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mount: &mut MountedBundle,
) -> Vec<UiAction> {
    let root = mount.root();
    let mut actions = Vec::new();
    for _ in 0..3 {
        tree.admit_anim_frame_requests(root);
        base.flush_bundle(tree, store, mount).unwrap();
        let batch = store.publish_frame(tree, []).unwrap();
        let settlements = batch.settlements.clone();
        actions.extend(batch.into_actions());
        base.flush_bundle(tree, store, mount).unwrap();
        base.settle_bundle_edits(tree, store, mount, &settlements);
        base.flush_bundle(tree, store, mount).unwrap();
        layout(tree);
        base.sync_layout(tree);
    }
    layout(tree);
    actions
}

fn find_bundle_key(tree: &UiTree, root: NodeId, key: &str) -> Option<NodeId> {
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if tree.key(id) == Some(key) {
            return Some(id);
        }
        stack.extend(tree.children(id).iter().rev().copied());
    }
    None
}

fn click_bundle_node(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mount: &mut MountedBundle,
    target: NodeId,
) -> Vec<UiAction> {
    let root = mount.root();
    let pt = center(tree, target);
    for event in click_events(pt) {
        base.dispatch(tree, store, root, event, Default::default());
    }
    flush_bundle_all(base, tree, store, mount)
}

#[test]
fn tabs_nested_frame_panel_is_never_parked_or_marked_duplicate() {
    // Reproduces placing FramePanel (which exports `as export part panel`) inside TabsContent
    // with: (1) unkeyed FramePanel, (2) keyed FramePanel, (3) FramePanel sharing the tab key,
    // and (4) unkeyed sibling FramePanel directly inside Tabs.
    let source = r#"@fret(1)
export component Main() {
    state active: String? = "overview"
    col(w: 600px, h: 400px) {
        tabs(key: "tabs_root", value <=> active) {
            col(w: 600px, h: 400px, gap: 8px) {
                row(key: "strip", h: 32px, gap: 8px) @wire(headless::Tabs::Strip) as export part strip {
                    frame(key: "tab_overview", item_key: "overview", w: 80px, h: 32px, hit: .opaque) @wire(headless::Tabs::Tab) as export part tab
                    frame(key: "tab_billing", item_key: "billing", w: 80px, h: 32px, hit: .opaque) @wire(headless::Tabs::Tab) as export part tab
                }
                col(key: "sibling_frame_panel", w: 200px, h: 24px) @wire(headless::Tabs::Panel) as export part panel {
                    text("Sibling unkeyed FramePanel")
                }
                col(key: "panel_overview", item_key: "overview", w: 400px, h: 160px) @wire(headless::Tabs::Panel) as export part panel {
                    col(w: 360px, h: 40px) @wire(headless::Tabs::Panel) as export part panel {
                        text("Unkeyed nested FramePanel", key: "nested_unkeyed_text")
                    }
                    col(key: "nested_keyed_frame", w: 360px, h: 40px) @wire(headless::Tabs::Panel) as export part panel {
                        text("Keyed nested FramePanel")
                    }
                    col(key: "nested_same_key_frame", item_key: "overview", w: 360px, h: 40px) @wire(headless::Tabs::Panel) as export part panel {
                        text("Same-key nested FramePanel")
                    }
                }
                col(key: "panel_billing", item_key: "billing", w: 400px, h: 160px) @wire(headless::Tabs::Panel) as export part panel {
                    col(key: "billing_inner_frame", w: 360px, h: 40px) @wire(headless::Tabs::Panel) as export part panel {
                        text("Billing nested FramePanel")
                    }
                }
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let tabs_root = node(&tree, &store, &mounted, "tabs_root");
    let panel_overview = node(&tree, &store, &mounted, "panel_overview");
    let panel_billing = node(&tree, &store, &mounted, "panel_billing");
    let nested_keyed = node(&tree, &store, &mounted, "nested_keyed_frame");
    let nested_same_key = node(&tree, &store, &mounted, "nested_same_key_frame");
    let nested_unkeyed_text = node(&tree, &store, &mounted, "nested_unkeyed_text");
    let nested_unkeyed = tree.parent(nested_unkeyed_text).unwrap();
    let billing_inner = node(&tree, &store, &mounted, "billing_inner_frame");

    assert!(
        !tree.pseudo_state(tabs_root).contains(PseudoState::INVALID),
        "nested FramePanel sharing a tab key must not flag Tabs root as INVALID"
    );
    assert!(tree.is_painted(panel_overview));
    assert!(!tree.is_painted(panel_billing));
    assert_eq!(
        tree.state_attr(panel_overview, "data-state"),
        Some("active")
    );
    assert_eq!(
        tree.state_attr(panel_billing, "data-state"),
        Some("inactive")
    );

    // All three nested FramePanels inside active TabsContent remain painted and un-hijacked.
    for (label, frame_node) in [
        ("unkeyed nested", nested_unkeyed),
        ("keyed nested", nested_keyed),
        ("same-key nested", nested_same_key),
    ] {
        assert!(
            tree.is_painted(frame_node),
            "{label} FramePanel inside active TabsContent must remain painted"
        );
        assert_ne!(
            tree.semantic_node(frame_node).unwrap().role,
            SemanticsRole::TabPanel,
            "{label} FramePanel must not be overwritten with Role::TabPanel"
        );
        assert_eq!(
            tree.state_attr(frame_node, "data-state"),
            None,
            "{label} FramePanel must not receive tab panel data-state"
        );
    }

    // Switching tabs reveals panel_billing and its nested FramePanel without parking it.
    let tab_billing = node(&tree, &store, &mounted, "tab_billing");
    click_node(&mut base, &mut tree, &mut store, &mut mounted, tab_billing);
    assert!(!tree.is_painted(panel_overview));
    assert!(tree.is_painted(panel_billing));
    assert!(
        tree.is_painted(billing_inner),
        "nested FramePanel inside newly selected TabsContent must be visible"
    );
    assert_ne!(
        tree.semantic_node(billing_inner).unwrap().role,
        SemanticsRole::TabPanel
    );
    assert_eq!(wake_demand(&tree, mounted.root()), WakeDemand::Parked);
}

#[test]
fn tabs_compound_roving_vertical_close_and_indicator_motion_settle_parked() {
    let source = r#"@fret(1)
action closed(String) = "tab.closed"
export component Main() {
    state active: String? = "a"
    col(w: 600px, h: 400px) {
        tabs(key: "tabs", value <=> active, orientation: .vertical, indicator_duration: 120) {
            on close(key: k) => emit closed(k)
            row(w: 500px, h: 200px, gap: 16px) {
                stack(key: "strip", w: 140px, h: 160px) @wire(headless::Tabs::Strip) as export part strip {
                    col(w: 140px, h: 160px) {
                        row(key: "tab_a", item_key: "a", w: 140px, h: 36px, closable: true, hit: .opaque) @wire(headless::Tabs::Tab) as export part tab {
                            text("Alpha")
                            frame(key: "close_a", w: 16px, h: 16px, hit: .opaque) @wire(headless::Tabs::Close) as export part close
                        }
                        row(key: "tab_b", item_key: "b", w: 140px, h: 36px, disabled: true, hit: .opaque) @wire(headless::Tabs::Tab) as export part tab {
                            text("Disabled")
                        }
                        row(key: "tab_c", item_key: "c", w: 140px, h: 36px, closable: true, hit: .opaque) @wire(headless::Tabs::Tab) as export part tab {
                            text("Gamma")
                            frame(key: "close_c", w: 16px, h: 16px, hit: .opaque) @wire(headless::Tabs::Close) as export part close
                        }
                    }
                    frame(key: "indicator", w: 2px, h: 0px, bg: #2563EB, hit: .none) @wire(headless::Tabs::Indicator) as export part indicator
                }
                col(w: 300px, h: 160px) {
                    col(key: "panel_a", item_key: "a", w: 300px, h: 160px) @wire(headless::Tabs::Panel) as export part panel {
                        text("Panel A")
                    }
                    col(key: "panel_c", item_key: "c", w: 300px, h: 160px) @wire(headless::Tabs::Panel) as export part panel {
                        text("Panel C")
                    }
                }
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let tab_a = node(&tree, &store, &mounted, "tab_a");
    let tab_c = node(&tree, &store, &mounted, "tab_c");
    let close_c = node(&tree, &store, &mounted, "close_c");
    let indicator = node(&tree, &store, &mounted, "indicator");

    assert!(tree.is_painted(indicator));
    let initial_y = tree.bounds(indicator).unwrap().y;

    // Vertical ArrowDown skips disabled tab_b and activates tab_c.
    assert!(tree.set_focus_in(root, tab_a));
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Down),
    );
    assert_eq!(tree.focused(), Some(tab_c));
    assert!(tree.pseudo_state(tab_c).contains(PseudoState::SELECTED));

    let mut frame = 0;
    advance_until_settled(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        &mut frame,
        Duration::from_millis(32),
        10,
    );
    assert!(
        tree.bounds(indicator).unwrap().y > initial_y + 30.0,
        "vertical indicator must glide down to tab_c"
    );
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);

    // Clicking TabsClose emits close action with tab key "c".
    let actions = click_node(&mut base, &mut tree, &mut store, &mut mounted, close_c);
    assert!(
        actions.iter().any(|action| matches!(
            action,
            UiAction::Trigger { payload: Some(UiValue::Str(key)), .. }
            if key.as_ref() == "c"
        )),
        "expected close(\"c\") action, got {actions:?}"
    );
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);
}

#[test]
fn collapsible_and_toggle_group_display_contents_raw_focusable_and_disabled_guards() {
    let source = r#"@fret(1)
extern lock_root: Bool
export component Main() {
    state open: Bool = false
    state choice: String? = "a"
    col(w: 500px, h: 320px, gap: 12px) {
        collapsible(key: "col_raw", open <=> open, disabled: lock_root, reveal_duration: 0) {
            col(w: 300px, gap: 4px) {
                row(key: "raw_wrap", display: .contents) @wire(headless::Collapsible::Trigger) as export part trigger {
                    frame(key: "raw_focusable", focusable: true, w: 120px, h: 32px, hit: .opaque) {
                        text("Raw trigger")
                    }
                }
                col(key: "raw_content", w: 280px, h: 48px, overflow: .clip) @wire(headless::Collapsible::Content) as export part content {
                    text("Disclosed")
                }
            }
        }
        toggle_group(key: "tg_raw", value <=> choice, disabled: lock_root) {
            row(gap: 4px) {
                row(key: "tg_a_wrap", item_key: "a", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    frame(key: "tg_a_raw", focusable: true, w: 72px, h: 32px, hit: .opaque) {
                        text("A")
                    }
                }
                row(key: "tg_b_wrap", item_key: "b", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    frame(key: "tg_b_raw", focusable: true, w: 72px, h: 32px, hit: .opaque) {
                        text("B")
                    }
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let lock_root = store.path("lock_root");
    assert!(store.set(lock_root, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let col_raw = base
        .control(node(&tree, &store, &mounted, "col_raw"))
        .unwrap();
    let raw_focusable = node(&tree, &store, &mounted, "raw_focusable");
    let tg_raw = base
        .control(node(&tree, &store, &mounted, "tg_raw"))
        .unwrap();
    let tg_a_raw = node(&tree, &store, &mounted, "tg_a_raw");
    let tg_b_raw = node(&tree, &store, &mounted, "tg_b_raw");

    // Raw focusable child toggles Collapsible via click & Space.
    click_node(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        raw_focusable,
    );
    assert_eq!(
        base.state(col_raw).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );
    assert!(tree.pseudo_state(raw_focusable).contains(PseudoState::OPEN));
    assert!(tree.set_focus_in(root, raw_focusable));
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    assert_eq!(
        base.state(col_raw).unwrap().accepted_value(),
        &UiValue::Bool(false)
    );

    // Raw focusable child in ToggleGroup supports roving arrows & Space selection.
    assert!(tree.pseudo_state(tg_a_raw).contains(PseudoState::CHECKED));
    assert!(tree.set_focus_in(root, tg_a_raw));
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Right),
    );
    assert_eq!(tree.focused(), Some(tg_b_raw));
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    assert_eq!(
        base.state(tg_raw).unwrap().accepted_value(),
        &UiValue::Str("b".into())
    );
    assert!(tree.pseudo_state(tg_b_raw).contains(PseudoState::CHECKED));

    // Disabling roots blocks activation cleanly on wrapped raw focusables.
    assert!(store.set(lock_root, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    click_node(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        raw_focusable,
    );
    assert_eq!(
        base.state(col_raw).unwrap().accepted_value(),
        &UiValue::Bool(false)
    );
    click_node(&mut base, &mut tree, &mut store, &mut mounted, tg_a_raw);
    assert_eq!(
        base.state(tg_raw).unwrap().accepted_value(),
        &UiValue::Str("b".into())
    );
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);
}

#[test]
fn radio_group_manual_activation_updates_indicator_on_space_and_enter() {
    let source = r#"@fret(1)
export component Main() {
    state mode: String? = "fast"
    col(w: 400px, h: 120px) {
        radio_group(key: "rg_manual", value <=> mode, orientation: .horizontal, activation: .manual, enter_activates: true) {
            row(gap: 8px) {
                row(key: "m_fast", item_key: "fast", w: 100px, h: 28px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item {
                    frame(key: "ind_fast", size: 16px) @wire(headless::RadioGroup::RadioIndicator) as export part radio_indicator {
                        frame(key: "dot_fast", size: 8px) @wire(headless::RadioGroup::RadioDot) as export part radio_dot
                    }
                    text("Fast")
                }
                row(key: "m_safe", item_key: "safe", w: 100px, h: 28px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item {
                    frame(key: "ind_safe", size: 16px) @wire(headless::RadioGroup::RadioIndicator) as export part radio_indicator {
                        frame(key: "dot_safe", size: 8px) @wire(headless::RadioGroup::RadioDot) as export part radio_dot
                    }
                    text("Safe")
                }
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let m_fast = node(&tree, &store, &mounted, "m_fast");
    let m_safe = node(&tree, &store, &mounted, "m_safe");
    let dot_fast = node(&tree, &store, &mounted, "dot_fast");
    let dot_safe = node(&tree, &store, &mounted, "dot_safe");

    assert!(tree.pseudo_state(dot_fast).contains(PseudoState::CHECKED));
    assert!(!tree.pseudo_state(dot_safe).contains(PseudoState::CHECKED));

    // In manual mode, ArrowRight moves focus without selecting yet.
    assert!(tree.set_focus_in(root, m_fast));
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Right),
    );
    assert_eq!(tree.focused(), Some(m_safe));
    assert!(tree.pseudo_state(dot_fast).contains(PseudoState::CHECKED));
    assert!(!tree.pseudo_state(dot_safe).contains(PseudoState::CHECKED));

    // Enter activates when enter_activates == true and updates indicator/dot projections.
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Enter,
    );
    assert!(!tree.pseudo_state(dot_fast).contains(PseudoState::CHECKED));
    assert!(tree.pseudo_state(dot_safe).contains(PseudoState::CHECKED));
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);
}

#[test]
fn collapsible_display_contents_wrapped_button_and_hold_button_delegate_full_matrix() {
    let source = r#"@fret(1)
extern hide_wrap: Bool
export component Main() {
    state open_btn: Bool = false
    state open_hold: Bool = false
    col(w: 600px, h: 420px, gap: 16px) {
        collapsible(key: "col_btn", open <=> open_btn, reveal_duration: 120) {
            row(key: "btn_wrap", display: hide_wrap ? .auto : .contents) @wire(headless::Collapsible::Trigger) as export part trigger {
                base_button(key: "btn_ctrl") {
                    frame(key: "btn_inner", w: 140px, h: 36px) @wire(headless::Button::Trigger) as export part trigger {
                        text("Toggle details")
                    }
                }
            }
            col(key: "btn_content", w: 300px, h: 80px, overflow: .clip) @wire(headless::Collapsible::Content) as export part content {
                base_button(key: "inside_btn") {
                    frame(key: "inside_trigger", w: 100px, h: 28px) @wire(headless::Button::Trigger) as export part trigger {
                        text("Inside")
                    }
                }
            }
        }
        collapsible(key: "col_hold", open <=> open_hold, reveal_duration: 0) {
            row(key: "hold_wrap", display: .contents) @wire(headless::Collapsible::Trigger) as export part trigger {
                hold_button(key: "hold_ctrl", hold_ms: 150) {
                    frame(key: "hold_inner", w: 140px, h: 36px) @wire(headless::HoldButton::Trigger) as export part trigger {
                        text("Hold to open")
                    }
                }
            }
            col(key: "hold_content", w: 300px, h: 60px, overflow: .clip) @wire(headless::Collapsible::Content) as export part content {
                text("Revealed by HoldButton")
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let hide_wrap = store.path("hide_wrap");
    assert!(store.set(hide_wrap, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let col_btn = base
        .control(node(&tree, &store, &mounted, "col_btn"))
        .unwrap();
    let btn_wrap = node(&tree, &store, &mounted, "btn_wrap");
    let btn_inner = node(&tree, &store, &mounted, "btn_inner");
    let btn_content = node(&tree, &store, &mounted, "btn_content");

    // Display::Contents wrapper has Role::Auto, no focus, no ghost ACTIVATE; wrapped Button owns OPEN/controls/EXPAND.
    assert_eq!(
        tree.effective_layout_display(btn_wrap),
        Some(Display::Contents)
    );
    let wrap_sem = tree.semantic_node(btn_wrap).unwrap();
    assert_ne!(wrap_sem.role, SemanticsRole::Button);
    assert!(!wrap_sem.actions.contains(SemanticsActions::ACTIVATE));
    assert_eq!(tree.focus_mode(btn_wrap), FocusMode::None);

    let btn_sem = tree.semantic_node(btn_inner).unwrap();
    assert_eq!(btn_sem.role, SemanticsRole::Button);
    assert_eq!(btn_sem.controls.as_slice(), &[btn_content]);
    assert!(btn_sem.actions.contains(SemanticsActions::ACTIVATE));
    assert!(btn_sem.actions.contains(SemanticsActions::EXPAND));
    assert!(!btn_sem.actions.contains(SemanticsActions::COLLAPSE));
    assert!(!tree.pseudo_state(btn_inner).contains(PseudoState::OPEN));
    assert_eq!(
        base.state(col_btn).unwrap().accepted_value(),
        &UiValue::Bool(false)
    );

    // 1. Pointer click opens cleanly (no double-toggle) and animates to Parked.
    click_node(&mut base, &mut tree, &mut store, &mut mounted, btn_inner);
    assert_eq!(
        base.state(col_btn).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );
    assert!(tree.pseudo_state(btn_inner).contains(PseudoState::OPEN));
    assert!(
        tree.semantic_node(btn_inner)
            .unwrap()
            .actions
            .contains(SemanticsActions::COLLAPSE)
    );
    let mut frame = 0;
    advance_until_settled(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        &mut frame,
        Duration::from_millis(40),
        8,
    );
    assert!(tree.is_painted(btn_content));
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);

    // 2. Focus inside content recovers back to wrapped Button when closing via Space/Enter.
    let inside_trigger = node(&tree, &store, &mounted, "inside_trigger");
    assert!(tree.set_focus_in(root, inside_trigger));
    let dispatch = semantic_action(
        &mut base,
        &mut tree,
        &mut store,
        root,
        btn_inner,
        SemanticsActions::COLLAPSE,
    );
    assert!(dispatch.handled);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        base.state(col_btn).unwrap().accepted_value(),
        &UiValue::Bool(false)
    );
    assert_eq!(
        tree.focused(),
        Some(btn_inner),
        "focus inside closing CollapsibleContent must recover onto the wrapped Button"
    );

    // 3. Space key toggles open again; Enter key toggles closed.
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    assert_eq!(
        base.state(col_btn).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Enter,
    );
    assert_eq!(
        base.state(col_btn).unwrap().accepted_value(),
        &UiValue::Bool(false)
    );

    advance_until_settled(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        &mut frame,
        Duration::from_millis(40),
        8,
    );
    assert!(!tree.is_painted(btn_content));
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);

    // 4. Wrapped HoldButton opens Collapsible on hold completion.
    let col_hold = base
        .control(node(&tree, &store, &mounted, "col_hold"))
        .unwrap();
    let hold_inner = node(&tree, &store, &mounted, "hold_inner");
    let hold_content = node(&tree, &store, &mounted, "hold_content");
    assert!(
        tree.semantic_node(hold_inner)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE)
    );
    assert!(tree.set_focus_in(root, hold_inner));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Space),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    for _ in 0..5 {
        frame += 1;
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    }
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_up(KeyCode::Space),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        base.state(col_hold).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );
    assert!(tree.is_painted(hold_content));
    assert!(tree.pseudo_state(hold_inner).contains(PseudoState::OPEN));
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);

    // 5. Runtime display toggle (.contents -> .auto) detaches wrapped projection cleanly.
    assert!(store.set(hide_wrap, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !tree
            .semantic_node(btn_inner)
            .unwrap()
            .controls
            .contains(&btn_content),
        "clearing Display::Contents must detach wrapped disclosure semantics from child Button"
    );
}

#[test]
fn accordion_single_multiple_disabled_and_display_contents_trigger_navigation() {
    let source = r#"@fret(1)
export component Main() {
    state single_open: String? = "a"
    state multi_open: List<String> = ["x"]
    col(w: 600px, h: 460px, gap: 16px) {
        accordion(key: "acc_single", value <=> single_open, collapsible: true, reveal_duration: 0) {
            col(w: 320px, gap: 4px) {
                col {
                    frame(role: .heading) @wire(headless::Accordion::Heading) as export part heading {
                        row(key: "trig_a_wrap", item_key: "a", display: .contents) @wire(headless::Accordion::Trigger) as export part trigger {
                            base_button(key: "btn_a") {
                                frame(key: "btn_a_inner", w: 200px, h: 32px, hit: .opaque) @wire(headless::Button::Trigger) as export part trigger {
                                    text("Section A")
                                }
                            }
                        }
                    }
                    col(key: "content_a", item_key: "a", w: 300px, h: 48px, overflow: .clip) @wire(headless::Accordion::Content) as export part content {
                        text("Body A")
                    }
                }
                col {
                    frame(role: .heading) @wire(headless::Accordion::Heading) as export part heading {
                        row(key: "trig_b", item_key: "b", disabled: true, w: 200px, h: 32px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger {
                            text("Disabled B")
                        }
                    }
                    col(key: "content_b", item_key: "b", w: 300px, h: 48px, overflow: .clip) @wire(headless::Accordion::Content) as export part content {
                        text("Body B")
                    }
                }
                col {
                    frame(role: .heading) @wire(headless::Accordion::Heading) as export part heading {
                        row(key: "trig_c", item_key: "c", w: 200px, h: 32px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger {
                            text("Section C")
                        }
                    }
                    col(key: "content_c", item_key: "c", w: 300px, h: 48px, overflow: .clip) @wire(headless::Accordion::Content) as export part content {
                        text("Body C")
                    }
                }
            }
        }
        accordion(key: "acc_multi", value <=> multi_open, multiple: true, reveal_duration: 0) {
            col(w: 320px, gap: 4px) {
                row(key: "trig_x", item_key: "x", w: 200px, h: 32px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(key: "content_x", item_key: "x", w: 300px, h: 40px, overflow: .clip) @wire(headless::Accordion::Content) as export part content
                row(key: "trig_y", item_key: "y", w: 200px, h: 32px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(key: "content_y", item_key: "y", w: 300px, h: 40px, overflow: .clip) @wire(headless::Accordion::Content) as export part content
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let acc_single = base
        .control(node(&tree, &store, &mounted, "acc_single"))
        .unwrap();
    let btn_a_inner = node(&tree, &store, &mounted, "btn_a_inner");
    let trig_b = node(&tree, &store, &mounted, "trig_b");
    let trig_c = node(&tree, &store, &mounted, "trig_c");
    let content_a = node(&tree, &store, &mounted, "content_a");
    let content_c = node(&tree, &store, &mounted, "content_c");

    assert!(tree.is_painted(content_a));
    assert!(!tree.is_painted(content_c));
    assert!(tree.pseudo_state(btn_a_inner).contains(PseudoState::OPEN));
    assert_eq!(
        tree.semantic_node(content_a).unwrap().labelled_by,
        Some(btn_a_inner),
        "AccordionContent labelled_by must resolve to wrapped Button trigger"
    );

    // ArrowDown from wrapped Button skips disabled trig_b and focuses trig_c.
    assert!(tree.set_focus_in(root, btn_a_inner));
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Down),
    );
    assert_eq!(tree.focused(), Some(trig_c));

    // ArrowUp returns to wrapped Button btn_a_inner.
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Up),
    );
    assert_eq!(tree.focused(), Some(btn_a_inner));

    // Clicking disabled trig_b does not open section B.
    click_node(&mut base, &mut tree, &mut store, &mut mounted, trig_b);
    assert_eq!(
        base.state(acc_single).unwrap().accepted_value(),
        &UiValue::Str("a".into())
    );

    // Clicking wrapped Button collapses section A (collapsible: true).
    click_node(&mut base, &mut tree, &mut store, &mut mounted, btn_a_inner);
    assert_eq!(
        base.state(acc_single).unwrap().accepted_value(),
        &UiValue::Null
    );
    assert!(!tree.is_painted(content_a));
    assert!(!tree.pseudo_state(btn_a_inner).contains(PseudoState::OPEN));

    // Multiple mode opens Y alongside X without collapsing X.
    let acc_multi = base
        .control(node(&tree, &store, &mounted, "acc_multi"))
        .unwrap();
    let trig_y = node(&tree, &store, &mounted, "trig_y");
    let content_x = node(&tree, &store, &mounted, "content_x");
    let content_y = node(&tree, &store, &mounted, "content_y");
    assert!(tree.is_painted(content_x));
    assert!(!tree.is_painted(content_y));
    click_node(&mut base, &mut tree, &mut store, &mut mounted, trig_y);
    assert!(tree.is_painted(content_x));
    assert!(tree.is_painted(content_y));
    assert_eq!(
        base.state(acc_multi).unwrap().accepted_value(),
        &UiValue::from(vec![UiValue::Str("x".into()), UiValue::Str("y".into())])
    );
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);
}

#[test]
fn toggle_group_single_multiple_roving_disabled_and_display_contents_item() {
    let source = r#"@fret(1)
export component Main() {
    state single: String? = "left"
    state multi: List<String> = ["bold"]
    col(w: 600px, h: 300px, gap: 16px) {
        toggle_group(key: "tg_single", value <=> single, allow_empty: false, orientation: .horizontal) {
            row(gap: 4px) {
                row(key: "tg_left_wrap", item_key: "left", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    base_button(key: "tg_left_btn") {
                        frame(key: "tg_left_inner", w: 64px, h: 32px, hit: .opaque) @wire(headless::Button::Trigger) as export part trigger {
                            text("Left")
                        }
                    }
                }
                frame(key: "tg_mid", item_key: "mid", disabled: true, w: 64px, h: 32px, hit: .opaque) @wire(headless::ToggleGroup::Item) as export part item {
                    text("Mid")
                }
                frame(key: "tg_right", item_key: "right", w: 64px, h: 32px, hit: .opaque) @wire(headless::ToggleGroup::Item) as export part item {
                    text("Right")
                }
            }
        }
        toggle_group(key: "tg_multi", value <=> multi, multiple: true) {
            row(gap: 4px) {
                frame(key: "tg_bold", item_key: "bold", w: 64px, h: 32px, hit: .opaque) @wire(headless::ToggleGroup::Item) as export part item
                frame(key: "tg_italic", item_key: "italic", w: 64px, h: 32px, hit: .opaque) @wire(headless::ToggleGroup::Item) as export part item
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let tg_single = base
        .control(node(&tree, &store, &mounted, "tg_single"))
        .unwrap();
    let tg_left_inner = node(&tree, &store, &mounted, "tg_left_inner");
    let tg_right = node(&tree, &store, &mounted, "tg_right");
    let tg_mid = node(&tree, &store, &mounted, "tg_mid");

    // Wrapped ToggleGroupItem projects CHECKED + pressed onto the child Button.
    assert!(
        tree.pseudo_state(tg_left_inner)
            .contains(PseudoState::CHECKED)
    );
    assert_eq!(
        tree.semantic_node(tg_left_inner).unwrap().pressed,
        Some(true)
    );
    assert_eq!(
        tree.semantic_node(tg_left_inner).unwrap().position_in_set,
        Some(1)
    );
    assert_eq!(
        tree.semantic_node(tg_left_inner).unwrap().size_of_set,
        Some(3)
    );

    // Clicking active item when allow_empty == false keeps it selected.
    click_node(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        tg_left_inner,
    );
    assert_eq!(
        base.state(tg_single).unwrap().accepted_value(),
        &UiValue::Str("left".into())
    );

    // Roving ArrowRight skips disabled tg_mid and lands on tg_right.
    assert!(tree.set_focus_in(root, tg_left_inner));
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Right),
    );
    assert_eq!(tree.focused(), Some(tg_right));
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    assert_eq!(
        base.state(tg_single).unwrap().accepted_value(),
        &UiValue::Str("right".into())
    );
    assert!(
        !tree
            .pseudo_state(tg_left_inner)
            .contains(PseudoState::CHECKED)
    );
    assert!(tree.pseudo_state(tg_right).contains(PseudoState::CHECKED));

    // Clicking disabled item does nothing; clicking wrapped Button re-selects "left".
    click_node(&mut base, &mut tree, &mut store, &mut mounted, tg_mid);
    assert_eq!(
        base.state(tg_single).unwrap().accepted_value(),
        &UiValue::Str("right".into())
    );
    click_node(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        tg_left_inner,
    );
    assert_eq!(
        base.state(tg_single).unwrap().accepted_value(),
        &UiValue::Str("left".into())
    );
    assert!(
        tree.pseudo_state(tg_left_inner)
            .contains(PseudoState::CHECKED)
    );

    // Multiple mode toggles independent items and preserves authored key order.
    let tg_multi = base
        .control(node(&tree, &store, &mounted, "tg_multi"))
        .unwrap();
    let tg_italic = node(&tree, &store, &mounted, "tg_italic");
    click_node(&mut base, &mut tree, &mut store, &mut mounted, tg_italic);
    assert_eq!(
        base.state(tg_multi).unwrap().accepted_value(),
        &UiValue::from(vec![
            UiValue::Str("bold".into()),
            UiValue::Str("italic".into()),
        ])
    );
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);
}

#[test]
fn radio_group_indicator_projection_controlled_uncontrolled_invalid_disabled_and_int_keys() {
    let source = r#"@fret(1)
extern group_invalid: Bool
export component Main() {
    state plan: String? = "starter"
    col(w: 600px, h: 420px, gap: 16px) {
        radio_group(key: "rg_ctrl", value <=> plan, aria_invalid: group_invalid) {
            col(w: 220px, gap: 4px) {
                row(key: "opt_starter", item_key: "starter", w: 200px, h: 28px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item {
                    frame(key: "ind_starter", size: 16px) @wire(headless::RadioGroup::RadioIndicator) as export part radio_indicator {
                        frame(key: "dot_starter", size: 8px) @wire(headless::RadioGroup::RadioDot) as export part radio_dot
                    }
                    text("Starter")
                }
                row(key: "opt_pro", item_key: "pro", w: 200px, h: 28px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item {
                    frame(key: "ind_pro", size: 16px) @wire(headless::RadioGroup::RadioIndicator) as export part radio_indicator {
                        frame(key: "dot_pro", size: 8px) @wire(headless::RadioGroup::RadioDot) as export part radio_dot
                    }
                    text("Pro")
                }
                row(key: "opt_ent", item_key: "ent", disabled: true, w: 200px, h: 28px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item {
                    frame(key: "ind_ent", size: 16px) @wire(headless::RadioGroup::RadioIndicator) as export part radio_indicator {
                        frame(key: "dot_ent", size: 8px) @wire(headless::RadioGroup::RadioDot) as export part radio_dot
                    }
                    text("Enterprise")
                }
            }
        }
        radio_group(key: "rg_uncontrolled", default_value: 20) {
            col(w: 220px, gap: 4px) {
                row(key: "opt_10", item_key: 10, w: 120px, h: 28px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item {
                    frame(key: "ind_10", size: 16px) @wire(headless::RadioGroup::RadioIndicator) as export part radio_indicator {
                        frame(key: "dot_10", size: 8px) @wire(headless::RadioGroup::RadioDot) as export part radio_dot
                    }
                }
                row(key: "opt_20", item_key: 20, w: 120px, h: 28px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item {
                    frame(key: "ind_20", size: 16px) @wire(headless::RadioGroup::RadioIndicator) as export part radio_indicator {
                        frame(key: "dot_20", size: 8px) @wire(headless::RadioGroup::RadioDot) as export part radio_dot
                    }
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let group_invalid = store.path("group_invalid");
    assert!(store.set(group_invalid, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let opt_starter = node(&tree, &store, &mounted, "opt_starter");
    let opt_pro = node(&tree, &store, &mounted, "opt_pro");
    let ind_starter = node(&tree, &store, &mounted, "ind_starter");
    let dot_starter = node(&tree, &store, &mounted, "dot_starter");
    let ind_pro = node(&tree, &store, &mounted, "ind_pro");
    let dot_pro = node(&tree, &store, &mounted, "dot_pro");
    let ind_ent = node(&tree, &store, &mounted, "ind_ent");
    let dot_ent = node(&tree, &store, &mounted, "dot_ent");

    // Controlled RadioGroup projects CHECKED onto selected radio_indicator & radio_dot,
    // and DISABLED onto disabled item's radio_indicator & radio_dot.
    assert!(
        tree.pseudo_state(ind_starter)
            .contains(PseudoState::CHECKED)
    );
    assert!(
        tree.pseudo_state(dot_starter)
            .contains(PseudoState::CHECKED)
    );
    assert!(!tree.pseudo_state(ind_pro).contains(PseudoState::CHECKED));
    assert!(!tree.pseudo_state(dot_pro).contains(PseudoState::CHECKED));
    assert!(tree.pseudo_state(ind_ent).contains(PseudoState::DISABLED));
    assert!(tree.pseudo_state(dot_ent).contains(PseudoState::DISABLED));
    assert!(
        !tree
            .pseudo_state(ind_starter)
            .contains(PseudoState::INVALID)
    );

    // ArrowDown moves selection to "pro" and updates indicator/dot projections automatically.
    assert!(tree.set_focus_in(root, opt_starter));
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Down),
    );
    assert_eq!(tree.focused(), Some(opt_pro));
    assert!(
        !tree
            .pseudo_state(ind_starter)
            .contains(PseudoState::CHECKED)
    );
    assert!(
        !tree
            .pseudo_state(dot_starter)
            .contains(PseudoState::CHECKED)
    );
    assert!(tree.pseudo_state(ind_pro).contains(PseudoState::CHECKED));
    assert!(tree.pseudo_state(dot_pro).contains(PseudoState::CHECKED));
    assert_eq!(tree.state_attr(ind_pro, "data-state"), Some("checked"));
    assert_eq!(tree.state_attr(dot_pro, "data-state"), Some("checked"));

    // Group invalid propagates P::INVALID onto radio_indicator & radio_dot.
    assert!(store.set(group_invalid, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(tree.pseudo_state(ind_pro).contains(PseudoState::INVALID));
    assert!(tree.pseudo_state(dot_pro).contains(PseudoState::INVALID));
    assert_eq!(tree.state_attr(ind_pro, "data-invalid"), Some("true"));

    // Uncontrolled Int-keyed RadioGroup works identically via default_value & pointer click.
    let rg_uncontrolled = base
        .control(node(&tree, &store, &mounted, "rg_uncontrolled"))
        .unwrap();
    let opt_10 = node(&tree, &store, &mounted, "opt_10");
    let ind_10 = node(&tree, &store, &mounted, "ind_10");
    let dot_10 = node(&tree, &store, &mounted, "dot_10");
    let ind_20 = node(&tree, &store, &mounted, "ind_20");
    let dot_20 = node(&tree, &store, &mounted, "dot_20");
    assert!(tree.pseudo_state(ind_20).contains(PseudoState::CHECKED));
    assert!(tree.pseudo_state(dot_20).contains(PseudoState::CHECKED));
    assert!(!tree.pseudo_state(ind_10).contains(PseudoState::CHECKED));

    click_node(&mut base, &mut tree, &mut store, &mut mounted, opt_10);
    assert_eq!(
        base.state(rg_uncontrolled).unwrap().accepted_value(),
        &UiValue::I64(10)
    );
    assert!(tree.pseudo_state(ind_10).contains(PseudoState::CHECKED));
    assert!(tree.pseudo_state(dot_10).contains(PseudoState::CHECKED));
    assert!(!tree.pseudo_state(ind_20).contains(PseudoState::CHECKED));
    assert!(!tree.pseudo_state(dot_20).contains(PseudoState::CHECKED));
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);
}

#[test]
fn wave_d_source_and_bundle_parity_parked_and_zero_steady_state_allocations() {
    let source = r#"@fret(1)
export component Main() {
    state tab: String? = "a"
    state acc: String? = "s1"
    state open: Bool = false
    state align: String? = "left"
    state tier: String? = "pro"
    col(w: 640px, h: 480px, gap: 8px) {
        tabs(key: "tabs", value <=> tab, indicator_duration: 0) {
            stack(key: "tabs_strip", w: 240px, h: 32px) @wire(headless::Tabs::Strip) as export part strip {
                row(w: 240px, h: 32px) {
                    frame(key: "tab_a", item_key: "a", w: 80px, h: 32px) @wire(headless::Tabs::Tab) as export part tab
                    frame(key: "tab_b", item_key: "b", w: 80px, h: 32px) @wire(headless::Tabs::Tab) as export part tab
                }
                frame(key: "tab_ind", w: 0px, h: 2px, bg: #2563EB, hit: .none) @wire(headless::Tabs::Indicator) as export part indicator
            }
            col(key: "panel_a", item_key: "a", w: 240px, h: 48px) @wire(headless::Tabs::Panel) as export part panel {
                col(key: "nested_fp", w: 200px, h: 24px) @wire(headless::Tabs::Panel) as export part panel
            }
            col(key: "panel_b", item_key: "b", w: 240px, h: 48px) @wire(headless::Tabs::Panel) as export part panel
        }
        accordion(key: "acc", value <=> acc, reveal_duration: 0) {
            row(key: "acc_t1", item_key: "s1", display: .contents) @wire(headless::Accordion::Trigger) as export part trigger {
                base_button(key: "acc_b1") {
                    frame(key: "acc_b1_trig", w: 120px, h: 28px) @wire(headless::Button::Trigger) as export part trigger
                }
            }
            col(key: "acc_c1", item_key: "s1", w: 240px, h: 32px, overflow: .clip) @wire(headless::Accordion::Content) as export part content
        }
        collapsible(key: "col", open <=> open, reveal_duration: 0) {
            row(key: "col_wrap", display: .contents) @wire(headless::Collapsible::Trigger) as export part trigger {
                base_button(key: "col_btn") {
                    frame(key: "col_btn_trig", w: 120px, h: 28px) @wire(headless::Button::Trigger) as export part trigger
                }
            }
            col(key: "col_body", w: 240px, h: 32px, overflow: .clip) @wire(headless::Collapsible::Content) as export part content
        }
        toggle_group(key: "tg", value <=> align) {
            frame(key: "tg_l", item_key: "left", w: 60px, h: 28px) @wire(headless::ToggleGroup::Item) as export part item
            frame(key: "tg_r", item_key: "right", w: 60px, h: 28px) @wire(headless::ToggleGroup::Item) as export part item
        }
        radio_group(key: "rg", value <=> tier) {
            row(key: "rg_free", item_key: "free", w: 120px, h: 24px) @wire(headless::RadioGroup::Item) as export part item {
                frame(key: "rg_ind_free", size: 16px) @wire(headless::RadioGroup::RadioIndicator) as export part radio_indicator {
                    frame(key: "rg_dot_free", size: 8px) @wire(headless::RadioGroup::RadioDot) as export part radio_dot
                }
            }
            row(key: "rg_pro", item_key: "pro", w: 120px, h: 24px) @wire(headless::RadioGroup::Item) as export part item {
                frame(key: "rg_ind_pro", size: 16px) @wire(headless::RadioGroup::RadioIndicator) as export part radio_indicator {
                    frame(key: "rg_dot_pro", size: 8px) @wire(headless::RadioGroup::RadioDot) as export part radio_dot
                }
            }
        }
    }
}
"#;
    // 1. Source mount + steady-state 0 B allocation gate.
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);
    assert!(tree.is_painted(node(&tree, &store, &mounted, "nested_fp")));
    assert!(
        tree.pseudo_state(node(&tree, &store, &mounted, "rg_dot_pro"))
            .contains(PseudoState::CHECKED)
    );
    assert!(
        tree.pseudo_state(node(&tree, &store, &mounted, "acc_b1_trig"))
            .contains(PseudoState::OPEN)
    );

    // Warm up one steady-state advance cycle, then assert 0 B allocations in steady state.
    base.advance(&mut tree, &mut store, 1, Duration::from_millis(16));
    let _ = base.take_delta();
    let allocs = measure(|| {
        for frame in 2..=12 {
            base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
            base.sync_layout(&mut tree);
        }
    });
    assert_eq!(
        allocs.bytes_total, 0,
        "steady-state Wave D advance + sync_layout must allocate 0 B, got {} B ({} allocs)",
        allocs.bytes_total, allocs.count_total
    );
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);

    // 2. Compiled .fretb bundle mount parity.
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let mut b_tree = UiTree::new();
    let mut b_store = DataStore::new();
    let mut b_base = BaseRuntime::default();
    let mut b_mount = bundle
        .mount(
            "Main",
            &mut b_tree,
            &mut b_store,
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with(|options| options.capture_properties = true),
        )
        .unwrap();
    b_base
        .attach_bundle(&mut b_tree, &mut b_store, &b_mount)
        .unwrap();
    flush_bundle_all(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    let find_bundle = |tree: &UiTree, root: NodeId, key: &str| -> NodeId {
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if tree.key(id) == Some(key) {
                return id;
            }
            stack.extend(tree.children(id).iter().rev().copied());
        }
        panic!("missing bundle key `{key}`");
    };
    let b_root = b_mount.root();
    assert!(b_tree.is_painted(find_bundle(&b_tree, b_root, "nested_fp")));
    assert!(
        b_tree
            .pseudo_state(find_bundle(&b_tree, b_root, "rg_dot_pro"))
            .contains(PseudoState::CHECKED)
    );
    assert!(
        b_tree
            .pseudo_state(find_bundle(&b_tree, b_root, "acc_b1_trig"))
            .contains(PseudoState::OPEN)
    );

    // Clicking wrapped Collapsible Button in .fretb bundle toggles open -> true cleanly.
    let b_col_btn = find_bundle(&b_tree, b_root, "col_btn_trig");
    let b_col = b_base.control(find_bundle(&b_tree, b_root, "col")).unwrap();
    for event in click_events(center(&b_tree, b_col_btn)) {
        b_base.dispatch(&mut b_tree, &mut b_store, b_root, event, Default::default());
    }
    flush_bundle_all(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
    assert_eq!(
        b_base.state(b_col).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );
    assert!(b_tree.is_painted(find_bundle(&b_tree, b_root, "col_body")));
    assert_eq!(wake_demand(&b_tree, b_root), WakeDemand::Parked);
}

#[test]
fn tabs_nested_frame_panel_release_and_destroy_keep_bindings_and_children_source_and_bundle() {
    for lifecycle in ["keep", "release", "destroy"] {
        let source = format!(
            r#"@fret(1)
extern counter: Int
export component Main() {{
    state active: String? = "overview"
    col(w: 600px, h: 400px) {{
        tabs(key: "tabs_root", value <=> active, keep_lifecycle: .{lifecycle}) {{
            col(w: 600px, h: 400px, gap: 8px) {{
                row(key: "strip", h: 32px, gap: 8px) @wire(headless::Tabs::Strip) as export part strip {{
                    frame(key: "tab_overview", item_key: "overview", w: 80px, h: 32px, hit: .opaque) @wire(headless::Tabs::Tab) as export part tab
                    frame(key: "tab_billing", item_key: "billing", w: 80px, h: 32px, hit: .opaque) @wire(headless::Tabs::Tab) as export part tab
                }}
                col(key: "panel_overview", item_key: "overview", w: 400px, h: 180px) @wire(headless::Tabs::Panel) as export part panel {{
                    col(w: 360px, h: 40px) @wire(headless::Tabs::Panel) as export part panel {{
                        text(f"keyless:{{counter}}", key: "ov_keyless_txt")
                    }}
                    col(key: "ov_same_key", item_key: "overview", w: 360px, h: 40px) @wire(headless::Tabs::Panel) as export part panel {{
                        text(f"same:{{counter}}", key: "ov_same_txt")
                    }}
                }}
                col(key: "panel_billing", item_key: "billing", w: 400px, h: 180px) @wire(headless::Tabs::Panel) as export part panel {{
                    col(w: 360px, h: 40px) @wire(headless::Tabs::Panel) as export part panel {{
                        text(f"bill-keyless:{{counter}}", key: "bill_keyless_txt")
                    }}
                    col(key: "bill_same_key", item_key: "billing", w: 360px, h: 40px) @wire(headless::Tabs::Panel) as export part panel {{
                        text(f"bill-same:{{counter}}", key: "bill_same_txt")
                    }}
                }}
            }}
        }}
    }}
}}
"#
        );

        // 1. Source mount
        let mut store = DataStore::new();
        let counter = store.path("counter");
        assert!(store.set(counter, UiValue::I64(1)));
        let (mut base, mut tree, mut store, mut mounted) = mount(&source, "Main", store);
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);

        let ov_keyless = node(&tree, &store, &mounted, "ov_keyless_txt");
        let ov_same = node(&tree, &store, &mounted, "ov_same_txt");
        assert_eq!(text_of(&tree, ov_keyless).as_deref(), Some("keyless:1"));
        assert_eq!(text_of(&tree, ov_same).as_deref(), Some("same:1"));
        if lifecycle == "destroy" {
            assert!(
                find_by_key(&tree, &store, &mounted, mounted.root(), "bill_keyless_txt").is_none(),
                "inactive Destroy tab must unmount its own children"
            );
        }

        assert!(store.set(counter, UiValue::I64(2)));
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        let ov_keyless = node(&tree, &store, &mounted, "ov_keyless_txt");
        let ov_same = node(&tree, &store, &mounted, "ov_same_txt");
        assert_eq!(
            text_of(&tree, ov_keyless).as_deref(),
            Some("keyless:2"),
            "source lifecycle={lifecycle}: keyless nested FramePanel bindings must stay live on active tab"
        );
        assert_eq!(
            text_of(&tree, ov_same).as_deref(),
            Some("same:2"),
            "source lifecycle={lifecycle}: same-key nested FramePanel bindings must stay live on active tab"
        );

        let tab_billing = node(&tree, &store, &mounted, "tab_billing");
        click_node(&mut base, &mut tree, &mut store, &mut mounted, tab_billing);
        assert!(store.set(counter, UiValue::I64(3)));
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        let bill_keyless = node(&tree, &store, &mounted, "bill_keyless_txt");
        let bill_same = node(&tree, &store, &mounted, "bill_same_txt");
        assert_eq!(
            text_of(&tree, bill_keyless).as_deref(),
            Some("bill-keyless:3"),
            "source lifecycle={lifecycle}: newly active billing keyless nested panel must update"
        );
        assert_eq!(
            text_of(&tree, bill_same).as_deref(),
            Some("bill-same:3"),
            "source lifecycle={lifecycle}: newly active billing same-key nested panel must update"
        );

        // 2. Compiled .fretb bundle mount
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let mut b_tree = UiTree::new();
        let mut b_store = DataStore::new();
        let b_counter = b_store.path("counter");
        assert!(b_store.set(b_counter, UiValue::I64(10)));
        let mut b_base = BaseRuntime::default();
        let mut b_mount = bundle
            .mount(
                "Main",
                &mut b_tree,
                &mut b_store,
                BundleMountOptions::default()
                    .with_extern_paths(&[b_counter])
                    .with_tags(CONTROL_TAGS)
                    .with(|opts| opts.capture_properties = true),
            )
            .unwrap();
        b_base
            .attach_bundle(&mut b_tree, &mut b_store, &b_mount)
            .unwrap();
        flush_bundle_all(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);

        let b_root = b_mount.root();
        let b_ov_keyless = find_bundle_key(&b_tree, b_root, "ov_keyless_txt").unwrap();
        let b_ov_same = find_bundle_key(&b_tree, b_root, "ov_same_txt").unwrap();
        assert_eq!(
            text_of(&b_tree, b_ov_keyless).as_deref(),
            Some("keyless:10")
        );
        assert_eq!(text_of(&b_tree, b_ov_same).as_deref(), Some("same:10"));
        if lifecycle == "destroy" {
            assert!(
                find_bundle_key(&b_tree, b_root, "bill_keyless_txt").is_none(),
                "bundle Destroy inactive tab must unmount its own children"
            );
        }

        assert!(b_store.set(b_counter, UiValue::I64(11)));
        flush_bundle_all(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
        let b_ov_keyless = find_bundle_key(&b_tree, b_root, "ov_keyless_txt").unwrap();
        let b_ov_same = find_bundle_key(&b_tree, b_root, "ov_same_txt").unwrap();
        assert_eq!(
            text_of(&b_tree, b_ov_keyless).as_deref(),
            Some("keyless:11"),
            "bundle lifecycle={lifecycle}: keyless nested panel binding must stay active"
        );
        assert_eq!(
            text_of(&b_tree, b_ov_same).as_deref(),
            Some("same:11"),
            "bundle lifecycle={lifecycle}: same-key nested panel binding must stay active"
        );

        let b_tab_billing = find_bundle_key(&b_tree, b_root, "tab_billing").unwrap();
        click_bundle_node(
            &mut b_base,
            &mut b_tree,
            &mut b_store,
            &mut b_mount,
            b_tab_billing,
        );
        assert!(b_store.set(b_counter, UiValue::I64(12)));
        flush_bundle_all(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount);
        let b_bill_keyless = find_bundle_key(&b_tree, b_root, "bill_keyless_txt").unwrap();
        let b_bill_same = find_bundle_key(&b_tree, b_root, "bill_same_txt").unwrap();
        assert_eq!(
            text_of(&b_tree, b_bill_keyless).as_deref(),
            Some("bill-keyless:12")
        );
        assert_eq!(
            text_of(&b_tree, b_bill_same).as_deref(),
            Some("bill-same:12")
        );
    }
}

#[test]
fn wave_d_five_roots_uncontrolled_default_readonly_and_twoway_source_and_bundle() {
    let source = r#"@fret(1)
import {
    AccordionContent,
    AccordionRoot,
    AccordionSection,
    AccordionTrigger,
    CollapsibleContent,
    CollapsibleRoot,
    CollapsibleTrigger,
    RadioGroupItem,
    RadioGroupRoot,
    TabsContent,
    TabsList,
    TabsRoot,
    TabsTrigger,
    ToggleGroupItem,
    ToggleGroupRoot,
} from "@fret_ui/app"

export component Main() {
    state tw_tab: String? = "b"
    state tw_acc: String? = "s2"
    state tw_col: Bool = true
    state tw_tg: String? = "right"
    state tw_rg: String? = "pro"
    col(w: 640px, h: 900px, gap: 8dp) {
        // 1. Omitted inout -> uncontrolled non-first defaults
        TabsRoot::<String>(key: "u_tabs", default_selected: "b", indicator_duration: 0) {
            TabsList() {
                TabsTrigger(key: "u_tab_a", value: "a", label: "A")
                TabsTrigger(key: "u_tab_b", value: "b", label: "B")
            }
            TabsContent(key: "u_panel_a", value: "a") { text("A") }
            TabsContent(key: "u_panel_b", value: "b") { text("B") }
        }
        AccordionRoot::<String>(key: "u_acc", default_expanded: "s2", reveal_duration: 0) {
            AccordionSection(value: "s1") {
                AccordionTrigger(key: "u_acc_t1", label: "S1")
                AccordionContent(key: "u_acc_c1") { text("C1") }
            }
            AccordionSection(value: "s2") {
                AccordionTrigger(key: "u_acc_t2", label: "S2")
                AccordionContent(key: "u_acc_c2") { text("C2") }
            }
        }
        CollapsibleRoot(key: "u_col", default_open: true, reveal_duration: 0) {
            CollapsibleTrigger(key: "u_col_trig", label: "Details")
            CollapsibleContent(key: "u_col_content") { text("Open by default") }
        }
        ToggleGroupRoot::<String>(key: "u_tg", default_selected: "right") {
            ToggleGroupItem(key: "u_tg_l", value: "left", label: "Left")
            ToggleGroupItem(key: "u_tg_r", value: "right", label: "Right")
        }
        RadioGroupRoot::<String>(key: "u_rg", default_selected: "pro") {
            RadioGroupItem(key: "u_rg_free", value: "free", label: "Free")
            RadioGroupItem(key: "u_rg_pro", value: "pro", label: "Pro")
        }

        // 2. Read-only `:` bindings (must resist user click mutation)
        TabsRoot::<String>(key: "ro_tabs", selected: "b", indicator_duration: 0) {
            TabsList() {
                TabsTrigger(key: "ro_tab_a", value: "a", label: "A")
                TabsTrigger(key: "ro_tab_b", value: "b", label: "B")
            }
            TabsContent(value: "a") { text("A") }
            TabsContent(value: "b") { text("B") }
        }
        CollapsibleRoot(key: "ro_col", open: true, reveal_duration: 0) {
            CollapsibleTrigger(key: "ro_col_trig", label: "RO")
            CollapsibleContent(key: "ro_col_content") { text("RO") }
        }

        // 3. Two-way `<=>` bindings
        TabsRoot::<String>(key: "tw_tabs", selected <=> tw_tab, indicator_duration: 0) {
            TabsList() {
                TabsTrigger(key: "tw_tab_a", value: "a", label: "A")
                TabsTrigger(key: "tw_tab_b", value: "b", label: "B")
            }
            TabsContent(value: "a") { text("A") }
            TabsContent(value: "b") { text("B") }
        }
        AccordionRoot::<String>(key: "tw_acc", expanded <=> tw_acc, reveal_duration: 0) {
            AccordionSection(value: "s1") {
                AccordionTrigger(key: "tw_acc_t1", label: "S1")
                AccordionContent(key: "tw_acc_c1") { text("C1") }
            }
            AccordionSection(value: "s2") {
                AccordionTrigger(key: "tw_acc_t2", label: "S2")
                AccordionContent(key: "tw_acc_c2") { text("C2") }
            }
        }
        CollapsibleRoot(key: "tw_col", open <=> tw_col, reveal_duration: 0) {
            CollapsibleTrigger(key: "tw_col_trig", label: "TW")
            CollapsibleContent(key: "tw_col_content") { text("TW") }
        }
        ToggleGroupRoot::<String>(key: "tw_tg", selected <=> tw_tg) {
            ToggleGroupItem(key: "tw_tg_l", value: "left", label: "Left")
            ToggleGroupItem(key: "tw_tg_r", value: "right", label: "Right")
        }
        RadioGroupRoot::<String>(key: "tw_rg", selected <=> tw_rg) {
            RadioGroupItem(key: "tw_rg_free", value: "free", label: "Free")
            RadioGroupItem(key: "tw_rg_pro", value: "pro", label: "Pro")
        }
    }
}
"#;

    // 1. Source mount checks
    let (mut base, mut tree, mut store, mut mounted) = mount_app_source(source, DataStore::new());
    let u_tabs = base
        .control(node(&tree, &store, &mounted, "u_tabs"))
        .unwrap();
    let u_acc = base
        .control(node(&tree, &store, &mounted, "u_acc"))
        .unwrap();
    let u_col = base
        .control(node(&tree, &store, &mounted, "u_col"))
        .unwrap();
    let u_tg = base.control(node(&tree, &store, &mounted, "u_tg")).unwrap();
    let u_rg = base.control(node(&tree, &store, &mounted, "u_rg")).unwrap();
    assert_eq!(
        base.state(u_tabs).unwrap().accepted_value(),
        &UiValue::Str("b".into())
    );
    assert_eq!(
        base.state(u_acc).unwrap().accepted_value(),
        &UiValue::Str("s2".into())
    );
    assert_eq!(
        base.state(u_col).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );
    assert_eq!(
        base.state(u_tg).unwrap().accepted_value(),
        &UiValue::Str("right".into())
    );
    assert_eq!(
        base.state(u_rg).unwrap().accepted_value(),
        &UiValue::Str("pro".into())
    );

    // Uncontrolled interactive clicks mutate local state on all 5 roots.
    for key in ["u_tab_a", "u_acc_t1", "u_col_trig", "u_tg_l", "u_rg_free"] {
        let target = node(&tree, &store, &mounted, key);
        click_node(&mut base, &mut tree, &mut store, &mut mounted, target);
    }
    assert_eq!(
        base.state(u_tabs).unwrap().accepted_value(),
        &UiValue::Str("a".into())
    );
    assert_eq!(
        base.state(u_acc).unwrap().accepted_value(),
        &UiValue::Str("s1".into())
    );
    assert_eq!(
        base.state(u_col).unwrap().accepted_value(),
        &UiValue::Bool(false)
    );
    assert_eq!(
        base.state(u_tg).unwrap().accepted_value(),
        &UiValue::Str("left".into())
    );
    assert_eq!(
        base.state(u_rg).unwrap().accepted_value(),
        &UiValue::Str("free".into())
    );

    // Read-only bindings resist clicks.
    let ro_tabs = base
        .control(node(&tree, &store, &mounted, "ro_tabs"))
        .unwrap();
    let ro_col = base
        .control(node(&tree, &store, &mounted, "ro_col"))
        .unwrap();
    for key in ["ro_tab_a", "ro_col_trig"] {
        let target = node(&tree, &store, &mounted, key);
        click_node(&mut base, &mut tree, &mut store, &mut mounted, target);
    }
    assert_eq!(
        base.state(ro_tabs).unwrap().accepted_value(),
        &UiValue::Str("b".into())
    );
    assert_eq!(
        base.state(ro_col).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );

    // Two-way bindings mutate cleanly.
    let tw_tabs = base
        .control(node(&tree, &store, &mounted, "tw_tabs"))
        .unwrap();
    let tw_col = base
        .control(node(&tree, &store, &mounted, "tw_col"))
        .unwrap();
    for key in ["tw_tab_a", "tw_col_trig"] {
        let target = node(&tree, &store, &mounted, key);
        click_node(&mut base, &mut tree, &mut store, &mut mounted, target);
    }
    assert_eq!(
        base.state(tw_tabs).unwrap().accepted_value(),
        &UiValue::Str("a".into())
    );
    assert_eq!(
        base.state(tw_col).unwrap().accepted_value(),
        &UiValue::Bool(false)
    );

    // 2. Compiled .fretb bundle parity for all 5 uncontrolled defaults + read-only + two-way.
    let (mut b_base, mut b_tree, mut b_store, mut b_mount) =
        mount_app_bundle(source, DataStore::new(), &[]);
    let b_root = b_mount.root();
    let b_u_tabs = b_base
        .control(find_bundle_key(&b_tree, b_root, "u_tabs").unwrap())
        .unwrap();
    let b_u_acc = b_base
        .control(find_bundle_key(&b_tree, b_root, "u_acc").unwrap())
        .unwrap();
    let b_u_col = b_base
        .control(find_bundle_key(&b_tree, b_root, "u_col").unwrap())
        .unwrap();
    let b_u_tg = b_base
        .control(find_bundle_key(&b_tree, b_root, "u_tg").unwrap())
        .unwrap();
    let b_u_rg = b_base
        .control(find_bundle_key(&b_tree, b_root, "u_rg").unwrap())
        .unwrap();
    assert_eq!(
        b_base.state(b_u_tabs).unwrap().accepted_value(),
        &UiValue::Str("b".into())
    );
    assert_eq!(
        b_base.state(b_u_acc).unwrap().accepted_value(),
        &UiValue::Str("s2".into())
    );
    assert_eq!(
        b_base.state(b_u_col).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );
    assert_eq!(
        b_base.state(b_u_tg).unwrap().accepted_value(),
        &UiValue::Str("right".into())
    );
    assert_eq!(
        b_base.state(b_u_rg).unwrap().accepted_value(),
        &UiValue::Str("pro".into())
    );

    for key in ["u_tab_a", "u_col_trig"] {
        let target = find_bundle_key(&b_tree, b_root, key).unwrap();
        click_bundle_node(&mut b_base, &mut b_tree, &mut b_store, &mut b_mount, target);
    }
    assert_eq!(
        b_base.state(b_u_tabs).unwrap().accepted_value(),
        &UiValue::Str("a".into())
    );
    assert_eq!(
        b_base.state(b_u_col).unwrap().accepted_value(),
        &UiValue::Bool(false)
    );

    let b_ro_tabs = b_base
        .control(find_bundle_key(&b_tree, b_root, "ro_tabs").unwrap())
        .unwrap();
    let b_ro_tab_a = find_bundle_key(&b_tree, b_root, "ro_tab_a").unwrap();
    click_bundle_node(
        &mut b_base,
        &mut b_tree,
        &mut b_store,
        &mut b_mount,
        b_ro_tab_a,
    );
    assert_eq!(
        b_base.state(b_ro_tabs).unwrap().accepted_value(),
        &UiValue::Str("b".into())
    );
}

#[test]
fn tabs_root_and_tabs_close_events_pointer_delete_middle_click_and_shortcut() {
    let source = r#"@fret(1)
import {
    TabsClose,
    TabsContent,
    TabsList,
    TabsRoot,
    TabsTrigger,
} from "@fret_ui/app"

extern open_t2: Bool
extern open_t3: Bool
extern open_t4: Bool
extern open_t5: Bool
action closed(String) = "tabs.closed"
action changed(String) = "tabs.changed"

export component Main() {
    state active: String? = "t1"
    col(w: 600px, h: 420px, gap: 12px) {
        TabsRoot::<String>(key: "ctrl_tabs_root", selected: active, indicator_duration: 0) {
            on change(key) => {
                emit changed(key)
                set active = key
            }
            on close(key) => emit closed(key)
            TabsList() {
                TabsTrigger(key: "trig_t1", value: "t1", label: "One")
                if open_t2 {
                    TabsTrigger(key: "trig_t2", value: "t2", label: "Two", closable: true) {
                        fill close {
                            TabsClose(key: "close_t2", value: "t2", label: "Two")
                        }
                    }
                }
                if open_t3 {
                    TabsTrigger(key: "trig_t3", value: "t3", label: "Three", closable: true) {
                        fill close {
                            TabsClose(key: "close_t3", value: "t3", label: "Three")
                        }
                    }
                }
                if open_t4 {
                    TabsTrigger(key: "trig_t4", value: "t4", label: "Four", closable: true) {
                        fill close {
                            TabsClose(key: "close_t4", value: "t4", label: "Four")
                        }
                    }
                }
                if open_t5 {
                    TabsTrigger(key: "trig_t5", value: "t5", label: "Five", closable: true) {
                        fill close {
                            TabsClose(key: "close_t5", value: "t5", label: "Five")
                        }
                    }
                }
            }
            TabsContent(value: "t1") { text("Panel 1") }
            if open_t2 { TabsContent(value: "t2") { text("Panel 2") } }
            if open_t3 { TabsContent(value: "t3") { text("Panel 3") } }
            if open_t4 { TabsContent(value: "t4") { text("Panel 4") } }
            if open_t5 { TabsContent(value: "t5") { text("Panel 5") } }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let open_t2 = store.path("open_t2");
    let open_t3 = store.path("open_t3");
    let open_t4 = store.path("open_t4");
    let open_t5 = store.path("open_t5");
    for path in [open_t2, open_t3, open_t4, open_t5] {
        assert!(store.set(path, UiValue::Bool(true)));
    }
    let (mut base, mut tree, mut store, mut mounted) = mount_app_source(source, store);
    let root = mounted.root();
    let tabs_id = base
        .control(node(&tree, &store, &mounted, "ctrl_tabs_root"))
        .unwrap();

    let count_closed = |store: &DataStore, actions: &[UiAction], key: &str| {
        actions
            .iter()
            .filter(|a| {
                matches!(
                    a,
                    UiAction::Trigger { action, payload: Some(UiValue::Str(k)), .. }
                    if store.action_interner().resolve(*action) == Some("tabs.closed")
                        && k.as_ref() == key
                )
            })
            .count()
    };

    // Select t2 first -> fires `change("t2")` (click left side of tab well clear of TabsClose).
    let trig_t2 = node(&tree, &store, &mounted, "trig_t2");
    let trig_t2_bounds = tree.bounds(trig_t2).unwrap();
    let trig_t2_pt = [
        trig_t2_bounds.x + 8.0,
        trig_t2_bounds.y + trig_t2_bounds.height * 0.5,
    ];
    for event in click_events(trig_t2_pt) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        actions.iter().any(|a| matches!(
            a,
            UiAction::Trigger { action, payload: Some(UiValue::Str(k)), .. }
            if store.action_interner().resolve(*action) == Some("tabs.changed") && k.as_ref() == "t2"
        )),
        "expected tabs.changed(\"t2\"); got actions={actions:?}, accepted={:?}",
        base.state(tabs_id).unwrap().accepted_value(),
    );
    assert_eq!(
        base.state(tabs_id).unwrap().accepted_value(),
        &UiValue::Str("t2".into())
    );

    // 1. Primary pointer click on TabsClose fires close("t2") exactly once and restores selection cleanly.
    let close_t2 = node(&tree, &store, &mounted, "close_t2");
    let actions = click_node(&mut base, &mut tree, &mut store, &mut mounted, close_t2);
    assert_eq!(
        count_closed(&store, &actions, "t2"),
        1,
        "pointer click must emit close once: {actions:?}"
    );
    assert!(store.set(open_t2, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(find_by_key(&tree, &store, &mounted, root, "trig_t2").is_none());
    assert_eq!(
        base.state(tabs_id).unwrap().accepted_value(),
        &UiValue::Str("t3".into())
    );

    // 2. Delete key on focused closable tab t3 fires close("t3") exactly once.
    let trig_t3 = node(&tree, &store, &mounted, "trig_t3");
    assert!(tree.set_focus_in(root, trig_t3));
    let actions = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Delete,
    );
    assert_eq!(
        count_closed(&store, &actions, "t3"),
        1,
        "Delete must emit close once: {actions:?}"
    );
    assert!(store.set(open_t3, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(find_by_key(&tree, &store, &mounted, root, "trig_t3").is_none());
    assert_eq!(
        base.state(tabs_id).unwrap().accepted_value(),
        &UiValue::Str("t4".into())
    );

    // 3. Middle-click on closable tab t4 fires close("t4") exactly once.
    let trig_t4 = node(&tree, &store, &mounted, "trig_t4");
    let pt = center(&tree, trig_t4);
    for event in [
        PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, pt),
        PointerPhase::Down(PointerButton::Middle).at(PointerId::Mouse, pt),
        PointerPhase::Up(PointerButton::Middle).at(PointerId::Mouse, pt),
    ] {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        count_closed(&store, &actions, "t4"),
        1,
        "middle-click must emit close once: {actions:?}"
    );
    assert!(store.set(open_t4, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(find_by_key(&tree, &store, &mounted, root, "trig_t4").is_none());
    assert_eq!(
        base.state(tabs_id).unwrap().accepted_value(),
        &UiValue::Str("t5".into())
    );

    // 4. Close shortcut (Ctrl+W / Cmd+W) on focused tab t5 fires close("t5") exactly once and falls back to t1.
    let trig_t5 = node(&tree, &store, &mounted, "trig_t5");
    assert!(tree.set_focus_in(root, trig_t5));
    let shortcut_mods = match tree.shortcut_platform() {
        fret_core::ShortcutPlatform::MacOs => Modifiers {
            meta: true,
            ..Default::default()
        },
        _ => Modifiers {
            ctrl: true,
            ..Default::default()
        },
    };
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Character("w".into()), shortcut_mods),
            repeat: false,
        },
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        count_closed(&store, &actions, "t5"),
        1,
        "close shortcut must emit close once: {actions:?}"
    );
    assert!(store.set(open_t5, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(find_by_key(&tree, &store, &mounted, root, "trig_t5").is_none());
    assert_eq!(
        base.state(tabs_id).unwrap().accepted_value(),
        &UiValue::Str("t1".into())
    );
}

#[test]
fn wrapped_disclosure_and_toggle_group_refresh_on_child_swap_disable_hide_and_focusable_replace() {
    let source = r#"@fret(1)
extern use_alt: Bool
extern child_disabled: Bool
extern child_hidden: Bool
extern raw_focusable: Bool
export component Main() {
    state open: Bool = false
    state choice: String? = "a"
    col(w: 600px, h: 420px, gap: 12px) {
        collapsible(key: "col_root", open <=> open, reveal_duration: 0) {
            row(key: "col_wrap", display: .contents) @wire(headless::Collapsible::Trigger) as export part trigger {
                if !use_alt {
                    base_button(key: "btn_a", disabled: child_disabled, display: child_hidden ? .none : .auto) {
                        frame(key: "btn_a_trig", w: 100px, h: 32px) @wire(headless::Button::Trigger) as export part trigger { text("A") }
                    }
                } else {
                    base_button(key: "btn_b") {
                        frame(key: "btn_b_trig", w: 100px, h: 32px) @wire(headless::Button::Trigger) as export part trigger { text("B") }
                    }
                }
            }
            col(key: "col_content", w: 200px, h: 40px, overflow: .clip) @wire(headless::Collapsible::Content) as export part content {
                text("Body")
            }
        }
        toggle_group(key: "tg_root", value <=> choice) {
            row(gap: 4px) {
                row(key: "tg_a_wrap", item_key: "a", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    if !use_alt {
                        frame(
                            key: "tg_raw_1",
                            focusable: raw_focusable,
                            disabled: child_disabled,
                            display: child_hidden ? .none : .auto,
                            w: 72px,
                            h: 32px,
                            hit: .opaque,
                        ) { text("Raw 1") }
                    } else {
                        frame(key: "tg_raw_2", focusable: true, w: 72px, h: 32px, hit: .opaque) {
                            text("Raw 2")
                        }
                    }
                }
                frame(key: "tg_b", item_key: "b", w: 72px, h: 32px, hit: .opaque) @wire(headless::ToggleGroup::Item) as export part item {
                    text("B")
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let use_alt = store.path("use_alt");
    let child_disabled = store.path("child_disabled");
    let child_hidden = store.path("child_hidden");
    let raw_focusable = store.path("raw_focusable");
    assert!(store.set(use_alt, UiValue::Bool(false)));
    assert!(store.set(child_disabled, UiValue::Bool(false)));
    assert!(store.set(child_hidden, UiValue::Bool(false)));
    assert!(store.set(raw_focusable, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let col_id = base
        .control(node(&tree, &store, &mounted, "col_root"))
        .unwrap();
    let col_content = node(&tree, &store, &mounted, "col_content");
    let btn_a_trig = node(&tree, &store, &mounted, "btn_a_trig");
    let tg_raw_1 = node(&tree, &store, &mounted, "tg_raw_1");

    assert_eq!(
        tree.semantic_node(btn_a_trig).unwrap().controls.as_slice(),
        &[col_content]
    );
    assert!(tree.pseudo_state(tg_raw_1).contains(PseudoState::CHECKED));

    // 1. Disabling then re-enabling wrapped children revokes then restores delegation.
    assert!(store.set(child_disabled, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(tree.semantic_node(btn_a_trig).unwrap().controls.is_empty());
    assert!(!tree.pseudo_state(tg_raw_1).contains(PseudoState::CHECKED));

    assert!(store.set(child_disabled, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        tree.semantic_node(btn_a_trig).unwrap().controls.as_slice(),
        &[col_content]
    );
    assert!(tree.pseudo_state(tg_raw_1).contains(PseudoState::CHECKED));

    // 2. Hiding then unhiding wrapped children revokes then restores delegation.
    assert!(store.set(child_hidden, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(tree.semantic_node(btn_a_trig).unwrap().controls.is_empty());
    assert!(!tree.pseudo_state(tg_raw_1).contains(PseudoState::CHECKED));

    assert!(store.set(child_hidden, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        tree.semantic_node(btn_a_trig).unwrap().controls.as_slice(),
        &[col_content]
    );
    assert!(tree.pseudo_state(tg_raw_1).contains(PseudoState::CHECKED));

    // 3. Toggling focusable off then on for raw focusable child revokes FocusMode::All and restores cleanly.
    assert!(store.set(raw_focusable, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(tree.focus_mode(tg_raw_1), FocusMode::None);
    assert!(!tree.pseudo_state(tg_raw_1).contains(PseudoState::CHECKED));

    assert!(store.set(raw_focusable, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(tree.focus_mode(tg_raw_1), FocusMode::All);
    assert!(tree.pseudo_state(tg_raw_1).contains(PseudoState::CHECKED));

    // 4. Child swap via `if` branch transfers delegation cleanly to btn_b_trig and tg_raw_2.
    assert!(store.set(use_alt, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let btn_b_trig = node(&tree, &store, &mounted, "btn_b_trig");
    let tg_raw_2 = node(&tree, &store, &mounted, "tg_raw_2");
    assert_eq!(
        tree.semantic_node(btn_b_trig).unwrap().controls.as_slice(),
        &[col_content]
    );
    assert!(tree.pseudo_state(tg_raw_2).contains(PseudoState::CHECKED));
    click_node(&mut base, &mut tree, &mut store, &mut mounted, btn_b_trig);
    assert_eq!(
        base.state(col_id).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );
}

#[test]
fn wrapped_hold_button_in_toggle_group_preserves_checked_ready_double_confirm() {
    let source = r#"@fret(1)
export component Main() {
    state choice: String? = "a"
    col(w: 500px, h: 200px) {
        toggle_group(key: "tg", value <=> choice, allow_empty: true) {
            row(gap: 8px) {
                row(key: "wrap_a", item_key: "a", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    hold_button(key: "hb_a", hold_ms: 100) {
                        frame(key: "hb_a_trig", w: 120px, h: 32px, a11y_label: "Alpha") @wire(headless::HoldButton::Trigger) as export part trigger {
                            text("Confirm again", key: "hb_a_ready", a11y: .decorative) @wire(headless::HoldButton::HoldReady) as export part hold_ready
                        }
                    }
                }
                row(key: "wrap_b", item_key: "b", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    hold_button(key: "hb_b", hold_ms: 100) {
                        frame(key: "hb_b_trig", w: 120px, h: 32px, a11y_label: "Beta") @wire(headless::HoldButton::Trigger) as export part trigger {
                            text("Confirm again", key: "hb_b_ready", a11y: .decorative) @wire(headless::HoldButton::HoldReady) as export part hold_ready
                        }
                    }
                }
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let tg = base.control(node(&tree, &store, &mounted, "tg")).unwrap();
    let wrap_a = node(&tree, &store, &mounted, "wrap_a");
    let hb_a = node(&tree, &store, &mounted, "hb_a_trig");
    let hb_b = node(&tree, &store, &mounted, "hb_b_trig");

    // Resting initially-checked HoldButton ("a"): wrapper is CHECKED, HoldButton has pressed=true & data-pressed="true",
    // but HoldButton's own P::CHECKED MUST BE FALSE (reserved strictly for `ready`!).
    assert!(tree.pseudo_state(wrap_a).contains(PseudoState::CHECKED));
    assert!(!tree.pseudo_state(hb_a).contains(PseudoState::CHECKED));
    assert_eq!(tree.semantic_node(hb_a).unwrap().pressed, Some(true));
    assert_eq!(tree.state_attr(hb_a, "data-pressed"), Some("true"));
    assert_eq!(tree.state_attr(hb_a, "data-state"), Some("idle"));

    assert!(!tree.pseudo_state(hb_b).contains(PseudoState::CHECKED));
    assert_eq!(tree.semantic_node(hb_b).unwrap().pressed, Some(false));
    assert_eq!(tree.state_attr(hb_b, "data-pressed"), Some("false"));

    let mut frame = 0;
    // 1. First Confirm on initially-unchecked hb_b enters `ready` with P::CHECKED == true.
    assert!(tree.set_focus_in(root, hb_b));
    let confirm = InputEvent::Confirm {
        device: ActiveInputDevice::Gamepad,
        seat: SeatId::PRIMARY,
    };
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        confirm.clone(),
        Default::default(),
    );
    for _ in 0..4 {
        frame += 1;
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(tree.state_attr(hb_b, "data-state"), Some("ready"));
    assert!(tree.pseudo_state(hb_b).contains(PseudoState::CHECKED));
    assert_eq!(
        base.state(tg).unwrap().accepted_value(),
        &UiValue::Str("a".into())
    );

    // Cancel via Escape returns hb_b to idle and P::CHECKED == false without changing group.
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Escape,
    );
    assert_eq!(tree.state_attr(hb_b, "data-state"), Some("idle"));
    assert!(!tree.pseudo_state(hb_b).contains(PseudoState::CHECKED));
    assert_eq!(
        base.state(tg).unwrap().accepted_value(),
        &UiValue::Str("a".into())
    );

    // 2. First Confirm -> ready -> second Confirm commits selection "b" and clears P::CHECKED back to false.
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        confirm.clone(),
        Default::default(),
    );
    for _ in 0..4 {
        frame += 1;
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(tree.pseudo_state(hb_b).contains(PseudoState::CHECKED));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        confirm.clone(),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        base.state(tg).unwrap().accepted_value(),
        &UiValue::Str("b".into())
    );
    assert!(!tree.pseudo_state(hb_b).contains(PseudoState::CHECKED));
    assert_eq!(tree.semantic_node(hb_b).unwrap().pressed, Some(true));
    assert_eq!(tree.state_attr(hb_b, "data-pressed"), Some("true"));

    // 3. First Confirm -> ready -> second Confirm on now-checked hb_b deselects cleanly.
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        confirm.clone(),
        Default::default(),
    );
    for _ in 0..4 {
        frame += 1;
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(tree.state_attr(hb_b, "data-state"), Some("ready"));
    assert!(tree.pseudo_state(hb_b).contains(PseudoState::CHECKED));
    base.dispatch(&mut tree, &mut store, root, confirm, Default::default());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(base.state(tg).unwrap().accepted_value(), &UiValue::Null);
    assert!(!tree.pseudo_state(hb_b).contains(PseudoState::CHECKED));
    assert_eq!(tree.semantic_node(hb_b).unwrap().pressed, Some(false));

    // 4. Direct Space hold completion selects "a" and keeps P::CHECKED == false.
    assert!(tree.set_focus_in(root, hb_a));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Space),
        Default::default(),
    );
    for _ in 0..4 {
        frame += 1;
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
    }
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_up(KeyCode::Space),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        base.state(tg).unwrap().accepted_value(),
        &UiValue::Str("a".into())
    );
    assert!(!tree.pseudo_state(hb_a).contains(PseudoState::CHECKED));
    assert_eq!(tree.semantic_node(hb_a).unwrap().pressed, Some(true));
}

#[test]
fn wrapped_space_press_and_hold_cancel_on_mid_gesture_key_rebind_and_isolate_seats() {
    let source = r#"@fret(1)
extern key_slot: String
export component Main() {
    state choice: String? = null
    state acc: String? = null
    col(w: 600px, h: 360px, gap: 12px) {
        toggle_group(key: "tg", value <=> choice) {
            row(gap: 8px) {
                row(key: "tg_w1", item_key: key_slot, display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    base_button(key: "tg_b1") {
                        frame(key: "tg_b1_trig", w: 80px, h: 32px) @wire(headless::Button::Trigger) as export part trigger { text("One") }
                    }
                }
                row(key: "tg_w2", item_key: "other", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    base_button(key: "tg_b2") {
                        frame(key: "tg_b2_trig", w: 80px, h: 32px) @wire(headless::Button::Trigger) as export part trigger { text("Other") }
                    }
                }
            }
        }
        accordion(key: "acc", value <=> acc, reveal_duration: 0) {
            col {
                row(key: "acc_w1", item_key: key_slot, display: .contents) @wire(headless::Accordion::Trigger) as export part trigger {
                    hold_button(key: "acc_hb", hold_ms: 100) {
                        frame(key: "acc_hb_trig", w: 120px, h: 32px) @wire(headless::HoldButton::Trigger) as export part trigger { text("Sec") }
                    }
                }
                row(key: "acc_t2", item_key: "b", w: 120px, h: 32px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger { text("Two") }
                col(key: "acc_c1", item_key: "a", w: 200px, h: 40px) @wire(headless::Accordion::Content) as export part content
                col(key: "acc_c2", item_key: "b", w: 200px, h: 40px) @wire(headless::Accordion::Content) as export part content
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let key_slot = store.path("key_slot");
    assert!(store.set(key_slot, UiValue::Str("a".into())));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let tg = base.control(node(&tree, &store, &mounted, "tg")).unwrap();
    let acc = base.control(node(&tree, &store, &mounted, "acc")).unwrap();
    let tg_b1 = node(&tree, &store, &mounted, "tg_b1_trig");
    let tg_b2 = node(&tree, &store, &mounted, "tg_b2_trig");
    let acc_hb = node(&tree, &store, &mounted, "acc_hb_trig");

    // 1. Mid-Space key rebind ("a" -> "b") cancels Seat 1's Space press on tg_b1 while preserving Seat 2's Space press on tg_b2!
    let seat2 = SeatId(2);
    let keyboard2 = InputDeviceId(41);
    tree.set_pointer_device_seat(keyboard2, seat2);
    assert!(tree.set_focus_for_seat(root, SeatId::PRIMARY, tg_b1));
    assert!(tree.set_focus_for_seat(root, seat2, tg_b2));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Space),
        Default::default(),
    );
    base.dispatch_for_pointer(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Space),
        Default::default(),
        (Some(keyboard2), None),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // Rebind key_slot from "a" -> "b" mid-press.
    assert!(store.set(key_slot, UiValue::Str("b".into())));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // Releasing Seat 1 Space on tg_b1 must NOT commit "b"!
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_up(KeyCode::Space),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        base.state(tg).unwrap().accepted_value(),
        &UiValue::Null,
        "mid-Space item_key rebind must cancel instead of committing rebound key"
    );

    // Releasing Seat 2 Space on untouched tg_b2 MUST still commit "other"!
    base.dispatch_for_pointer(
        &mut tree,
        &mut store,
        root,
        key_up(KeyCode::Space),
        Default::default(),
        (Some(keyboard2), None),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        base.state(tg).unwrap().accepted_value(),
        &UiValue::Str("other".into()),
        "multi-seat isolation: Seat 2 Space press on unrelated wrapper must remain live"
    );

    // 2. Mid-Hold key rebind ("b" -> "a") cancels HoldButton on acc_hb without committing "a"!
    assert!(tree.set_focus_in(root, acc_hb));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Space),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, 1, Duration::from_millis(50));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(tree.state_attr(acc_hb, "data-state"), Some("holding"));

    assert!(store.set(key_slot, UiValue::Str("a".into())));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        tree.state_attr(acc_hb, "data-state"),
        Some("idle"),
        "mid-Hold item_key rebind must cancel active Hold immediately"
    );
    for frame in 2..=5 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    }
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_up(KeyCode::Space),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        base.state(acc).unwrap().accepted_value(),
        &UiValue::Null,
        "cancelled Hold after item_key rebind must never commit rebound section"
    );
}

#[test]
fn wrapped_raw_focusable_revocation_and_parent_retirement_restore_focus_mode() {
    let source = r#"@fret(1)
extern wrapped: Bool
extern show_toggle: Bool
export component Main() {
    state open: Bool = false
    state choice: String? = "a"
    col(w: 500px, h: 240px, gap: 8px) {
        collapsible(key: "col", open <=> open, reveal_duration: 0) {
            row(key: "wrap", display: wrapped ? .contents : .auto) @wire(headless::Collapsible::Trigger) as export part trigger {
                frame(key: "raw_click", focus_mode: .click, w: 100px, h: 32px, hit: .opaque) {
                    text("Click only")
                }
            }
            col(key: "content", w: 200px, h: 40px) @wire(headless::Collapsible::Content) as export part content
        }
        if show_toggle {
            toggle_group(key: "tg", value <=> choice) {
                row(key: "tg_wrap", item_key: "a", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    frame(key: "tg_raw", focus_mode: .click, w: 80px, h: 32px, hit: .opaque)
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let wrapped = store.path("wrapped");
    let show_toggle = store.path("show_toggle");
    assert!(store.set(wrapped, UiValue::Bool(true)));
    assert!(store.set(show_toggle, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let raw_click = node(&tree, &store, &mounted, "raw_click");
    let tg_raw = node(&tree, &store, &mounted, "tg_raw");
    assert_eq!(tree.focus_mode(raw_click), FocusMode::All);
    assert_eq!(tree.focus_mode(tg_raw), FocusMode::All);

    // Unwrapping Display::Contents restores original authored FocusMode::Click!
    assert!(store.set(wrapped, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        tree.focus_mode(raw_click),
        FocusMode::Click,
        "revoking wrapped raw focusable must restore original FocusMode::Click"
    );
    assert!(tree.control_semantics(raw_click).is_none());

    // Retiring parent ToggleGroup cleanly completes without leaving stale entries.
    assert!(store.set(show_toggle, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(find_by_key(&tree, &store, &mounted, mounted.root(), "tg_raw").is_none());
}

#[test]
fn foreign_trigger_inside_accordion_content_cannot_hijack_outer_accordion() {
    let source = r#"@fret(1)
extern foreign_key_1: String
extern foreign_key_2: String
export component Main() {
    state open: String? = "a"
    col(w: 500px, h: 360px) {
        accordion(key: "acc", value <=> open, collapsible: true, reveal_duration: 0) {
            col(w: 400px, gap: 4px) {
                row(key: "outer_t_a", item_key: "a", w: 240px, h: 32px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger {
                    text("Outer A")
                }
                col(key: "outer_c_a", item_key: "a", w: 380px, h: 120px) @wire(headless::Accordion::Content) as export part content {
                    row(key: "foreign_direct", item_key: foreign_key_1, focusable: true, w: 120px, h: 28px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger {
                        text("Foreign direct")
                    }
                    col(item_key: "nested_1", w: 20px, h: 4px) @wire(headless::Accordion::Content) as export part content
                    row(key: "foreign_wrap", item_key: foreign_key_2, display: .contents) @wire(headless::Accordion::Trigger) as export part trigger {
                        base_button(key: "foreign_btn") {
                            frame(key: "foreign_btn_trig", w: 120px, h: 28px, hit: .opaque) @wire(headless::Button::Trigger) as export part trigger {
                                text("Foreign wrapped")
                            }
                        }
                    }
                    col(item_key: "nested_2", w: 20px, h: 4px) @wire(headless::Accordion::Content) as export part content
                    frame(key: "inner_below", focusable: true, w: 120px, h: 24px) {
                        text("Inner below")
                    }
                }
                row(key: "outer_t_b", item_key: "b", w: 240px, h: 32px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger {
                    text("Outer B")
                }
                col(key: "outer_c_b", item_key: "b", w: 380px, h: 60px) @wire(headless::Accordion::Content) as export part content
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let foreign_key_1 = store.path("foreign_key_1");
    let foreign_key_2 = store.path("foreign_key_2");
    assert!(store.set(foreign_key_1, UiValue::Str("nested_1".into())));
    assert!(store.set(foreign_key_2, UiValue::Str("nested_2".into())));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // Rebind both nested triggers at runtime to match outer section key "a".
    assert!(store.set(foreign_key_1, UiValue::Str("a".into())));
    assert!(store.set(foreign_key_2, UiValue::Str("a".into())));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let acc = base.control(node(&tree, &store, &mounted, "acc")).unwrap();
    let foreign_direct = node(&tree, &store, &mounted, "foreign_direct");
    let foreign_btn = node(&tree, &store, &mounted, "foreign_btn_trig");

    // Foreign wrapped Button inside AccordionContent must NOT receive outer Accordion OPEN/controls!
    assert!(!tree.pseudo_state(foreign_btn).contains(PseudoState::OPEN));
    assert!(tree.semantic_node(foreign_btn).unwrap().controls.is_empty());

    // Clicking either foreign trigger must NOT collapse the outer Accordion.
    click_node(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        foreign_direct,
    );
    assert_eq!(
        base.state(acc).unwrap().accepted_value(),
        &UiValue::Str("a".into())
    );
    click_node(&mut base, &mut tree, &mut store, &mut mounted, foreign_btn);
    assert_eq!(
        base.state(acc).unwrap().accepted_value(),
        &UiValue::Str("a".into())
    );

    // Accordion End/Home and ArrowDown on foreign triggers must NOT hijack outer Accordion routing.
    let outer_t_b = node(&tree, &store, &mounted, "outer_t_b");
    assert!(tree.set_focus_in(root, foreign_direct));
    press_key(&mut base, &mut tree, &mut store, &mut mounted, KeyCode::End);
    assert_eq!(tree.focused(), Some(foreign_direct));
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Down),
    );
    assert_ne!(tree.focused(), Some(outer_t_b));

    assert!(tree.set_focus_in(root, foreign_btn));
    press_key(&mut base, &mut tree, &mut store, &mut mounted, KeyCode::End);
    assert_eq!(tree.focused(), Some(foreign_btn));
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Down),
    );
    assert_ne!(tree.focused(), Some(outer_t_b));
}

#[test]
fn radio_group_inside_disabled_container_reenables_indicator_and_dot() {
    let source = r#"@fret(1)
extern container_disabled: Bool
export component Main() {
    state plan: String? = "pro"
    col(w: 400px, h: 200px, disabled: container_disabled) {
        radio_group(key: "rg", value <=> plan) {
            row(key: "opt_pro", item_key: "pro", w: 160px, h: 28px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item {
                frame(key: "ind_pro", size: 16px) @wire(headless::RadioGroup::RadioIndicator) as export part radio_indicator {
                    frame(key: "dot_pro", size: 8px) @wire(headless::RadioGroup::RadioDot) as export part radio_dot
                }
                text("Pro")
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let container_disabled = store.path("container_disabled");
    assert!(store.set(container_disabled, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let ind_pro = node(&tree, &store, &mounted, "ind_pro");
    let dot_pro = node(&tree, &store, &mounted, "dot_pro");
    assert!(tree.pseudo_state(ind_pro).contains(PseudoState::DISABLED));
    assert!(tree.pseudo_state(dot_pro).contains(PseudoState::DISABLED));

    assert!(store.set(container_disabled, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !tree.pseudo_state(ind_pro).contains(PseudoState::DISABLED),
        "re-enabling ancestor container must clear inherited DISABLED on radio_indicator"
    );
    assert!(
        !tree.pseudo_state(dot_pro).contains(PseudoState::DISABLED),
        "re-enabling ancestor container must clear inherited DISABLED on radio_dot"
    );
    assert!(tree.pseudo_state(dot_pro).contains(PseudoState::CHECKED));
}

#[test]
fn wrapped_toggle_group_controlled_reject_cancel_external_fix_and_retry() {
    let source = r#"@fret(1)
extern choice: String?
extern ext_invalid: Bool
action req(String?) = "tg.req"
export component Main() {
    col(w: 400px, h: 120px) {
        toggle_group(key: "tg", value: choice, aria_invalid: ext_invalid) {
            on change(key: next) => emit req(next)
            row(gap: 8px) {
                row(key: "w_a", item_key: "a", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    base_button(key: "b_a") {
                        frame(key: "b_a_trig", w: 60px, h: 32px) @wire(headless::Button::Trigger) as export part trigger { text("A") }
                    }
                }
                row(key: "w_b", item_key: "b", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    base_button(key: "b_b") {
                        frame(key: "b_b_trig", w: 60px, h: 32px) @wire(headless::Button::Trigger) as export part trigger { text("B") }
                    }
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let choice = store.path("choice");
    let ext_invalid = store.path("ext_invalid");
    assert!(store.set(choice, UiValue::Str("a".into())));
    assert!(store.set(ext_invalid, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let tg = base.control(node(&tree, &store, &mounted, "tg")).unwrap();
    let b_b = node(&tree, &store, &mounted, "b_b_trig");

    // 1. Click triggers controlled edit -> host rejects -> wrapped Button immediately shows INVALID.
    click_node(&mut base, &mut tree, &mut store, &mut mounted, b_b);
    let edit_key = base.state(tg).unwrap().edit_key().expect("pending edit");
    base.acknowledge_write(
        &mut tree,
        &mut store,
        edit_key,
        WriteOutcome::Rejected(WriteRejection {
            code: "denied".into(),
            message: "denied".into(),
        }),
    );
    assert!(
        tree.pseudo_state(b_b).contains(PseudoState::INVALID),
        "rejected controlled ToggleGroup must project INVALID onto wrapped Button on the same turn"
    );

    // 2. Cancel clears INVALID immediately on the same turn (no stale 1-turn lag!).
    let tg_node = node(&tree, &store, &mounted, "tg");
    base.handle(
        &mut tree,
        &mut store,
        root,
        fret_base::ControlInput {
            target: tg_node,
            source: fret_core::ChangeSource::Programmatic,
            seat: SeatId::PRIMARY,
            event: fret_base::ControlEvent::Cancel,
        },
    );
    assert!(
        !tree.pseudo_state(b_b).contains(PseudoState::INVALID),
        "cancelling rejected edit must clear INVALID on wrapped Button immediately"
    );

    // 3. Reject again -> external host writes "b" (transitions Rejected -> Conflict with accepted "b")
    //    -> Cancel clears Conflict immediately on the same turn!
    click_node(&mut base, &mut tree, &mut store, &mut mounted, b_b);
    let edit_key = base.state(tg).unwrap().edit_key().expect("pending edit 2");
    base.acknowledge_write(
        &mut tree,
        &mut store,
        edit_key,
        WriteOutcome::Rejected(WriteRejection {
            code: "denied".into(),
            message: "denied".into(),
        }),
    );
    assert!(tree.pseudo_state(b_b).contains(PseudoState::INVALID));

    assert!(store.set(choice, UiValue::Str("b".into())));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        matches!(
            base.state(tg).unwrap().issue(),
            Some(fret_base::WriteIssue::Conflict { .. })
        ),
        "external host write during open rejected draft produces Conflict"
    );
    assert!(tree.pseudo_state(b_b).contains(PseudoState::INVALID));
    assert!(tree.pseudo_state(b_b).contains(PseudoState::CHECKED));
    base.handle(
        &mut tree,
        &mut store,
        root,
        fret_base::ControlInput {
            target: tg_node,
            source: fret_core::ChangeSource::Programmatic,
            seat: SeatId::PRIMARY,
            event: fret_base::ControlEvent::Cancel,
        },
    );
    assert!(
        !tree.pseudo_state(b_b).contains(PseudoState::INVALID),
        "clearing conflict must clear INVALID on wrapped Button on the same turn"
    );

    // 4. External aria_invalid toggle projects and clears on the same turn without 1-turn lag.
    assert!(store.set(ext_invalid, UiValue::Bool(true)));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(
        tree.pseudo_state(b_b).contains(PseudoState::INVALID),
        "external aria_invalid=true must project onto wrapped Button on the same flush"
    );
    assert!(store.set(ext_invalid, UiValue::Bool(false)));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(
        !tree.pseudo_state(b_b).contains(PseudoState::INVALID),
        "external aria_invalid=false must clear INVALID on wrapped Button on the same flush"
    );

    // 5. Retry click -> host accepts cleanly.
    let b_a = node(&tree, &store, &mounted, "b_a_trig");
    click_node(&mut base, &mut tree, &mut store, &mut mounted, b_a);
    let edit_key = base.state(tg).unwrap().edit_key().expect("retry edit");
    assert!(store.set(choice, UiValue::Str("a".into())));
    base.acknowledge_write(
        &mut tree,
        &mut store,
        edit_key,
        WriteOutcome::Accepted {
            canonical: UiValue::Str("a".into()),
            revision: 1,
        },
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!tree.pseudo_state(b_a).contains(PseudoState::INVALID));
    assert!(tree.pseudo_state(b_a).contains(PseudoState::CHECKED));
}

#[test]
fn radio_group_and_toggle_group_ignore_nested_items_and_isolate_nested_groups() {
    let source = r#"@fret(1)
export component Main() {
    state outer_rg: String? = "a"
    state inner_rg: String? = "x"
    state outer_tg: String? = "one"
    state inner_tg: String? = "i1"
    col(w: 600px, h: 480px, gap: 12px) {
        radio_group(key: "outer_rg", value <=> outer_rg) {
            col(gap: 4px) {
                row(key: "rg_a", item_key: "a", w: 300px, h: 64px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item {
                    frame(w: 20px, h: 16px) @wire(headless::RadioGroup::Item) as export part item { text("keyless", key: "rg_nested_keyless_txt") }
                    frame(key: "rg_nested_badge", w: 20px, h: 16px) @wire(headless::RadioGroup::Item) as export part item
                    frame(key: "rg_nested_same", item_key: "a", w: 20px, h: 16px) @wire(headless::RadioGroup::Item) as export part item
                    radio_group(key: "inner_rg", value <=> inner_rg) {
                        row(gap: 4px) {
                            frame(key: "irg_x", item_key: "x", w: 40px, h: 20px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item
                            frame(key: "irg_y", item_key: "y", w: 40px, h: 20px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item
                        }
                    }
                }
                row(key: "rg_b", item_key: "b", w: 300px, h: 32px, hit: .opaque) @wire(headless::RadioGroup::Item) as export part item
            }
        }
        toggle_group(key: "outer_tg", value <=> outer_tg) {
            row(gap: 8px) {
                row(key: "tg_one", item_key: "one", w: 240px, h: 64px, hit: .opaque) @wire(headless::ToggleGroup::Item) as export part item {
                    frame(key: "tg_nested_badge", w: 20px, h: 16px) @wire(headless::ToggleGroup::Item) as export part item
                    frame(key: "tg_nested_same", item_key: "one", w: 20px, h: 16px) @wire(headless::ToggleGroup::Item) as export part item
                    toggle_group(key: "inner_tg", value <=> inner_tg) {
                        row(gap: 4px) {
                            frame(key: "itg_1", item_key: "i1", w: 40px, h: 20px, hit: .opaque) @wire(headless::ToggleGroup::Item) as export part item
                            frame(key: "itg_2", item_key: "i2", w: 40px, h: 20px, hit: .opaque) @wire(headless::ToggleGroup::Item) as export part item
                        }
                    }
                }
                row(key: "tg_two", item_key: "two", w: 120px, h: 32px, hit: .opaque) @wire(headless::ToggleGroup::Item) as export part item
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let outer_rg_node = node(&tree, &store, &mounted, "outer_rg");
    let outer_tg_node = node(&tree, &store, &mounted, "outer_tg");
    let rg_a = node(&tree, &store, &mounted, "rg_a");
    let rg_b = node(&tree, &store, &mounted, "rg_b");
    let rg_nested_badge = node(&tree, &store, &mounted, "rg_nested_badge");
    let rg_nested_same = node(&tree, &store, &mounted, "rg_nested_same");
    let tg_one = node(&tree, &store, &mounted, "tg_one");
    let tg_nested_badge = node(&tree, &store, &mounted, "tg_nested_badge");
    let tg_nested_same = node(&tree, &store, &mounted, "tg_nested_same");

    assert!(
        !tree
            .pseudo_state(outer_rg_node)
            .contains(PseudoState::INVALID)
    );
    assert!(
        !tree
            .pseudo_state(outer_tg_node)
            .contains(PseudoState::INVALID)
    );
    assert_eq!(tree.semantic_node(rg_a).unwrap().size_of_set, Some(2));
    assert_eq!(tree.semantic_node(rg_b).unwrap().position_in_set, Some(2));
    assert_eq!(tree.semantic_node(tg_one).unwrap().size_of_set, Some(2));

    for nested in [
        rg_nested_badge,
        rg_nested_same,
        tg_nested_badge,
        tg_nested_same,
    ] {
        assert!(tree.control_semantics(nested).is_none());
        assert_eq!(tree.focus_mode(nested), FocusMode::None);
    }

    // Nested independent RadioGroup and ToggleGroup select cleanly without affecting outer groups.
    let irg_y = node(&tree, &store, &mounted, "irg_y");
    let itg_2 = node(&tree, &store, &mounted, "itg_2");
    let inner_rg_id = base
        .control(node(&tree, &store, &mounted, "inner_rg"))
        .unwrap();
    let inner_tg_id = base
        .control(node(&tree, &store, &mounted, "inner_tg"))
        .unwrap();
    let outer_rg_id = base.control(outer_rg_node).unwrap();
    let outer_tg_id = base.control(outer_tg_node).unwrap();
    click_node(&mut base, &mut tree, &mut store, &mut mounted, irg_y);
    click_node(&mut base, &mut tree, &mut store, &mut mounted, itg_2);
    assert_eq!(
        base.state(inner_rg_id).unwrap().accepted_value(),
        &UiValue::Str("y".into())
    );
    assert_eq!(
        base.state(inner_tg_id).unwrap().accepted_value(),
        &UiValue::Str("i2".into())
    );
    assert_eq!(
        base.state(outer_rg_id).unwrap().accepted_value(),
        &UiValue::Str("a".into())
    );
    assert_eq!(
        base.state(outer_tg_id).unwrap().accepted_value(),
        &UiValue::Str("one".into())
    );
}

#[test]
fn tabs_exited_panel_revokes_hidden_semantics_state_and_focus() {
    let source = r#"@fret(1)
extern key_b: String?
extern key_rel: String?
extern counter: Int
export component Main() {
    state active: String? = "a"
    state active_rel: String? = "r1"
    col(w: 500px, h: 420px) {
        tabs(key: "tabs", value <=> active, keep_lifecycle: .keep) {
            col {
                row(key: "strip", h: 32px) @wire(headless::Tabs::Strip) as export part strip {
                    frame(key: "tab_a", item_key: "a", w: 80px, h: 32px) @wire(headless::Tabs::Tab) as export part tab
                    frame(key: "tab_b", item_key: "b", w: 80px, h: 32px) @wire(headless::Tabs::Tab) as export part tab
                }
                col(key: "panel_a", item_key: "a", w: 300px, h: 80px) @wire(headless::Tabs::Panel) as export part panel {
                    text("A")
                }
                col(item_key: key_b, w: 300px, h: 80px) @wire(headless::Tabs::Panel) as export part panel {
                    text("Panel B body", key: "panel_b_txt")
                }
            }
        }
        tabs(key: "tabs_rel", value <=> active_rel, keep_lifecycle: .release) {
            col {
                row(key: "strip_rel", h: 32px) @wire(headless::Tabs::Strip) as export part strip {
                    frame(key: "tab_r1", item_key: "r1", w: 80px, h: 32px) @wire(headless::Tabs::Tab) as export part tab
                    frame(key: "tab_r2", item_key: "r2", w: 80px, h: 32px) @wire(headless::Tabs::Tab) as export part tab
                }
                col(item_key: key_rel, w: 300px, h: 60px) @wire(headless::Tabs::Panel) as export part panel {
                    text(f"rel:{counter}", key: "panel_r1_txt")
                }
                col(key: "panel_r2", item_key: "r2", w: 300px, h: 60px) @wire(headless::Tabs::Panel) as export part panel {
                    text("R2")
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let key_b = store.path("key_b");
    let key_rel = store.path("key_rel");
    let counter = store.path("counter");
    assert!(store.set(key_b, UiValue::Str("b".into())));
    assert!(store.set(key_rel, UiValue::Str("r1".into())));
    assert!(store.set(counter, UiValue::I64(1)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // 1. Inactive parked panel under Keep exits ownership when item_key becomes Null.
    let panel_b = tree
        .parent(node(&tree, &store, &mounted, "panel_b_txt"))
        .unwrap();
    assert!(
        !tree.is_painted(panel_b),
        "inactive owned panel must start parked/hidden"
    );
    assert_eq!(
        tree.semantic_node(panel_b).unwrap().role,
        SemanticsRole::TabPanel
    );
    assert_eq!(tree.state_attr(panel_b, "data-state"), Some("inactive"));

    assert!(store.set(key_b, UiValue::Null));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    assert!(
        tree.is_painted(panel_b),
        "panel exiting Tabs ownership must be unhidden immediately"
    );
    assert_ne!(
        tree.semantic_node(panel_b).unwrap().role,
        SemanticsRole::TabPanel,
        "panel exiting Tabs ownership must revoke Role::TabPanel"
    );
    assert_eq!(
        tree.state_attr(panel_b, "data-state"),
        None,
        "panel exiting Tabs ownership must clear data-state"
    );
    assert_eq!(tree.focus_mode(panel_b), FocusMode::None);

    // 2. Active panel under Release exits ownership when item_key becomes Null; bindings remain active.
    let panel_r1_txt = node(&tree, &store, &mounted, "panel_r1_txt");
    let panel_r1 = tree.parent(panel_r1_txt).unwrap();
    assert_eq!(
        tree.semantic_node(panel_r1).unwrap().role,
        SemanticsRole::TabPanel
    );
    assert!(store.set(key_rel, UiValue::Null));
    assert!(store.set(counter, UiValue::I64(2)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(tree.is_painted(panel_r1));
    assert_ne!(
        tree.semantic_node(panel_r1).unwrap().role,
        SemanticsRole::TabPanel
    );
    assert_eq!(tree.state_attr(panel_r1, "data-state"), None);
    assert_eq!(text_of(&tree, panel_r1_txt).as_deref(), Some("rel:2"));
}

#[test]
fn wave_d_hot_paths_zero_alloc_mid_hold_large_toggle_group_accordion_and_dirty_flush() {
    let source = r#"@fret(1)
extern ticker: Int
export component Main() {
    state choice: String? = "i1"
    state acc: String? = "s1"
    col(w: 640px, h: 640px, gap: 4px) {
        text(f"tick:{ticker}", key: "ticker_txt")
        toggle_group(key: "tg_large", value <=> choice) {
            row(gap: 2px) {
                row(key: "w1", item_key: "i1", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    hold_button(key: "hb1", hold_ms: 400) {
                        frame(key: "hb1_trig", w: 40px, h: 24px) @wire(headless::HoldButton::Trigger) as export part trigger
                    }
                }
                row(key: "w2", item_key: "i2", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    base_button(key: "b2") { frame(key: "b2_trig", w: 40px, h: 24px) @wire(headless::Button::Trigger) as export part trigger }
                }
                row(key: "w3", item_key: "i3", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    base_button(key: "b3") { frame(key: "b3_trig", w: 40px, h: 24px) @wire(headless::Button::Trigger) as export part trigger }
                }
                row(key: "w4", item_key: "i4", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    base_button(key: "b4") { frame(key: "b4_trig", w: 40px, h: 24px) @wire(headless::Button::Trigger) as export part trigger }
                }
                row(key: "w5", item_key: "i5", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    base_button(key: "b5") { frame(key: "b5_trig", w: 40px, h: 24px) @wire(headless::Button::Trigger) as export part trigger }
                }
                row(key: "w6", item_key: "i6", display: .contents) @wire(headless::ToggleGroup::Item) as export part item {
                    base_button(key: "b6") { frame(key: "b6_trig", w: 40px, h: 24px) @wire(headless::Button::Trigger) as export part trigger }
                }
            }
        }
        accordion(key: "acc_large", value <=> acc, reveal_duration: 0) {
            col {
                row(key: "a1", item_key: "s1", w: 200px, h: 20px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(item_key: "s1", w: 200px, h: 16px) @wire(headless::Accordion::Content) as export part content
                row(key: "a2", item_key: "s2", w: 200px, h: 20px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(item_key: "s2", w: 200px, h: 16px) @wire(headless::Accordion::Content) as export part content
                row(key: "a3", item_key: "s3", w: 200px, h: 20px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(item_key: "s3", w: 200px, h: 16px) @wire(headless::Accordion::Content) as export part content
                row(key: "a4", item_key: "s4", w: 200px, h: 20px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(item_key: "s4", w: 200px, h: 16px) @wire(headless::Accordion::Content) as export part content
                row(key: "a5", item_key: "s5", w: 200px, h: 20px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(item_key: "s5", w: 200px, h: 16px) @wire(headless::Accordion::Content) as export part content
                row(key: "a6", item_key: "s6", w: 200px, h: 20px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(item_key: "s6", w: 200px, h: 16px) @wire(headless::Accordion::Content) as export part content
                row(key: "a7", item_key: "s7", w: 200px, h: 20px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(item_key: "s7", w: 200px, h: 16px) @wire(headless::Accordion::Content) as export part content
                row(key: "a8", item_key: "s8", w: 200px, h: 20px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(item_key: "s8", w: 200px, h: 16px) @wire(headless::Accordion::Content) as export part content
                row(key: "a9", item_key: "s9", w: 200px, h: 20px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(item_key: "s9", w: 200px, h: 16px) @wire(headless::Accordion::Content) as export part content
                row(key: "a10", item_key: "s10", w: 200px, h: 20px, hit: .opaque) @wire(headless::Accordion::Trigger) as export part trigger
                col(item_key: "s10", w: 200px, h: 16px) @wire(headless::Accordion::Content) as export part content
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let ticker = store.path("ticker");
    assert!(store.set(ticker, UiValue::I64(0)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let hb1_trig = node(&tree, &store, &mounted, "hb1_trig");
    let a1 = node(&tree, &store, &mounted, "a1");
    let a2 = node(&tree, &store, &mounted, "a2");

    // 1. Mid-hold frames of a wrapped HoldButton inside ToggleGroup allocate 0 B!
    // Warm up one hold/cancel cycle so Core's state_attr_names has interned these progress strings.
    assert!(tree.set_focus_in(root, hb1_trig));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Space),
        Default::default(),
    );
    for frame in 1..=10 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
        base.sync_layout(&mut tree);
    }
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Escape,
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Space),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, 11, Duration::from_millis(16));
    let _ = base.take_delta();
    let mid_hold_allocs = measure(|| {
        for frame in 12..=20 {
            base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
            base.sync_layout(&mut tree);
        }
    });
    assert_eq!(
        mid_hold_allocs.bytes_total, 0,
        "mid-hold frames on wrapped HoldButton must allocate 0 B, got {} B ({} allocs)",
        mid_hold_allocs.bytes_total, mid_hold_allocs.count_total
    );
    press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Escape,
    );

    // 2. Arrow navigation on a 10-section (>8) Accordion allocates 0 B!
    assert!(tree.set_focus_in(root, a1));
    let nav_allocs = measure(|| {
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            key_down(KeyCode::Arrow(NavDirection::Down)),
            Default::default(),
        );
    });
    assert_eq!(tree.focused(), Some(a2));
    assert_eq!(
        nav_allocs.bytes_total, 0,
        "10-section Accordion arrow navigation must allocate 0 B, got {} B ({} allocs)",
        nav_allocs.bytes_total, nav_allocs.count_total
    );

    // 3. Re-projecting a >4-item wrapped ToggleGroup via steady-state ticks stays 0 B,
    //    and unrelated dirty binding flush stays settled & parked.
    let b2_trig = node(&tree, &store, &mounted, "b2_trig");
    click_node(&mut base, &mut tree, &mut store, &mut mounted, b2_trig);
    assert!(store.set(ticker, UiValue::I64(1)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let ticker_txt = node(&tree, &store, &mounted, "ticker_txt");
    assert_eq!(text_of(&tree, ticker_txt).as_deref(), Some("tick:1"));
    let _ = base.take_delta();
    let settled_allocs = measure(|| {
        for frame in 11..=16 {
            base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
            base.sync_layout(&mut tree);
        }
    });
    assert_eq!(settled_allocs.bytes_total, 0);
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);
}

#[test]
fn compound_wave_d_story_mounts_and_closes_billing_tab() {
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let manifest = r#"
[package]
name = "compound_wave_d_story_host"
version = "1.0.0"
role = "app"
entry = "src/app/compound_disclosure_and_selection.fret"

[dependencies]
"@fret_ui/app" = { path = "../registries/fret-ui-app" }
"@fret_ui/icons" = { path = "../registries/fret-ui-icons" }
"#;
    let story_bytes = std::fs::read(
        workspace.join("registries/stories/src/app/compound_disclosure_and_selection.fret"),
    )
    .expect("read compound_disclosure_and_selection.fret");
    let mut files = vec![
        ("test/fret.toml".into(), manifest.as_bytes().to_vec()),
        (
            "test/src/app/compound_disclosure_and_selection.fret".into(),
            story_bytes,
        ),
    ];
    let themes_dir = workspace.join("registries/stories/src/app/support/themes");
    for entry in std::fs::read_dir(&themes_dir).expect("read story support themes") {
        let entry = entry.unwrap();
        if entry.file_type().unwrap().is_file() {
            let name = entry.file_name().to_string_lossy().into_owned();
            files.push((
                format!("test/src/app/support/themes/{name}"),
                std::fs::read(entry.path()).unwrap(),
            ));
        }
    }
    for package in ["registries/fret-ui-app", "registries/fret-ui-icons"] {
        collect_files(&workspace, package, &mut files);
    }
    files[2..].sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let blueprint = UiBlueprint::from_package_files("test", files).expect("story blueprint");
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut base = BaseRuntime::default();
    let mut mounted = base
        .mount(
            &mut tree,
            &mut store,
            blueprint,
            "Story",
            Default::default(),
        )
        .expect("mount compound_wave_d story");
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // Clicking TabsClose on the closable Billing tab handles `on close` and removes Billing cleanly.
    let close_btn = find_by_key(&tree, &store, &mounted, mounted.root(), "tab_close")
        .expect("Billing tab_close button in compound_wave_d story");
    click_node(&mut base, &mut tree, &mut store, &mut mounted, close_btn);
    assert!(
        find_by_key(&tree, &store, &mounted, mounted.root(), "tab_close").is_none(),
        "clicking TabsClose on Billing in compound_wave_d story must remove the Billing tab"
    );
}
