use std::time::Duration;

use allocation_counter::measure;
use fret_base::{BaseRuntime, CONTROL_TAGS, DraftPhase, WriteOutcome, WriteRejection};
use fret_core::{
    ChangeSource, EditMode, EditPhase, FocusMode, InputDeviceId, InputEvent, KeyCode, KeyStroke,
    Modifiers, PointerButton, PointerId, SeatId, UiAction, UiTree,
    input::PointerPhase,
    layout::{LayoutPass, ViewportMetrics},
    semantics::{HasPopup, SemanticActionRequest, SemanticsActions, SemanticsRole},
};
use fret_data::{
    DataStore, UiValue,
    patch::MountedBlueprint,
    runtime::{BundleMountOptions, FretBundle},
};

use super::common::{center, click_events, key_down, mount};
use super::fixture::find_by_key;

fn key_down_repeat(key: KeyCode) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(key, Modifiers::default()),
        repeat: true,
    }
}

fn key_up(key: KeyCode) -> InputEvent {
    InputEvent::KeyUp {
        stroke: KeyStroke::logical(key, Modifiers::default()),
    }
}

fn trigger_names(store: &DataStore, actions: &[UiAction]) -> Vec<String> {
    actions
        .iter()
        .filter_map(|action| match action {
            UiAction::Trigger { action, .. } => {
                store.action_interner().resolve(*action).map(str::to_string)
            }
            _ => None,
        })
        .collect()
}

fn semantic_activate(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    surface: fret_core::NodeId,
    target: fret_core::NodeId,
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
            action: SemanticsActions::ACTIVATE,
            numeric: None,
        },
    )
}

fn node(
    tree: &UiTree,
    store: &DataStore,
    mounted: &MountedBlueprint,
    key: &str,
) -> fret_core::NodeId {
    find_by_key(tree, store, mounted, mounted.root(), key)
        .unwrap_or_else(|| panic!("missing node `{key}`"))
}

fn layout(tree: &mut UiTree) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([480.0, 360.0])));
}

fn flush_all(
    base: &mut fret_base::BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBlueprint,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    for _ in 0..3 {
        base.flush(tree, store, mounted).unwrap();
        let batch = store.publish_frame(tree, [&mut *mounted]).unwrap();
        actions.extend(batch.into_actions());
        base.flush(tree, store, mounted).unwrap();
        layout(tree);
        base.sync_layout(tree);
    }
    actions
}

#[test]
fn overlay_kinds_project_title_and_description_parts_without_overriding_authored_relations() {
    for (tag, expected_role) in [
        ("dialog", SemanticsRole::Dialog),
        ("alert_dialog", SemanticsRole::AlertDialog),
        ("sheet", SemanticsRole::Dialog),
        ("drawer", SemanticsRole::Dialog),
    ] {
        let controller = match tag {
            "dialog" => "Dialog",
            "alert_dialog" => "AlertDialog",
            "sheet" => "Sheet",
            "drawer" => "Drawer",
            _ => unreachable!(),
        };
        let source = format!(
            r#"@fret(1)
extern show_desc: Bool
extern hide_desc: Bool
export component Main() {{
    col(w: 480px, h: 360px) {{
        {tag}(key: "ctrl", default_open: true) {{
            col(key: "panel", w: 280px, h: 160px) @wire(headless::{controller}::Content) as export part content {{
                text("Overlay title", key: "heading") @wire(headless::{controller}::OverlayTitle) as export part overlay_title
                if show_desc {{
                    text("Overlay details", key: "desc", visible: !hide_desc) @wire(headless::{controller}::OverlayDescription) as export part overlay_description
                }}
                col {{
                    text("Nested card title", key: "card_title") as export part title
                    text("Nested card desc", key: "card_desc") as export part description
                }}
                button(key: "close_btn", w: 60px, h: 28px) @wire(headless::{controller}::Close) as export part close
            }}
        }}
    }}
}}
"#
        );
        let mut store = DataStore::new();
        let show_desc = store.path("show_desc");
        let hide_desc = store.path("hide_desc");
        assert!(store.set(show_desc, UiValue::Bool(true)));
        assert!(store.set(hide_desc, UiValue::Bool(false)));
        let (mut base, mut tree, mut store, mut mounted) = mount(&source, "Main", store);
        layout(&mut tree);
        base.sync_layout(&mut tree);

        let panel = node(&tree, &store, &mounted, "panel");
        let heading = node(&tree, &store, &mounted, "heading");
        let desc = node(&tree, &store, &mounted, "desc");
        let sem = tree.semantic_node(panel).unwrap();
        assert_eq!(sem.role, expected_role, "{tag}");
        assert_eq!(sem.labelled_by, Some(heading), "{tag}: labelled_by");
        assert_eq!(sem.described_by, Some(desc), "{tag}: described_by");

        // Hiding description clears described_by.
        assert!(store.set(hide_desc, UiValue::Bool(true)));
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        let sem = tree.semantic_node(panel).unwrap();
        assert_eq!(sem.labelled_by, Some(heading), "{tag}: title remains");
        assert_eq!(
            sem.described_by, None,
            "{tag}: hidden description must not be linked"
        );

        // Unmounting description keeps labelled_by and clears described_by.
        assert!(store.set(show_desc, UiValue::Bool(false)));
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        let sem = tree.semantic_node(panel).unwrap();
        assert_eq!(sem.labelled_by, Some(heading), "{tag}: title remains");
        assert_eq!(
            sem.described_by, None,
            "{tag}: omitted description must not be linked"
        );
    }

    // Authored labelled_by / described_by take precedence over descendant title / description parts.
    let authored_source = r#"@fret(1)
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(key: "ctrl", default_open: true) {
            col(
                key: "panel",
                w: 280px,
                h: 160px,
                labelled_by: &authored_title,
                described_by: &authored_desc,
            ) @wire(headless::Dialog::Content) as export part content {
                text &authored_title("Authored title", key: "authored_title")
                text &authored_desc("Authored desc", key: "authored_desc")
                text("Part title", key: "part_title") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                text("Part desc", key: "part_desc") @wire(headless::Dialog::OverlayDescription) as export part overlay_description
                button(key: "close_btn", w: 60px, h: 28px) @wire(headless::Dialog::Close) as export part close
            }
        }
    }
}
"#;
    let store = DataStore::new();
    let (mut base, mut tree, store, mounted) = mount(authored_source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);
    let panel = node(&tree, &store, &mounted, "panel");
    let authored_title = node(&tree, &store, &mounted, "authored_title");
    let authored_desc = node(&tree, &store, &mounted, "authored_desc");
    let sem = tree.semantic_node(panel).unwrap();
    assert_eq!(sem.labelled_by, Some(authored_title));
    assert_eq!(sem.described_by, Some(authored_desc));
}

#[test]
fn display_contents_trigger_wrapper_auto_detects_and_activates_wrapped_button() {
    let source = r#"@fret(1)
action trigger_pressed()
extern btn_disabled: Bool
extern btn_loading: Bool
component CustomButton(disabled: Bool = false, loading: Bool = false) wraps headless::Button {
    row(key: "inner_btn", w: 120px, h: 36px, disabled: disabled, loading: loading, a11y_label: "Open dialog")
        @wire(headless::Button::Trigger) as export part trigger {
        on press => emit trigger_pressed()
        text("Open dialog", key: "btn_label")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(key: "ctrl") {
            col(key: "trigger_wrap", display: .contents) @wire(headless::Dialog::Trigger) as export part trigger {
                CustomButton(disabled: btn_disabled, loading: btn_loading)
            }
            col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                text("Compound dialog", key: "heading") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                button(key: "close_btn", w: 60px, h: 28px) @wire(headless::Dialog::Close) as export part close
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let btn_disabled = store.path("btn_disabled");
    let btn_loading = store.path("btn_loading");
    assert!(store.set(btn_disabled, UiValue::Bool(false)));
    assert!(store.set(btn_loading, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);

    let ctrl_id = base.control(node(&tree, &store, &mounted, "ctrl")).unwrap();
    let wrap = node(&tree, &store, &mounted, "trigger_wrap");
    let inner_btn = node(&tree, &store, &mounted, "inner_btn");
    let panel = node(&tree, &store, &mounted, "panel");

    // Wrapper stays transparent (Box + FocusMode::None); wrapped Button gets popup semantics.
    assert_eq!(tree.focus_mode(wrap), FocusMode::None);
    assert_eq!(tree.semantic_node(wrap).unwrap().role, SemanticsRole::Box);
    let btn_sem = tree.semantic_node(inner_btn).unwrap();
    assert_eq!(btn_sem.role, SemanticsRole::Button);
    assert_eq!(btn_sem.has_popup, Some(HasPopup::Dialog));
    assert_eq!(btn_sem.controls, [panel]);

    // 1. Pointer click on wrapped Button opens dialog AND fires Button's on press.
    for event in click_events(center(&tree, inner_btn)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, ctrl_id).unwrap().presented);
    assert!(
        actions.iter().any(|action| matches!(
            action,
            UiAction::Trigger { action, .. }
                if store.action_interner().resolve(*action) == Some("trigger_pressed")
        )),
        "wrapped Button must still emit its own press action, got {actions:?}"
    );

    // Escape closes and restores focus to inner_btn.
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Escape),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, ctrl_id).unwrap().presented);
    assert_eq!(tree.focused(), Some(inner_btn));

    // 2. Enter key on focused wrapped Button opens dialog.
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Enter),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, ctrl_id).unwrap().presented);

    // Close via Escape again.
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Escape),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, ctrl_id).unwrap().presented);

    // 3. AccessKit semantic ACTIVATE on wrapped Button opens dialog.
    let sem_id = tree.semantics_id(inner_btn);
    let outcome = base.dispatch_semantic_detailed(
        &mut tree,
        &mut store,
        mounted.root(),
        SeatId::PRIMARY,
        SemanticActionRequest {
            target: inner_btn,
            semantics_id: sem_id,
            action: SemanticsActions::ACTIVATE,
            numeric: None,
        },
    );
    assert!(outcome.handled);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, ctrl_id).unwrap().presented);

    // Close via Escape.
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Escape),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, ctrl_id).unwrap().presented);

    // 4. Loading or disabled wrapped Button must NOT open dialog.
    assert!(store.set(btn_loading, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    for event in click_events(center(&tree, inner_btn)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.overlay_state(&tree, ctrl_id).unwrap().presented,
        "loading wrapped Button must not open dialog"
    );

    assert!(store.set(btn_loading, UiValue::Bool(false)));
    assert!(store.set(btn_disabled, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    for event in click_events(center(&tree, inner_btn)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.overlay_state(&tree, ctrl_id).unwrap().presented,
        "disabled wrapped Button must not open dialog"
    );
}

#[test]
fn display_contents_close_wrapper_activates_wrapped_button_and_isolates_nested_modals() {
    let source = r#"@fret(1)
action close_pressed()
extern delegate_close: Bool
component CloseBtn() wraps headless::Button {
    row(key: "wrapped_close_btn", w: 96px, h: 32px, a11y_label: "Done") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit close_pressed()
        text("Done")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(key: "outer", default_open: true, delegate_close: delegate_close) {
            col(key: "outer_panel", w: 320px, h: 220px) @wire(headless::Dialog::Content) as export part content {
                text("Outer", key: "outer_title") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                col(key: "close_wrap", display: .contents) @wire(headless::Dialog::Close) as export part close {
                    CloseBtn()
                }
                dialog(key: "inner", default_open: true) {
                    col(key: "inner_panel", w: 200px, h: 120px) @wire(headless::Dialog::Content) as export part content {
                        text("Inner", key: "inner_title") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                        col(key: "inner_close_wrap", display: .contents) @wire(headless::Dialog::Close) as export part close {
                            row(key: "inner_close_btn", w: 80px, h: 28px, a11y_label: "Close inner")
                                wraps headless::Button {
                                row(key: "inner_close_face", w: 80px, h: 28px) @wire(headless::Button::Trigger) as export part trigger {
                                    text("Close inner")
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
    // Keep nested Button cleanly defined as a helper component.
    let source = source.replace(
        r#"row(key: "inner_close_btn", w: 80px, h: 28px, a11y_label: "Close inner")
                                wraps headless::Button {
                                row(key: "inner_close_face", w: 80px, h: 28px) @wire(headless::Button::Trigger) as export part trigger {
                                    text("Close inner")
                                }
                            }"#,
        "InnerCloseBtn()",
    );
    let source = source.replace(
        "export component Main() {",
        r#"component InnerCloseBtn() wraps headless::Button {
    row(key: "inner_close_face", w: 80px, h: 28px, a11y_label: "Close inner") @wire(headless::Button::Trigger) as export part trigger {
        text("Close inner")
    }
}
export component Main() {"#,
    );
    let mut store = DataStore::new();
    let delegate_close = store.path("delegate_close");
    assert!(store.set(delegate_close, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(&source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);

    let outer = base
        .control(node(&tree, &store, &mounted, "outer"))
        .unwrap();
    let inner = base
        .control(node(&tree, &store, &mounted, "inner"))
        .unwrap();
    let close_wrap = node(&tree, &store, &mounted, "close_wrap");
    assert_eq!(tree.focus_mode(close_wrap), FocusMode::None);
    assert_eq!(
        tree.semantic_node(close_wrap).unwrap().role,
        SemanticsRole::Box
    );
    assert!(base.overlay_state(&tree, outer).unwrap().presented);
    assert!(base.overlay_state(&tree, inner).unwrap().presented);

    // Clicking inner wrapped close closes ONLY inner modal, leaving outer modal open.
    let inner_face = node(&tree, &store, &mounted, "inner_close_face");
    for event in click_events(center(&tree, inner_face)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, inner).unwrap().presented);
    assert!(base.overlay_state(&tree, outer).unwrap().presented);

    // With delegate_close: true, outer wrapped close fires Button press but does NOT auto-close.
    assert!(store.set(delegate_close, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let outer_btn = node(&tree, &store, &mounted, "wrapped_close_btn");
    for event in click_events(center(&tree, outer_btn)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, outer).unwrap().presented);
    assert!(actions.iter().any(|action| matches!(
        action,
        UiAction::Trigger { action, .. }
            if store.action_interner().resolve(*action) == Some("close_pressed")
    )));

    // With delegate_close: false, outer wrapped close closes outer modal cleanly.
    assert!(store.set(delegate_close, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    for event in click_events(center(&tree, outer_btn)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, outer).unwrap().presented);
}

#[test]
fn display_contents_trigger_wrapper_switches_cleanly_at_runtime() {
    let source = r#"@fret(1)
extern attached: Bool
component InnerBtn() wraps headless::Button {
    row(key: "inner_btn", w: 100px, h: 32px, a11y_label: "Wrapped") @wire(headless::Button::Trigger) as export part trigger {
        text("Wrapped")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(key: "ctrl") {
            row(key: "trigger_node", w: 120px, h: 32px, display: attached ? .contents : .auto, a11y_label: "Direct")
                @wire(headless::Dialog::Trigger) as export part trigger {
                if attached {
                    InnerBtn()
                } else {
                    text("Direct")
                }
            }
            col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                text("Title", key: "heading") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                button(key: "close_btn", w: 60px, h: 28px) @wire(headless::Dialog::Close) as export part close
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let attached = store.path("attached");
    assert!(store.set(attached, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);

    let trigger = node(&tree, &store, &mounted, "trigger_node");
    assert_eq!(tree.focus_mode(trigger), FocusMode::All);
    assert_eq!(
        tree.semantic_node(trigger).unwrap().role,
        SemanticsRole::Button
    );
    assert_eq!(
        tree.semantic_node(trigger).unwrap().has_popup,
        Some(HasPopup::Dialog)
    );

    // Flip to attached (display: .contents) -> wrapper clears focus/role, child button acquires popup.
    assert!(store.set(attached, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let inner_btn = node(&tree, &store, &mounted, "inner_btn");
    assert_eq!(tree.focus_mode(trigger), FocusMode::None);
    assert_eq!(
        tree.semantic_node(trigger).unwrap().role,
        SemanticsRole::Box
    );
    assert_eq!(
        tree.semantic_node(inner_btn).unwrap().has_popup,
        Some(HasPopup::Dialog)
    );

    // Flip back to direct trigger -> wrapper deterministically restores FocusMode::All & Role::Button.
    assert!(store.set(attached, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(tree.focus_mode(trigger), FocusMode::All);
    assert_eq!(
        tree.semantic_node(trigger).unwrap().role,
        SemanticsRole::Button
    );
    assert_eq!(
        tree.semantic_node(trigger).unwrap().has_popup,
        Some(HasPopup::Dialog)
    );
}

#[test]
fn uncontrolled_alert_dialog_semantic_activate_fires_click_before_closing() {
    let source = r#"@fret(1)
action confirmed()
export component Main() {
    col(w: 480px, h: 360px) {
        alert_dialog(key: "alert", default_open: true) {
            col(key: "panel", w: 280px, h: 160px) @wire(headless::AlertDialog::Content) as export part content {
                text("Delete project?", key: "heading") @wire(headless::AlertDialog::OverlayTitle) as export part overlay_title
                button(key: "cancel_btn", w: 80px, h: 32px, a11y_label: "Cancel")
                    @wire(headless::AlertDialog::SafeAction) as export part safe_action
                button(key: "confirm_btn", w: 80px, h: 32px, a11y_label: "Delete")
                    @wire(headless::AlertDialog::Close) as export part close {
                    on click => emit confirmed()
                }
            }
        }
    }
}
"#;
    let store = DataStore::new();
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);

    let alert = base
        .control(node(&tree, &store, &mounted, "alert"))
        .unwrap();
    let cancel = node(&tree, &store, &mounted, "cancel_btn");
    let confirm = node(&tree, &store, &mounted, "confirm_btn");
    assert_eq!(
        tree.focused(),
        Some(cancel),
        "AlertDialog must move initial focus to safe_action"
    );

    let sem_id = tree.semantics_id(confirm);
    let outcome = base.dispatch_semantic_detailed(
        &mut tree,
        &mut store,
        mounted.root(),
        SeatId::PRIMARY,
        SemanticActionRequest {
            target: confirm,
            semantics_id: sem_id,
            action: SemanticsActions::ACTIVATE,
            numeric: None,
        },
    );
    assert!(outcome.handled && outcome.consumed_activate);
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, alert).unwrap().presented);
    assert!(
        actions.iter().any(|action| matches!(
            action,
            UiAction::Trigger { action, .. }
                if store.action_interner().resolve(*action) == Some("confirmed")
        )),
        "semantic ACTIVATE on AlertDialog close action must deliver on click before closing, got {actions:?}"
    );
}

#[test]
fn wrapped_trigger_and_close_input_matrix_and_action_ordering() {
    // Part A: Writable dialog with wrapped TRIGGER and wrapped CLOSE Buttons.
    let source = r#"@fret(1)
action trigger_pressed()
action close_pressed()
component TriggerBtn() wraps headless::Button {
    row(key: "trig_btn", w: 110px, h: 32px, a11y_label: "Open") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit trigger_pressed()
        text("Open")
    }
}
component CloseBtn() wraps headless::Button {
    row(key: "close_btn", w: 96px, h: 32px, a11y_label: "Close") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit close_pressed()
        text("Close")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(key: "dlg") {
            col(key: "trig_wrap", display: .contents) @wire(headless::Dialog::Trigger) as export part trigger {
                TriggerBtn()
            }
            col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                text("Matrix dialog", key: "heading") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                col(key: "close_wrap", display: .contents) @wire(headless::Dialog::Close) as export part close {
                    CloseBtn()
                }
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    layout(&mut tree);
    base.sync_layout(&mut tree);

    let dlg = base.control(node(&tree, &store, &mounted, "dlg")).unwrap();
    let trig = node(&tree, &store, &mounted, "trig_btn");
    let close = node(&tree, &store, &mounted, "close_btn");

    // 1. Pointer click on TRIGGER -> opens, exact press count == 1; Pointer click on CLOSE -> closes, count == 1.
    for event in click_events(center(&tree, trig)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["trigger_pressed"]);

    for event in click_events(center(&tree, close)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, dlg).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["close_pressed"]);

    // 2. Enter on TRIGGER and Enter on CLOSE.
    assert!(tree.set_focus_in(mounted.root(), trig));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Enter),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["trigger_pressed"]);

    assert!(tree.set_focus_in(mounted.root(), close));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Enter),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, dlg).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["close_pressed"]);

    // 3. Space on TRIGGER: cancelled Space (Escape before up) must NOT open; Space down + repeat + up opens ONCE.
    assert!(tree.set_focus_in(mounted.root(), trig));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Space),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down_repeat(KeyCode::Space),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Escape),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_up(KeyCode::Space),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.overlay_state(&tree, dlg).unwrap().presented,
        "cancelled Space must not open dialog"
    );
    assert!(trigger_names(&store, &actions).is_empty());

    // Valid Space press + repeat ignored + Space keyup on TRIGGER -> opens ONCE.
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Space),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down_repeat(KeyCode::Space),
        Default::default(),
    );
    let mid_actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.overlay_state(&tree, dlg).unwrap().presented,
        "Space keydown/repeat alone must not open dialog before keyup"
    );
    assert!(trigger_names(&store, &mid_actions).is_empty());

    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_up(KeyCode::Space),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        base.overlay_state(&tree, dlg).unwrap().presented,
        "Space keyup on wrapped Button trigger must open dialog"
    );
    assert_eq!(trigger_names(&store, &actions), ["trigger_pressed"]);

    // Valid Space press + repeat ignored + Space keyup on CLOSE -> closes ONCE.
    assert!(tree.set_focus_in(mounted.root(), close));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Space),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down_repeat(KeyCode::Space),
        Default::default(),
    );
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_up(KeyCode::Space),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.overlay_state(&tree, dlg).unwrap().presented,
        "Space keyup on wrapped Button close must close dialog"
    );
    assert_eq!(trigger_names(&store, &actions), ["close_pressed"]);

    // 4. AccessKit ACTIVATE on TRIGGER and CLOSE.
    let trig_outcome = semantic_activate(&mut base, &mut tree, &mut store, mounted.root(), trig);
    assert!(trig_outcome.handled);
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["trigger_pressed"]);

    let close_outcome = semantic_activate(&mut base, &mut tree, &mut store, mounted.root(), close);
    assert!(close_outcome.handled);
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, dlg).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["close_pressed"]);

    // Part B: Exact ordering (`press` before `dismiss`) across Pointer, Enter, Space, and AccessKit ACTIVATE.
    let order_source = r#"@fret(1)
action close_pressed()
action modal_dismissed()
extern shown: Bool
component CloseBtn() wraps headless::Button {
    row(key: "close_btn", w: 96px, h: 32px, a11y_label: "Close") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit close_pressed()
        text("Close")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(key: "dlg", open: shown) {
            col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                on dismiss => emit modal_dismissed()
                text("Ordering", key: "heading") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                col(key: "close_wrap", display: .contents) @wire(headless::Dialog::Close) as export part close {
                    CloseBtn()
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let shown = store.path("shown");
    assert!(store.set(shown, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(order_source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);
    let close = node(&tree, &store, &mounted, "close_btn");

    // Pointer click ordering
    for event in click_events(center(&tree, close)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        trigger_names(&store, &actions),
        ["close_pressed", "modal_dismissed"],
        "pointer click must deliver press before dismiss"
    );

    // Enter ordering
    assert!(tree.set_focus_in(mounted.root(), close));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Enter),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        trigger_names(&store, &actions),
        ["close_pressed", "modal_dismissed"],
        "Enter must deliver press before dismiss"
    );

    // Space ordering
    assert!(tree.set_focus_in(mounted.root(), close));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Space),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_up(KeyCode::Space),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        trigger_names(&store, &actions),
        ["close_pressed", "modal_dismissed"],
        "Space keyup must deliver press before dismiss"
    );

    // AccessKit ACTIVATE ordering
    let outcome = semantic_activate(&mut base, &mut tree, &mut store, mounted.root(), close);
    assert!(outcome.handled);
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        trigger_names(&store, &actions),
        ["close_pressed", "modal_dismissed"],
        "AccessKit ACTIVATE must deliver press before dismiss"
    );
}

#[test]
fn wrapped_button_without_press_advertises_and_clears_semantic_activate() {
    let source = r#"@fret(1)
extern dlg_disabled: Bool
extern delegate_close: Bool
extern show_dlg: Bool
component SilentBtn(label: String) wraps headless::Button {
    row(w: 100px, h: 32px, a11y_label: label) @wire(headless::Button::Trigger) as export part trigger {
        text(label)
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        if show_dlg {
            dialog(key: "dlg", disabled: dlg_disabled, delegate_close: delegate_close) {
                col(key: "trig_wrap", display: .contents) @wire(headless::Dialog::Trigger) as export part trigger {
                    row(key: "trig_host") wraps headless::Button {
                        row(key: "trig_btn", w: 100px, h: 32px, a11y_label: "Open") @wire(headless::Button::Trigger) as export part trigger {
                            text("Open")
                        }
                    }
                }
                col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                    text("Silent button dialog") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                    col(key: "close_wrap", display: .contents) @wire(headless::Dialog::Close) as export part close {
                        row(key: "close_host") wraps headless::Button {
                            row(key: "close_btn", w: 100px, h: 32px, a11y_label: "Done") @wire(headless::Button::Trigger) as export part trigger {
                                text("Done")
                            }
                        }
                    }
                }
            }
        }
        SilentBtn(label: "Standalone")
    }
}
"#;
    let source = source
        .replace(
            r#"row(key: "trig_host") wraps headless::Button {
                        row(key: "trig_btn", w: 100px, h: 32px, a11y_label: "Open") @wire(headless::Button::Trigger) as export part trigger {
                            text("Open")
                        }
                    }"#,
            "OpenSilentBtn()",
        )
        .replace(
            r#"row(key: "close_host") wraps headless::Button {
                            row(key: "close_btn", w: 100px, h: 32px, a11y_label: "Done") @wire(headless::Button::Trigger) as export part trigger {
                                text("Done")
                            }
                        }"#,
            "CloseSilentBtn()",
        )
        .replace(
            "export component Main() {",
            r#"component OpenSilentBtn() wraps headless::Button {
    row(key: "trig_btn", w: 100px, h: 32px, a11y_label: "Open") @wire(headless::Button::Trigger) as export part trigger {
        text("Open")
    }
}
component CloseSilentBtn() wraps headless::Button {
    row(key: "close_btn", w: 100px, h: 32px, a11y_label: "Done") @wire(headless::Button::Trigger) as export part trigger {
        text("Done")
    }
}
export component Main() {"#,
        );
    let mut store = DataStore::new();
    let dlg_disabled = store.path("dlg_disabled");
    let delegate_close = store.path("delegate_close");
    let show_dlg = store.path("show_dlg");
    assert!(store.set(dlg_disabled, UiValue::Bool(false)));
    assert!(store.set(delegate_close, UiValue::Bool(false)));
    assert!(store.set(show_dlg, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(&source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);

    let dlg = base.control(node(&tree, &store, &mounted, "dlg")).unwrap();
    let trig = node(&tree, &store, &mounted, "trig_btn");
    let close = node(&tree, &store, &mounted, "close_btn");

    // Wrapped TRIGGER Button without on press advertises ACTIVATE; parked CLOSE does not.
    assert!(
        tree.semantic_node(trig)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE),
        "wrapped TRIGGER Button without on press must advertise ACTIVATE"
    );
    assert!(
        !tree
            .semantic_node(close)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE),
        "closed dialog's wrapped CLOSE Button without on press must not advertise ACTIVATE"
    );

    // Executing AccessKit ACTIVATE on wrapped TRIGGER opens the dialog.
    let open_res = semantic_activate(&mut base, &mut tree, &mut store, mounted.root(), trig);
    assert!(open_res.handled);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);

    // Now presented: wrapped CLOSE Button without on press advertises ACTIVATE.
    assert!(
        tree.semantic_node(close)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE),
        "presented dialog's wrapped CLOSE Button without on press must advertise ACTIVATE"
    );

    // Enabling delegate_close clears ACTIVATE on the silent wrapped CLOSE Button.
    assert!(store.set(delegate_close, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !tree
            .semantic_node(close)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE),
        "delegate_close: true must clear ACTIVATE on silent wrapped CLOSE Button"
    );

    // Restoring delegate_close: false re-advertises ACTIVATE and executes close.
    assert!(store.set(delegate_close, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        tree.semantic_node(close)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE)
    );
    let close_res = semantic_activate(&mut base, &mut tree, &mut store, mounted.root(), close);
    assert!(close_res.handled);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, dlg).unwrap().presented);
    assert!(
        !tree
            .semantic_node(close)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE),
        "closing dialog must clear ACTIVATE on silent wrapped CLOSE Button"
    );

    // Disabling dialog clears ACTIVATE on silent wrapped TRIGGER Button.
    assert!(store.set(dlg_disabled, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !tree
            .semantic_node(trig)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE),
        "disabled dialog must clear ACTIVATE on silent wrapped TRIGGER Button"
    );
}

#[test]
fn hold_button_inside_display_contents_close_requires_completion_and_respects_delegation_and_veto()
{
    let source = r#"@fret(1)
action held_delete()
action held_trigger()
extern delegate_close: Bool
extern shown: Bool
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(key: "dlg", open <=> shown, delegate_close: delegate_close) {
            col(key: "trig_wrap", display: .contents) @wire(headless::Dialog::Trigger) as export part trigger {
                hold_button(key: "trig_hold", hold_ms: 100) {
                    on press => emit held_trigger()
                    row(key: "trig_hold_face", w: 110px, h: 32px, a11y_label: "Hold open")
                        @wire(headless::HoldButton::Trigger) as export part trigger {
                        text("Hold open")
                    }
                }
            }
            col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                text("Danger zone", key: "heading") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                col(key: "close_wrap", display: .contents) @wire(headless::Dialog::Close) as export part close {
                    hold_button(key: "close_hold", hold_ms: 100) {
                        on press => emit held_delete()
                        row(key: "close_hold_face", w: 120px, h: 32px, a11y_label: "Hold to delete")
                            @wire(headless::HoldButton::Trigger) as export part trigger {
                            text("Hold to delete")
                        }
                    }
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let shown = store.path("shown");
    let delegate_close = store.path("delegate_close");
    assert!(store.set(shown, UiValue::Bool(false)));
    assert!(store.set(delegate_close, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);

    let dlg = base.control(node(&tree, &store, &mounted, "dlg")).unwrap();
    let trig_face = node(&tree, &store, &mounted, "trig_hold_face");
    let close_face = node(&tree, &store, &mounted, "close_hold_face");
    let panel = node(&tree, &store, &mounted, "panel");
    let mut frame = 1u64;

    // 1. Short click on HoldButton inside TRIGGER wrapper must NOT open; full hold completion
    // emits held_trigger and proposes open = true cleanly.
    for event in click_events(center(&tree, trig_face)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(trigger_names(&store, &actions).is_empty());
    assert!(!base.overlay_state(&tree, dlg).unwrap().presented);
    assert!(base.state(dlg).unwrap().edit_key().is_none());

    assert!(tree.set_focus_in(mounted.root(), trig_face));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Space),
        Default::default(),
    );
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["held_trigger"]);
    let open_key = actions
        .iter()
        .find(|action| {
            matches!(
                action,
                UiAction::SetPath {
                    phase: EditPhase::Commit,
                    mode: EditMode::Absolute(UiValue::Bool(true)),
                    ..
                }
            )
        })
        .and_then(|action| base.edit_key_for_action(action))
        .expect("HoldButton completion inside TRIGGER wrapper must propose controlled open");
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_up(KeyCode::Space),
        Default::default(),
    );

    // Accept the controlled open proposal to present the dialog.
    let open_rev = store.revision(shown).unwrap() + 1;
    assert!(store.set(shown, UiValue::Bool(true)));
    assert!(base.acknowledge_write(
        &mut tree,
        &mut store,
        open_key,
        WriteOutcome::Accepted {
            canonical: UiValue::Bool(true),
            revision: open_rev,
        },
    ));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);
    let opening = tree.layer_open_generation(panel).unwrap();

    // 2. Raw short pointer click on HoldButton inside CLOSE must NOT close.
    for event in click_events(center(&tree, close_face)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(trigger_names(&store, &actions).is_empty());
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);
    assert!(base.state(dlg).unwrap().edit_key().is_none());

    // 3. Early release / PointerCancel during hold must NOT close.
    let pt = center(&tree, close_face);
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(40));
    frame += 1;
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(trigger_names(&store, &actions).is_empty());
    assert!(base.state(dlg).unwrap().edit_key().is_none());
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);

    // 4. With delegate_close: true, full hold completion fires held_delete ONCE and does NOT propose close.
    assert!(store.set(delegate_close, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(tree.set_focus_in(mounted.root(), close_face));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Space),
        Default::default(),
    );
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["held_delete"]);
    assert!(
        base.state(dlg).unwrap().edit_key().is_none(),
        "delegate_close: true must prevent HoldButton close from proposing open=false"
    );
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_up(KeyCode::Space),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // 5. With delegate_close: false, full hold completion fires held_delete ONCE and proposes close;
    // controlled veto keeps modal presented with the same opening!
    assert!(store.set(delegate_close, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(tree.set_focus_in(mounted.root(), close_face));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Space),
        Default::default(),
    );
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["held_delete"]);
    let close_key = actions
        .iter()
        .find(|action| {
            matches!(
                action,
                UiAction::SetPath {
                    phase: EditPhase::Commit,
                    mode: EditMode::Absolute(UiValue::Bool(false)),
                    ..
                }
            )
        })
        .and_then(|action| base.edit_key_for_action(action))
        .expect("HoldButton completion must propose controlled close");
    assert!(base.acknowledge_write(
        &mut tree,
        &mut store,
        close_key,
        WriteOutcome::Rejected(WriteRejection {
            code: "veto".into(),
            message: "Stay open".into(),
        }),
    ));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);
    assert_eq!(tree.layer_open_generation(panel), Some(opening));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_up(KeyCode::Space),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // 6. AccessKit semantic ACTIVATE two-step confirm_hold: 1st arms, advance readies, 2nd fires & closes!
    let first = semantic_activate(&mut base, &mut tree, &mut store, mounted.root(), close_face);
    assert!(first.handled && first.consumed_activate);
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    let ready_actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        trigger_names(&store, &ready_actions).is_empty(),
        "confirm hold must wait for second ACTIVATE before firing or closing"
    );
    assert!(
        !ready_actions
            .iter()
            .any(|action| matches!(action, UiAction::SetPath { .. })),
        "confirm hold must not propose close before second ACTIVATE"
    );
    assert_eq!(
        base.state(dlg).unwrap().draft_phase(),
        Some(DraftPhase::Editing)
    );

    let second = semantic_activate(&mut base, &mut tree, &mut store, mounted.root(), close_face);
    assert!(second.handled && second.consumed_activate);
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["held_delete"]);
    let close_key = actions
        .iter()
        .find(|action| {
            matches!(
                action,
                UiAction::SetPath {
                    phase: EditPhase::Commit,
                    mode: EditMode::Absolute(UiValue::Bool(false)),
                    ..
                }
            )
        })
        .and_then(|action| base.edit_key_for_action(action))
        .expect("second semantic ACTIVATE on HoldButton must propose close");
    let next_rev = store.revision(shown).unwrap() + 1;
    assert!(store.set(shown, UiValue::Bool(false)));
    assert!(base.acknowledge_write(
        &mut tree,
        &mut store,
        close_key,
        WriteOutcome::Accepted {
            canonical: UiValue::Bool(false),
            revision: next_rev,
        },
    ));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, dlg).unwrap().presented);
}

#[test]
fn read_only_modal_has_exit_rejects_non_activatable_wrapped_close_candidates() {
    // Part A: Read-only modal with on dismiss + non-focusable text vs loading/disabled/read_only Button.
    let source = r#"@fret(1)
action modal_dismissed()
extern show_btn: Bool
extern btn_disabled: Bool
extern btn_loading: Bool
extern btn_ro: Bool
component GuardedClose(disabled: Bool, loading: Bool, ro: Bool) wraps headless::Button {
    row(
        key: "close_btn",
        w: 96px,
        h: 32px,
        disabled: disabled,
        loading: loading,
        read_only: ro,
        a11y_label: "Close",
    ) @wire(headless::Button::Trigger) as export part trigger {
        text("Close")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(
            key: "dlg",
            open: true,
            dismiss_on_escape: false,
            dismiss_on_backdrop: false,
        ) {
            col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                on dismiss => emit modal_dismissed()
                text("Guarded modal") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                col(key: "close_wrap", display: .contents) @wire(headless::Dialog::Close) as export part close {
                    col(key: "non_focusable_box", w: 40px, h: 20px) {
                        text("Not a button")
                    }
                    if show_btn {
                        GuardedClose(disabled: btn_disabled, loading: btn_loading, ro: btn_ro)
                    }
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let show_btn = store.path("show_btn");
    let btn_disabled = store.path("btn_disabled");
    let btn_loading = store.path("btn_loading");
    let btn_ro = store.path("btn_ro");
    assert!(store.set(show_btn, UiValue::Bool(false)));
    assert!(store.set(btn_disabled, UiValue::Bool(true)));
    assert!(store.set(btn_loading, UiValue::Bool(false)));
    assert!(store.set(btn_ro, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);

    let dlg = base.control(node(&tree, &store, &mounted, "dlg")).unwrap();
    assert!(
        !base.overlay_state(&tree, dlg).unwrap().presented,
        "non-focusable col/text inside Display::Contents CLOSE must NOT satisfy has_exit"
    );

    // Disabled Button inside CLOSE -> still parked.
    assert!(store.set(show_btn, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.overlay_state(&tree, dlg).unwrap().presented,
        "disabled wrapped Button must NOT satisfy has_exit"
    );

    // Loading Button inside CLOSE -> still parked.
    assert!(store.set(btn_disabled, UiValue::Bool(false)));
    assert!(store.set(btn_loading, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.overlay_state(&tree, dlg).unwrap().presented,
        "loading wrapped Button must NOT satisfy has_exit"
    );

    // Read-only Button inside CLOSE -> still parked.
    assert!(store.set(btn_loading, UiValue::Bool(false)));
    assert!(store.set(btn_ro, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.overlay_state(&tree, dlg).unwrap().presented,
        "read_only wrapped Button must NOT satisfy has_exit"
    );

    // Enabled, non-loading, editable Button -> presents immediately AND delegates dismiss on click!
    assert!(store.set(btn_ro, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        base.overlay_state(&tree, dlg).unwrap().presented,
        "enabling wrapped CLOSE Button must immediately present read-only modal"
    );

    let close_btn = node(&tree, &store, &mounted, "close_btn");
    for event in click_events(center(&tree, close_btn)) {
        base.dispatch(
            &mut tree,
            &mut store,
            mounted.root(),
            event,
            Default::default(),
        );
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["modal_dismissed"]);

    // Part B: Read-only modal with NO on dismiss and NO on press on wrapped Button -> parked (no exit route).
    let no_route_source = r#"@fret(1)
component SilentClose() wraps headless::Button {
    row(key: "close_btn", w: 96px, h: 32px, a11y_label: "Close") @wire(headless::Button::Trigger) as export part trigger {
        text("Close")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(
            key: "dlg",
            open: true,
            dismiss_on_escape: false,
            dismiss_on_backdrop: false,
        ) {
            col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                text("Trapped") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                col(key: "close_wrap", display: .contents) @wire(headless::Dialog::Close) as export part close {
                    SilentClose()
                }
            }
        }
    }
}
"#;
    let (mut base, mut tree, store, mounted) = mount(no_route_source, "Main", DataStore::new());
    layout(&mut tree);
    base.sync_layout(&mut tree);
    let dlg = base.control(node(&tree, &store, &mounted, "dlg")).unwrap();
    assert!(
        !base.overlay_state(&tree, dlg).unwrap().presented,
        "wrapped Button with neither press nor dismiss route must NOT present a read-only modal"
    );
}

#[test]
fn ancestor_visibility_toggle_updates_overlay_title_and_description_relations() {
    let source = r#"@fret(1)
extern show_title_group: Bool
extern show_desc_group: Bool
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(key: "dlg", default_open: true) {
            col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                col(key: "title_group", visible: show_title_group) {
                    col {
                        text("Dialog Heading", key: "heading") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                    }
                }
                col(key: "desc_group", visible: show_desc_group) {
                    col {
                        text("Dialog Details", key: "desc") @wire(headless::Dialog::OverlayDescription) as export part overlay_description
                    }
                }
                button(key: "close_btn", w: 60px, h: 28px) @wire(headless::Dialog::Close) as export part close
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let show_title = store.path("show_title_group");
    let show_desc = store.path("show_desc_group");
    assert!(store.set(show_title, UiValue::Bool(true)));
    assert!(store.set(show_desc, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);

    let panel = node(&tree, &store, &mounted, "panel");
    let heading = node(&tree, &store, &mounted, "heading");
    let desc = node(&tree, &store, &mounted, "desc");
    assert_eq!(
        tree.semantic_node(panel).unwrap().labelled_by,
        Some(heading)
    );
    assert_eq!(tree.semantic_node(panel).unwrap().described_by, Some(desc));

    // Hiding ancestor of title clears labelled_by while keeping described_by.
    assert!(store.set(show_title, UiValue::Bool(false)));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert_eq!(tree.semantic_node(panel).unwrap().labelled_by, None);
    assert_eq!(tree.semantic_node(panel).unwrap().described_by, Some(desc));

    // Hiding ancestor of description clears described_by too.
    assert!(store.set(show_desc, UiValue::Bool(false)));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert_eq!(tree.semantic_node(panel).unwrap().labelled_by, None);
    assert_eq!(tree.semantic_node(panel).unwrap().described_by, None);

    // Restoring both ancestors restores both labelled_by and described_by.
    assert!(store.set(show_title, UiValue::Bool(true)));
    assert!(store.set(show_desc, UiValue::Bool(true)));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert_eq!(
        tree.semantic_node(panel).unwrap().labelled_by,
        Some(heading)
    );
    assert_eq!(tree.semantic_node(panel).unwrap().described_by, Some(desc));
}

#[test]
fn nested_tooltip_trigger_wrapper_does_not_shadow_outer_dialog_semantics() {
    let source = r#"@fret(1)
component SilentTrigger() wraps headless::Button {
    row(key: "inner_btn", w: 110px, h: 32px, a11y_label: "Settings") @wire(headless::Button::Trigger) as export part trigger {
        text("Settings")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(key: "dlg") {
            col(key: "dlg_trig_wrap", display: .contents) @wire(headless::Dialog::Trigger) as export part trigger {
                tooltip(key: "tip", trigger_wrapper: true, delay_ms: 0) {
                    col(key: "tip_trig_wrap", display: .contents) @wire(headless::Tooltip::Trigger) as export part trigger {
                        SilentTrigger()
                    }
                    col(key: "tip_panel", w: 140px, h: 32px) @wire(headless::Tooltip::Content) as export part content {
                        text("Open settings")
                    }
                }
            }
            col(key: "dlg_panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                text("Settings", key: "heading") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                button(key: "close_btn", w: 60px, h: 28px) @wire(headless::Dialog::Close) as export part close
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    layout(&mut tree);
    base.sync_layout(&mut tree);

    let dlg = base.control(node(&tree, &store, &mounted, "dlg")).unwrap();
    let tip = base.control(node(&tree, &store, &mounted, "tip")).unwrap();
    let inner_btn = node(&tree, &store, &mounted, "inner_btn");
    let dlg_panel = node(&tree, &store, &mounted, "dlg_panel");
    let tip_panel = node(&tree, &store, &mounted, "tip_panel");

    // Outer Dialog popup semantics and ACTIVATE must survive inner Tooltip wrapper.
    let sem = tree.semantic_node(inner_btn).unwrap();
    assert_eq!(sem.has_popup, Some(HasPopup::Dialog));
    assert_eq!(sem.controls, [dlg_panel]);
    assert!(sem.actions.contains(SemanticsActions::ACTIVATE));

    // Hovering inner_btn shows Tooltip and adds described_by without losing Dialog popup semantics.
    let btn_center = center(&tree, inner_btn);
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, btn_center),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, 1, Duration::from_millis(50));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, tip).unwrap().presented);

    let sem = tree.semantic_node(inner_btn).unwrap();
    assert_eq!(sem.has_popup, Some(HasPopup::Dialog));
    assert_eq!(sem.controls, [dlg_panel]);
    assert_eq!(sem.described_by, Some(tip_panel));
    assert!(sem.actions.contains(SemanticsActions::ACTIVATE));

    // Activating inner_btn opens the outer Dialog cleanly.
    let outcome = semantic_activate(&mut base, &mut tree, &mut store, mounted.root(), inner_btn);
    assert!(outcome.handled);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);
}

#[test]
fn delegated_dismiss_only_semantic_activate_on_direct_close_and_safe_action_reports_handled() {
    let source = r#"@fret(1)
action modal_dismissed()
export component Main() {
    col(w: 480px, h: 360px) {
        alert_dialog(key: "alert", open: true) {
            col(key: "panel", w: 280px, h: 160px) @wire(headless::AlertDialog::Content) as export part content {
                on dismiss => emit modal_dismissed()
                text("Confirm?") @wire(headless::AlertDialog::OverlayTitle) as export part overlay_title
                button(key: "safe_btn", w: 80px, h: 32px, a11y_label: "Cancel")
                    @wire(headless::AlertDialog::SafeAction) as export part safe_action
                button(key: "close_btn", w: 80px, h: 32px, a11y_label: "Dismiss")
                    @wire(headless::AlertDialog::Close) as export part close
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    layout(&mut tree);
    base.sync_layout(&mut tree);

    for key in ["close_btn", "safe_btn"] {
        let target = node(&tree, &store, &mounted, key);
        let outcome = semantic_activate(&mut base, &mut tree, &mut store, mounted.root(), target);
        assert!(
            outcome.handled && outcome.consumed_activate && outcome.edit_key.is_none(),
            "{key}: delegated dismiss-only ACTIVATE must report handled=true, consumed_activate=true, got {outcome:?}"
        );
        let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        assert_eq!(trigger_names(&store, &actions), ["modal_dismissed"]);
    }
}

#[test]
fn controlled_veto_preserves_opening_focus_and_two_seat_interleaving_is_safe() {
    const SECONDARY: SeatId = SeatId(2);
    const DEVICE_B: InputDeviceId = InputDeviceId(99);

    let source = r#"@fret(1)
action close_pressed()
extern shown: Bool
component CloseBtn() wraps headless::Button {
    row(key: "close_btn", w: 96px, h: 32px, a11y_label: "Close") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit close_pressed()
        text("Close")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(key: "dlg", open <=> shown) {
            col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                text("Controlled", key: "heading") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                col(key: "close_wrap", display: .contents) @wire(headless::Dialog::Close) as export part close {
                    CloseBtn()
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let shown = store.path("shown");
    assert!(store.set(shown, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);
    tree.set_pointer_device_seat(DEVICE_B, SECONDARY);

    let dlg = base.control(node(&tree, &store, &mounted, "dlg")).unwrap();
    let panel = node(&tree, &store, &mounted, "panel");
    let close_btn = node(&tree, &store, &mounted, "close_btn");
    let opening = tree.layer_open_generation(panel).unwrap();
    assert!(tree.set_focus_in(mounted.root(), close_btn));

    // 1. Controlled veto preserves presented, opening generation, and focus.
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Enter),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["close_pressed"]);
    let key = actions
        .iter()
        .find(|action| {
            matches!(
                action,
                UiAction::SetPath {
                    phase: EditPhase::Commit,
                    mode: EditMode::Absolute(UiValue::Bool(false)),
                    ..
                }
            )
        })
        .and_then(|action| base.edit_key_for_action(action))
        .expect("controlled close proposal");
    assert!(base.acknowledge_write(
        &mut tree,
        &mut store,
        key,
        WriteOutcome::Rejected(WriteRejection {
            code: "veto".into(),
            message: "Stay open".into(),
        }),
    ));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);
    assert_eq!(tree.layer_open_generation(panel), Some(opening));
    assert_eq!(tree.focused(), Some(close_btn));

    // 2. Two-seat interleaving: Primary seat arms Space press on wrapped close button;
    // Secondary seat Escape/Space release cannot cancel or hijack Primary seat's press.
    assert!(tree.set_focus_for_seat(mounted.root(), SECONDARY, close_btn));
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_down(KeyCode::Space),
        Default::default(),
    );
    base.dispatch_for_pointer(
        &mut tree,
        &mut store,
        mounted.root(),
        key_up(KeyCode::Space),
        Default::default(),
        (Some(DEVICE_B), None),
    );
    let mid_actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        trigger_names(&store, &mid_actions).is_empty(),
        "secondary seat keyup must not fire primary seat's Space press"
    );
    assert!(
        !mid_actions
            .iter()
            .any(|action| matches!(action, UiAction::SetPath { .. })),
        "secondary seat keyup must not propose close"
    );
    assert_eq!(
        base.state(dlg).unwrap().draft_phase(),
        Some(DraftPhase::Editing)
    );

    // Primary seat completes Space keyup -> proposes close owned by SeatId::PRIMARY!
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        key_up(KeyCode::Space),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["close_pressed"]);
    let close_key = actions
        .iter()
        .find(|action| {
            matches!(
                action,
                UiAction::SetPath {
                    source_kind: ChangeSource::Keyboard,
                    phase: EditPhase::Commit,
                    mode: EditMode::Absolute(UiValue::Bool(false)),
                    ..
                }
            )
        })
        .and_then(|action| base.edit_key_for_action(action))
        .expect("primary seat Space keyup must propose close");
    assert_eq!(close_key.seat, SeatId::PRIMARY);
    let next_rev = store.revision(shown).unwrap() + 1;
    assert!(store.set(shown, UiValue::Bool(false)));
    assert!(base.acknowledge_write(
        &mut tree,
        &mut store,
        close_key,
        WriteOutcome::Accepted {
            canonical: UiValue::Bool(false),
            revision: next_rev,
        },
    ));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, dlg).unwrap().presented);
}

#[test]
fn compound_overlay_source_and_fretb_bundle_mount_parity() {
    let source = r#"@fret(1)
action trigger_pressed()
action close_pressed()
component TriggerBtn() wraps headless::Button {
    row(key: "trig_btn", w: 110px, h: 32px, a11y_label: "Open") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit trigger_pressed()
        text("Open")
    }
}
component CloseBtn() wraps headless::Button {
    row(key: "close_btn", w: 96px, h: 32px, a11y_label: "Close") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit close_pressed()
        text("Close")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(key: "dlg") {
            col(key: "trig_wrap", display: .contents) @wire(headless::Dialog::Trigger) as export part trigger {
                TriggerBtn()
            }
            col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                text("Parity heading", key: "heading") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                text("Parity details", key: "desc") @wire(headless::Dialog::OverlayDescription) as export part overlay_description
                col(key: "close_wrap", display: .contents) @wire(headless::Dialog::Close) as export part close {
                    CloseBtn()
                }
            }
        }
    }
}
"#;

    // 1. Source mount run.
    let (mut src_base, mut src_tree, mut src_store, mut src_mount) =
        mount(source, "Main", DataStore::new());
    layout(&mut src_tree);
    src_base.sync_layout(&mut src_tree);
    let src_dlg = src_base
        .control(node(&src_tree, &src_store, &src_mount, "dlg"))
        .unwrap();
    let src_trig = node(&src_tree, &src_store, &src_mount, "trig_btn");
    let src_close = node(&src_tree, &src_store, &src_mount, "close_btn");
    let src_panel = node(&src_tree, &src_store, &src_mount, "panel");
    let src_heading = node(&src_tree, &src_store, &src_mount, "heading");
    let src_desc = node(&src_tree, &src_store, &src_mount, "desc");

    let src_trig_sem = src_tree.semantic_node(src_trig).unwrap();
    assert_eq!(src_trig_sem.has_popup, Some(HasPopup::Dialog));
    assert_eq!(src_trig_sem.controls, [src_panel]);
    assert!(src_trig_sem.actions.contains(SemanticsActions::ACTIVATE));

    assert!(src_tree.set_focus_in(src_mount.root(), src_trig));
    src_base.dispatch(
        &mut src_tree,
        &mut src_store,
        src_mount.root(),
        key_down(KeyCode::Space),
        Default::default(),
    );
    src_base.dispatch(
        &mut src_tree,
        &mut src_store,
        src_mount.root(),
        key_up(KeyCode::Space),
        Default::default(),
    );
    let src_open_actions = flush_all(&mut src_base, &mut src_tree, &mut src_store, &mut src_mount);
    assert!(
        src_base
            .overlay_state(&src_tree, src_dlg)
            .unwrap()
            .presented
    );
    assert_eq!(
        src_tree.semantic_node(src_panel).unwrap().labelled_by,
        Some(src_heading)
    );
    assert_eq!(
        src_tree.semantic_node(src_panel).unwrap().described_by,
        Some(src_desc)
    );

    assert!(src_tree.set_focus_in(src_mount.root(), src_close));
    src_base.dispatch(
        &mut src_tree,
        &mut src_store,
        src_mount.root(),
        key_down(KeyCode::Space),
        Default::default(),
    );
    src_base.dispatch(
        &mut src_tree,
        &mut src_store,
        src_mount.root(),
        key_up(KeyCode::Space),
        Default::default(),
    );
    let src_close_actions = flush_all(&mut src_base, &mut src_tree, &mut src_store, &mut src_mount);
    assert!(
        !src_base
            .overlay_state(&src_tree, src_dlg)
            .unwrap()
            .presented
    );

    // 2. Verified .fretb bundle mount run.
    let bundle = FretBundle::compile_single_module(source).expect("compile .fretb bundle");
    let mut b_tree = UiTree::new();
    let mut b_store = DataStore::new();
    let mut b_base = BaseRuntime::default();
    let mut b_mount = bundle
        .mount(
            "Main",
            &mut b_tree,
            &mut b_store,
            BundleMountOptions::default()
                .with_actions(&["trigger_pressed", "close_pressed"])
                .with_tags(CONTROL_TAGS),
        )
        .expect("mount .fretb bundle");
    b_base
        .attach_bundle(&mut b_tree, &mut b_store, &b_mount)
        .expect("attach bundle");
    b_base
        .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
        .unwrap();
    layout(&mut b_tree);
    b_base.sync_layout(&mut b_tree);

    let b_root = b_mount.root();
    let b_dlg = b_base
        .control(b_tree.find_by_key(b_root, "dlg").unwrap())
        .unwrap();
    let b_trig = b_tree.find_by_key(b_root, "trig_btn").unwrap();
    let b_close = b_tree.find_by_key(b_root, "close_btn").unwrap();
    let b_panel = b_tree.find_by_key(b_root, "panel").unwrap();
    let b_heading = b_tree.find_by_key(b_root, "heading").unwrap();
    let b_desc = b_tree.find_by_key(b_root, "desc").unwrap();

    let b_trig_sem = b_tree.semantic_node(b_trig).unwrap();
    assert_eq!(b_trig_sem.has_popup, src_trig_sem.has_popup);
    assert_eq!(b_trig_sem.controls, [b_panel]);
    assert_eq!(
        b_trig_sem.actions.contains(SemanticsActions::ACTIVATE),
        src_trig_sem.actions.contains(SemanticsActions::ACTIVATE)
    );

    assert!(b_tree.set_focus_in(b_root, b_trig));
    b_base.dispatch(
        &mut b_tree,
        &mut b_store,
        b_root,
        key_down(KeyCode::Space),
        Default::default(),
    );
    b_base.dispatch(
        &mut b_tree,
        &mut b_store,
        b_root,
        key_up(KeyCode::Space),
        Default::default(),
    );
    let b_open_actions: Vec<UiAction> = b_store
        .publish_frame(&mut b_tree, [])
        .unwrap()
        .into_actions()
        .collect();
    b_base
        .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
        .unwrap();
    layout(&mut b_tree);
    b_base.sync_layout(&mut b_tree);
    assert!(b_base.overlay_state(&b_tree, b_dlg).unwrap().presented);
    assert_eq!(
        b_tree.semantic_node(b_panel).unwrap().labelled_by,
        Some(b_heading)
    );
    assert_eq!(
        b_tree.semantic_node(b_panel).unwrap().described_by,
        Some(b_desc)
    );
    assert_eq!(
        trigger_names(&b_store, &b_open_actions),
        trigger_names(&src_store, &src_open_actions)
    );

    assert!(b_tree.set_focus_in(b_root, b_close));
    b_base.dispatch(
        &mut b_tree,
        &mut b_store,
        b_root,
        key_down(KeyCode::Space),
        Default::default(),
    );
    b_base.dispatch(
        &mut b_tree,
        &mut b_store,
        b_root,
        key_up(KeyCode::Space),
        Default::default(),
    );
    let b_close_actions: Vec<UiAction> = b_store
        .publish_frame(&mut b_tree, [])
        .unwrap()
        .into_actions()
        .collect();
    b_base
        .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
        .unwrap();
    assert!(!b_base.overlay_state(&b_tree, b_dlg).unwrap().presented);
    assert_eq!(
        trigger_names(&b_store, &b_close_actions),
        trigger_names(&src_store, &src_close_actions)
    );
}

#[test]
fn wide_display_contents_trigger_wrapper_allocates_zero_bytes_in_steady_state() {
    let source = r#"@fret(1)
action modal_dismissed()
extern shown: Bool
component TargetBtn() wraps headless::Button {
    row(key: "target_btn", w: 100px, h: 32px, a11y_label: "Open") @wire(headless::Button::Trigger) as export part trigger {
        text("Open")
    }
}
component CloseBtn() wraps headless::Button {
    row(key: "close_btn", w: 100px, h: 32px, a11y_label: "Close") @wire(headless::Button::Trigger) as export part trigger {
        text("Close")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        dialog(
            key: "dlg",
            open: shown,
            dismiss_on_escape: false,
            dismiss_on_backdrop: false,
        ) {
            col(key: "trig_wrap", display: .contents) @wire(headless::Dialog::Trigger) as export part trigger {
                text("s0")
                text("s1")
                text("s2")
                text("s3")
                text("s4")
                text("s5")
                text("s6")
                text("s7")
                text("s8")
                text("s9")
                text("s10")
                text("s11")
                text("s12")
                TargetBtn()
            }
            col(key: "panel", w: 280px, h: 160px) @wire(headless::Dialog::Content) as export part content {
                on dismiss => emit modal_dismissed()
                text("Wide wrapper") @wire(headless::Dialog::OverlayTitle) as export part overlay_title
                col(key: "close_wrap", display: .contents) @wire(headless::Dialog::Close) as export part close {
                    text("c0")
                    text("c1")
                    text("c2")
                    text("c3")
                    text("c4")
                    text("c5")
                    text("c6")
                    text("c7")
                    text("c8")
                    text("c9")
                    text("c10")
                    text("c11")
                    text("c12")
                    CloseBtn()
                }
            }
        }
    }
}
"#;
    // 1. Source mount: closed dialog with 14-sibling Display::Contents trigger wrapper ->
    // repeated sync_layout allocates 0 B.
    let mut store = DataStore::new();
    let shown = store.path("shown");
    assert!(store.set(shown, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    layout(&mut tree);
    base.sync_layout(&mut tree);
    let dlg = base.control(node(&tree, &store, &mounted, "dlg")).unwrap();
    let target_btn = node(&tree, &store, &mounted, "target_btn");
    assert!(!base.overlay_state(&tree, dlg).unwrap().presented);
    assert_eq!(
        tree.semantic_node(target_btn).unwrap().has_popup,
        Some(HasPopup::Dialog)
    );
    for _ in 0..3 {
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        base.sync_layout(&mut tree);
    }
    for round in 0..4 {
        let allocations = measure(|| {
            base.sync_layout(&mut tree);
        });
        assert_eq!(
            allocations.bytes_total, 0,
            "source closed sync_layout round {round} allocated: {allocations:?}"
        );
        assert_eq!(allocations.count_total, 0);
    }

    // Open read-only dialog (no Esc/backdrop exit -> exercises 14-sibling Display::Contents CLOSE
    // traversal in has_activatable_wrapped_close + 14-sibling TRIGGER traversal):
    // repeated sync_overlay_layout allocates 0 B.
    assert!(store.set(shown, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, dlg).unwrap().presented);
    let root = mounted.root();
    for _ in 0..3 {
        base.sync_overlay_layout(&mut tree, root);
    }
    for round in 0..4 {
        let allocations = measure(|| {
            base.sync_overlay_layout(&mut tree, root);
        });
        assert_eq!(
            allocations.bytes_total, 0,
            "source open sync_overlay_layout round {round} allocated: {allocations:?}"
        );
        assert_eq!(allocations.count_total, 0);
    }

    // 2. Verified .fretb bundle mount: steady-state sync_layout + flush_bundle (closed) and
    // sync_overlay_layout + flush_bundle (open) both allocate 0 B.
    let bundle = FretBundle::compile_single_module(source).expect("compile wide bundle");
    let mut b_tree = UiTree::new();
    let mut b_store = DataStore::new();
    let b_shown = b_store.path("shown");
    assert!(b_store.set(b_shown, UiValue::Bool(false)));
    let mut b_base = BaseRuntime::default();
    let mut b_mount = bundle
        .mount(
            "Main",
            &mut b_tree,
            &mut b_store,
            BundleMountOptions::default()
                .with_extern_paths(&[b_shown])
                .with_actions(&["modal_dismissed"])
                .with_tags(CONTROL_TAGS),
        )
        .expect("mount wide bundle");
    b_base
        .attach_bundle(&mut b_tree, &mut b_store, &b_mount)
        .expect("attach wide bundle");
    b_base
        .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
        .unwrap();
    layout(&mut b_tree);
    b_base.sync_layout(&mut b_tree);
    let b_root = b_mount.root();
    let b_dlg = b_base
        .control(b_tree.find_by_key(b_root, "dlg").unwrap())
        .unwrap();
    let b_target = b_tree.find_by_key(b_root, "target_btn").unwrap();
    assert!(!b_base.overlay_state(&b_tree, b_dlg).unwrap().presented);
    assert_eq!(
        b_tree.semantic_node(b_target).unwrap().has_popup,
        Some(HasPopup::Dialog)
    );
    for _ in 0..3 {
        b_base.sync_layout(&mut b_tree);
        b_base
            .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
            .unwrap();
    }
    for round in 0..4 {
        let allocations = measure(|| {
            b_base.sync_layout(&mut b_tree);
            b_base
                .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
                .unwrap();
        });
        assert_eq!(
            allocations.bytes_total, 0,
            "bundle closed steady-state round {round} allocated: {allocations:?}"
        );
        assert_eq!(allocations.count_total, 0);
    }

    assert!(b_store.set(b_shown, UiValue::Bool(true)));
    b_base
        .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
        .unwrap();
    layout(&mut b_tree);
    b_base.sync_overlay_layout(&mut b_tree, b_root);
    assert!(b_base.overlay_state(&b_tree, b_dlg).unwrap().presented);
    for _ in 0..3 {
        b_base.sync_overlay_layout(&mut b_tree, b_root);
        b_base
            .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
            .unwrap();
    }
    for round in 0..4 {
        let allocations = measure(|| {
            b_base.sync_overlay_layout(&mut b_tree, b_root);
            b_base
                .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
                .unwrap();
        });
        assert_eq!(
            allocations.bytes_total, 0,
            "bundle open steady-state round {round} allocated: {allocations:?}"
        );
        assert_eq!(allocations.count_total, 0);
    }
}
