use std::time::Duration;

use allocation_counter::measure;
use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_core::{
    ActionId, CommandDescriptor, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId,
    PointerButton, PointerId, SeatId, UiAction, UiTree, WakeDemand,
    input::PointerPhase,
    layout::{LayoutPass, ViewportMetrics},
    semantics::{HasPopup, SemanticActionRequest, SemanticsActions},
    text::TextContent,
};
use fret_data::{DataStore, UiValue, patch::MountedBlueprint};

use super::common::{center, click_events, key_down, mount};
use super::fixture::find_by_key;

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
    tree.layout(LayoutPass::new(ViewportMetrics::new([560.0, 420.0])));
}

fn flush_all(
    base: &mut BaseRuntime,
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

fn trigger_payloads(store: &DataStore, actions: &[UiAction], expected: &str) -> Vec<UiValue> {
    actions
        .iter()
        .filter_map(|action| match action {
            UiAction::Trigger {
                action, payload, ..
            } if store.action_interner().resolve(*action) == Some(expected) => payload.clone(),
            _ => None,
        })
        .collect()
}

fn trigger_count(store: &DataStore, actions: &[UiAction], expected: &str) -> usize {
    actions
        .iter()
        .filter(|action| {
            matches!(
                action,
                UiAction::Trigger { action, .. }
                    if store.action_interner().resolve(*action) == Some(expected)
            )
        })
        .count()
}

fn wake_demand(tree: &UiTree, root: NodeId) -> WakeDemand {
    tree.surface_wake_demand(root, tree.frame_monotonic_ns())
        .demand
}

fn send_event(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBlueprint,
    event: InputEvent,
) -> Vec<UiAction> {
    base.dispatch(tree, store, mounted.root(), event, Default::default());
    flush_all(base, tree, store, mounted)
}

fn click_node(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBlueprint,
    target: fret_core::NodeId,
) -> Vec<UiAction> {
    let pt = center(tree, target);
    let mut actions = Vec::new();
    for event in click_events(pt) {
        base.dispatch(tree, store, mounted.root(), event, Default::default());
        actions.extend(flush_all(base, tree, store, mounted));
    }
    actions
}

fn set_query(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBlueprint,
    query_path: fret_data::PathId,
    text: &str,
) {
    assert!(store.set(query_path, UiValue::from(text)));
    let _ = flush_all(base, tree, store, mounted);
}

#[test]
fn command_palette_sibling_separators_auto_hide_across_filter_transitions_with_zero_allocs() {
    let source = r#"@fret(1)
extern query: String
export component Main() {
    col(w: 480px, h: 360px) {
        command_palette(
            key: "palette",
            presentation: .embedded,
            open: true,
            authored_results: true,
            query: query,
            w: 400px,
        ) {
            col(key: "panel", w: 100%) @wire(headless::CommandPalette::Content) as export part content {
                text_input(key: "input", w: 100%, h: 32px) @wire(headless::CommandPalette::Input) as export part input
                col(key: "list", w: 100%) @wire(headless::CommandPalette::Results) as export part results {
                    frame(key: "sep_lead", w: 100%, h: 1px) @wire(headless::CommandPalette::GroupSeparator) as export part group_separator
                    col(key: "group_a", w: 100%) @wire(headless::CommandPalette::Group) as export part group {
                        text("Export", key: "lbl_a") @wire(headless::CommandPalette::GroupLabel) as export part group_label
                        row(key: "opt_a1", w: 100%, h: 28px, item_key: "a1", hit: .opaque) @wire(headless::CommandPalette::Option) as export part option {
                            text("Export Alpha", key: "opt_a1_lbl") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                        }
                        row(key: "opt_a2", w: 100%, h: 28px, item_key: "a2", hit: .opaque) @wire(headless::CommandPalette::Option) as export part option {
                            text("Save Draft", key: "opt_a2_lbl") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                        }
                    }
                    frame(key: "sep_mid1", w: 100%, h: 1px) @wire(headless::CommandPalette::GroupSeparator) as export part group_separator
                    frame(key: "sep_mid2", w: 100%, h: 1px) @wire(headless::CommandPalette::GroupSeparator) as export part group_separator
                    col(key: "group_b", w: 100%) @wire(headless::CommandPalette::Group) as export part group {
                        text("Theme", key: "lbl_b") @wire(headless::CommandPalette::GroupLabel) as export part group_label
                        row(key: "opt_b1", w: 100%, h: 28px, item_key: "b1", hit: .opaque) @wire(headless::CommandPalette::Option) as export part option {
                            text("Dark Mode", key: "opt_b1_lbl") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                        }
                    }
                    frame(key: "sep_mid3", w: 100%, h: 1px) @wire(headless::CommandPalette::GroupSeparator) as export part group_separator
                    col(key: "group_c", w: 100%) @wire(headless::CommandPalette::Group) as export part group {
                        text("Publish", key: "lbl_c") @wire(headless::CommandPalette::GroupLabel) as export part group_label
                        row(key: "opt_c1", w: 100%, h: 28px, item_key: "c1", hit: .opaque) @wire(headless::CommandPalette::Option) as export part option {
                            text("Export Beta", key: "opt_c1_lbl") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                        }
                    }
                    frame(key: "sep_trail", w: 100%, h: 1px) @wire(headless::CommandPalette::GroupSeparator) as export part group_separator
                    text("No commands", key: "empty") @wire(headless::CommandPalette::Empty) as export part empty
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let query = store.path("query");
    let meta = store.path("meta");
    assert!(store.set(query, UiValue::from("")));
    let meta_entry = UiValue::Object(std::sync::Arc::new(
        [
            ("id".into(), UiValue::from("export")),
            ("keywords".into(), UiValue::from("dump")),
            ("always_visible".into(), UiValue::Bool(false)),
        ]
        .into_iter()
        .collect(),
    ));
    assert!(store.set(meta, UiValue::List(std::sync::Arc::from([meta_entry]))));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let sep_lead = node(&tree, &store, &mounted, "sep_lead");
    let sep_mid1 = node(&tree, &store, &mounted, "sep_mid1");
    let sep_mid2 = node(&tree, &store, &mounted, "sep_mid2");
    let sep_mid3 = node(&tree, &store, &mounted, "sep_mid3");
    let sep_trail = node(&tree, &store, &mounted, "sep_trail");

    let sep_states = |tree: &UiTree| {
        [sep_lead, sep_mid1, sep_mid2, sep_mid3, sep_trail]
            .map(|id| tree.eligibility(id).is_painted())
    };

    // Unfiltered: leading, consecutive mid2, and trailing hidden; mid1 & mid3 visible.
    assert_eq!(sep_states(&tree), [false, true, false, true, false]);

    // Filter matching group_a AND group_c while hiding group_b: only one separator between A & C.
    set_query(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        query,
        "export",
    );
    assert_eq!(sep_states(&tree), [false, true, false, false, false]);

    // Filter matching only group_b: ALL separators hidden.
    set_query(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        query,
        "dark",
    );
    assert_eq!(sep_states(&tree), [false, false, false, false, false]);

    // Filter matching nothing: ALL separators hidden, empty visible.
    set_query(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        query,
        "zzzzz",
    );
    assert_eq!(sep_states(&tree), [false, false, false, false, false]);
    let empty = node(&tree, &store, &mounted, "empty");
    assert!(tree.eligibility(empty).is_painted());

    // Restore unfiltered state and verify arrow navigation + 0 B steady-state & Parked wake.
    set_query(&mut base, &mut tree, &mut store, &mut mounted, query, "");
    assert_eq!(sep_states(&tree), [false, true, false, true, false]);
    let input = node(&tree, &store, &mounted, "input");
    let _ = tree.set_focus_for_seat(mounted.root(), SeatId::PRIMARY, input);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // Arrow navigation moves active descendant cleanly across sibling separators.
    let _ = send_event(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        key_down(KeyCode::Arrow(NavDirection::Down)),
    );
    let _ = send_event(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        key_down(KeyCode::Arrow(NavDirection::Up)),
    );
    assert_eq!(sep_states(&tree), [false, true, false, true, false]);

    // Clear text_input focus (so caret-blink timer stops) and verify 0 B steady-state + Parked wake.
    tree.clear_focus_for_seat(SeatId::PRIMARY);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    for frame in 1..=3 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
        base.sync_layout(&mut tree);
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    }
    let stats = measure(|| {
        for frame in 4..=9 {
            base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
            base.sync_layout(&mut tree);
            base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        }
    });
    assert_eq!(
        stats.bytes_total, 0,
        "steady-state command palette with sibling separators must allocate 0 B, got {stats:?}"
    );
    assert_eq!(stats.count_total, 0);
    assert_eq!(wake_demand(&tree, mounted.root()), WakeDemand::Parked);
}

#[test]
fn command_palette_option_keywords_always_visible_and_direct_compound_select() {
    let source = r#"@fret(1)
struct ItemMeta {
    id: String,
    keywords: String,
    always_visible: Bool,
}
extern query: String
extern meta: List<ItemMeta>
action picked(String?) = "palette.picked"
export component Main() {
    col(w: 480px, h: 360px) {
        command_palette(
            key: "palette",
            presentation: .embedded,
            open: true,
            authored_results: true,
            query: query,
            item_metadata: meta,
            w: 400px,
        ) {
            on select(key) => emit picked(key)
            col(key: "panel", w: 100%) @wire(headless::CommandPalette::Content) as export part content {
                text_input(key: "input", w: 100%, h: 32px) @wire(headless::CommandPalette::Input) as export part input
                col(key: "list", w: 100%) @wire(headless::CommandPalette::Results) as export part results {
                    row(key: "opt_prefs", w: 100%, h: 28px, item_key: "prefs", hit: .opaque) @wire(headless::CommandPalette::Option) as export part option {
                        text("Preferences", key: "lbl_prefs") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                        text("settings, config", display: .none, a11y: .decorative, hit: .none) @wire(headless::CommandPalette::OptionKeywords) as export part option_keywords
                    }
                    row(key: "opt_export", w: 100%, h: 28px, item_key: "export", hit: .opaque) @wire(headless::CommandPalette::Option) as export part option {
                        text("Export Bundle", key: "lbl_export") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                        text("archive", display: .none, a11y: .decorative, hit: .none) @wire(headless::CommandPalette::OptionKeywords) as export part option_keywords
                    }
                    row(key: "opt_help", w: 100%, h: 28px, item_key: "help", hit: .opaque) @wire(headless::CommandPalette::Option) as export part option {
                        text("Quick Help", key: "lbl_help") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                        frame(display: .none, a11y: .decorative, hit: .none) @wire(headless::CommandPalette::OptionAlwaysVisible) as export part option_always_visible
                    }
                    row(key: "opt_disabled", w: 100%, h: 28px, item_key: "locked", disabled: true, hit: .opaque) @wire(headless::CommandPalette::Option) as export part option {
                        text("Locked Action", key: "lbl_locked") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                    }
                    text("No commands", key: "empty") @wire(headless::CommandPalette::Empty) as export part empty
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let query = store.path("query");
    let meta = store.path("meta");
    assert!(store.set(query, UiValue::from("")));
    let meta_entry = UiValue::Object(std::sync::Arc::new(
        [
            ("id".into(), UiValue::from("export")),
            ("keywords".into(), UiValue::from("dump")),
            ("always_visible".into(), UiValue::Bool(false)),
        ]
        .into_iter()
        .collect(),
    ));
    assert!(store.set(meta, UiValue::List(std::sync::Arc::from([meta_entry]))));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let opt_prefs = node(&tree, &store, &mounted, "opt_prefs");
    let opt_export = node(&tree, &store, &mounted, "opt_export");
    let opt_help = node(&tree, &store, &mounted, "opt_help");
    let opt_disabled = node(&tree, &store, &mounted, "opt_disabled");
    let empty = node(&tree, &store, &mounted, "empty");

    // Keyword part matches "config", always_visible keeps "help" visible, others hidden.
    set_query(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        query,
        "config",
    );
    assert!(tree.eligibility(opt_prefs).is_painted());
    assert!(!tree.eligibility(opt_export).is_painted());
    assert!(tree.eligibility(opt_help).is_painted());
    assert!(!tree.eligibility(empty).is_painted());

    // Merging with root item_metadata: both root "dump" and part "archive" match "export".
    set_query(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        query,
        "dump",
    );
    assert!(tree.eligibility(opt_export).is_painted());
    assert!(!tree.eligibility(opt_prefs).is_painted());
    assert!(tree.eligibility(opt_help).is_painted());

    set_query(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        query,
        "archive",
    );
    assert!(tree.eligibility(opt_export).is_painted());

    // Unmatched query retains always_visible item and keeps empty hidden.
    set_query(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        query,
        "zzzzzz",
    );
    assert!(!tree.eligibility(opt_prefs).is_painted());
    assert!(!tree.eligibility(opt_export).is_painted());
    assert!(tree.eligibility(opt_help).is_painted());
    assert!(!tree.eligibility(empty).is_painted());

    // Reset query and verify compound CommandItem activation (pointer click, Enter, semantic) without raw `on click`.
    set_query(&mut base, &mut tree, &mut store, &mut mounted, query, "");

    let actions = click_node(&mut base, &mut tree, &mut store, &mut mounted, opt_export);
    assert_eq!(
        trigger_payloads(&store, &actions, "palette.picked"),
        vec![UiValue::from("export")],
        "clicking compound CommandItem must emit select once"
    );

    // Advance frame between distinct user actions (CommandPalette deduplicates same-frame executions).
    base.advance(&mut tree, &mut store, 1, Duration::from_millis(16));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // Disabled item must never emit select.
    let actions = click_node(&mut base, &mut tree, &mut store, &mut mounted, opt_disabled);
    assert!(trigger_payloads(&store, &actions, "palette.picked").is_empty());

    // Keyboard Home + Enter on highlighted item emits select once.
    base.advance(&mut tree, &mut store, 2, Duration::from_millis(16));
    let input = node(&tree, &store, &mounted, "input");
    let _ = tree.set_focus_for_seat(mounted.root(), SeatId::PRIMARY, input);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let _ = send_event(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        key_down(KeyCode::Home),
    );
    let actions = send_event(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        key_down(KeyCode::Enter),
    );
    assert_eq!(
        trigger_payloads(&store, &actions, "palette.picked"),
        vec![UiValue::from("prefs")]
    );

    // Semantic ACTIVATE on next frame emits select once.
    base.advance(&mut tree, &mut store, 3, Duration::from_millis(16));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let sem_id = tree.semantics_id(opt_help);
    let dispatch = base.dispatch_semantic_detailed(
        &mut tree,
        &mut store,
        mounted.root(),
        SeatId::PRIMARY,
        SemanticActionRequest {
            target: opt_help,
            semantics_id: sem_id,
            action: SemanticsActions::ACTIVATE,
            numeric: None,
        },
    );
    assert!(dispatch.handled);
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        trigger_payloads(&store, &actions, "palette.picked"),
        vec![UiValue::from("help")]
    );
}

#[test]
fn command_palette_display_contents_trigger_and_close_wrappers_work_with_button_and_hold_button() {
    let source = r#"@fret(1)
action trigger_pressed() = "trigger.pressed"
action close_pressed() = "close.pressed"
action hold_completed() = "hold.completed"
component TriggerButton() wraps headless::Button {
    row(key: "btn_a", w: 140px, h: 36px, a11y_label: "Open Commands") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit trigger_pressed()
        text("Open Commands")
    }
}
component CloseButton() wraps headless::Button {
    row(key: "close_btn_a", w: 80px, h: 28px, a11y_label: "Close") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit close_pressed()
        text("Close")
    }
}
export component Main() {
    state open_a: Bool = false
    state open_b: Bool = false
    col(w: 480px, h: 360px, gap: 12px) {
        command_palette(
            key: "palette_a",
            open <=> open_a,
            presentation: .modal,
            authored_results: true,
        ) {
            row(key: "trigger_wrap_a", display: .contents) @wire(headless::CommandPalette::Trigger) as export part trigger {
                TriggerButton()
            }
            col(key: "panel_a", w: 320px, h: 200px) @wire(headless::CommandPalette::Content) as export part content {
                text_input(key: "input_a", w: 100%, h: 32px) @wire(headless::CommandPalette::Input) as export part input
                row(key: "close_wrap_a", display: .contents) @wire(headless::CommandPalette::Close) as export part close {
                    CloseButton()
                }
                col(w: 100%) @wire(headless::CommandPalette::Results) as export part results {
                    row(key: "item_a", w: 100%, h: 28px, item_key: "a", hit: .opaque) @wire(headless::CommandPalette::Option) as export part option {
                        text("Run Build") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                    }
                }
            }
        }
        command_palette(
            key: "palette_b",
            open <=> open_b,
            presentation: .modal,
            authored_results: true,
        ) {
            row(key: "trigger_wrap_b", display: .contents) @wire(headless::CommandPalette::Trigger) as export part trigger {
                hold_button(key: "hold_host_b", hold_ms: 200) {
                    on press => emit hold_completed()
                    row(key: "hold_btn_b", w: 160px, h: 36px, a11y_label: "Hold to Command") @wire(headless::HoldButton::Trigger) as export part trigger {
                        text("Hold to Command")
                    }
                }
            }
            col(key: "panel_b", w: 320px, h: 180px) @wire(headless::CommandPalette::Content) as export part content {
                text_input(key: "input_b", w: 100%, h: 32px) @wire(headless::CommandPalette::Input) as export part input
                col(w: 100%) @wire(headless::CommandPalette::Results) as export part results {
                    row(key: "item_b", w: 100%, h: 28px, item_key: "b", hit: .opaque) @wire(headless::CommandPalette::Option) as export part option {
                        text("Deploy") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                    }
                }
            }
        }
    }
}
"#;
    let store = DataStore::new();
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let btn_a = node(&tree, &store, &mounted, "btn_a");
    let panel_a = node(&tree, &store, &mounted, "panel_a");
    let input_a = node(&tree, &store, &mounted, "input_a");
    let close_btn_a = node(&tree, &store, &mounted, "close_btn_a");
    let wrap_a = node(&tree, &store, &mounted, "trigger_wrap_a");

    // Wrapped button projects HasPopup::Dialog & controls, while Display::Contents wrapper is non-focusable.
    assert_eq!(tree.focus_mode(wrap_a), fret_core::FocusMode::None);
    let sem = tree.semantic_node(btn_a).unwrap();
    assert_eq!(sem.has_popup, Some(HasPopup::Dialog));
    assert!(sem.controls.contains(&panel_a));
    assert!(sem.actions.contains(SemanticsActions::ACTIVATE));

    // Clicking wrapped Button opens modal, focuses input, and fires Button's press event.
    let actions = click_node(&mut base, &mut tree, &mut store, &mut mounted, btn_a);
    assert_eq!(trigger_count(&store, &actions, "trigger.pressed"), 1);
    assert!(tree.layer_surface(panel_a).is_some());
    assert_eq!(tree.focused(), Some(input_a));

    // Clicking wrapped Close Button closes modal, fires close button's press event, and returns focus to btn_a.
    let actions = click_node(&mut base, &mut tree, &mut store, &mut mounted, close_btn_a);
    assert_eq!(trigger_count(&store, &actions, "close.pressed"), 1);
    assert!(tree.layer_surface(panel_a).is_none());
    assert_eq!(tree.focused(), Some(btn_a));

    // Semantic ACTIVATE on wrapped Button with cleared focus opens modal and Escape returns focus to btn_a.
    tree.clear_focus_for_seat(SeatId::PRIMARY);
    let sem_id = tree.semantics_id(btn_a);
    let dispatch = base.dispatch_semantic_detailed(
        &mut tree,
        &mut store,
        mounted.root(),
        SeatId::PRIMARY,
        SemanticActionRequest {
            target: btn_a,
            semantics_id: sem_id,
            action: SemanticsActions::ACTIVATE,
            numeric: None,
        },
    );
    assert!(dispatch.handled);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(tree.layer_surface(panel_a).is_some());
    assert_eq!(tree.focused(), Some(input_a));

    let _ = send_event(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        key_down(KeyCode::Escape),
    );
    assert!(tree.layer_surface(panel_a).is_none());
    assert_eq!(tree.focused(), Some(btn_a));

    // HoldButton inside Display::Contents CommandTrigger opens palette after hold duration.
    let hold_btn_b = node(&tree, &store, &mounted, "hold_btn_b");
    let panel_b = node(&tree, &store, &mounted, "panel_b");
    let pt = center(&tree, hold_btn_b);
    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(tree.layer_surface(panel_b).is_none());
    for frame in 1..=5 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_count(&store, &actions, "hold.completed"), 1);
    assert!(tree.layer_surface(panel_b).is_some());

    base.dispatch(
        &mut tree,
        &mut store,
        mounted.root(),
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let _ = send_event(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        key_down(KeyCode::Escape),
    );
    assert!(tree.layer_surface(panel_b).is_none());
    assert_eq!(tree.focused(), Some(hold_btn_b));
    assert_eq!(wake_demand(&tree, mounted.root()), WakeDemand::Parked);
}

#[test]
fn command_palette_authored_empty_list_shows_empty_instead_of_registry_fallback() {
    let source = r#"@fret(1)
export component Main() {
    col(w: 480px, h: 360px) {
        command_palette(
            key: "palette",
            presentation: .embedded,
            open: true,
            authored_results: true,
            w: 400px,
        ) {
            col(key: "panel", w: 100%) @wire(headless::CommandPalette::Content) as export part content {
                text_input(key: "input", w: 100%, h: 32px) @wire(headless::CommandPalette::Input) as export part input
                col(key: "list", w: 100%) @wire(headless::CommandPalette::Results) as export part results {
                    text("No matching items", key: "empty") @wire(headless::CommandPalette::Empty) as export part empty
                }
            }
        }
    }
}
"#;
    let store = DataStore::new();
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    tree.commands_mut().register(CommandDescriptor::new(
        ActionId(42),
        "Host Registry Command",
    ));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let palette_root = node(&tree, &store, &mounted, "palette");
    let control_id = base.control(palette_root).unwrap();
    let collection = base.collection(control_id).unwrap();
    assert!(
        collection.command_results().is_empty(),
        "authored_results: true must never populate CommandRegistry rows"
    );
    let empty = node(&tree, &store, &mounted, "empty");
    assert!(
        tree.eligibility(empty).is_painted(),
        "CommandEmpty must be visible when authored list has 0 CommandItems"
    );
    assert_eq!(
        tree.text_content(empty).map(TextContent::as_str),
        Some("No matching items")
    );
    let _ = CONTROL_TAGS;
}

#[test]
fn command_palette_subpage_back_on_escape_and_caret_zero_backspace_parks_cleanly() {
    let source = r#"@fret(1)
extern has_parent: Bool
action went_back() = "palette.back"
export component Main() {
    state open: Bool = true
    col(w: 480px, h: 360px) {
        command_palette(
            key: "palette",
            open <=> open,
            presentation: .modal,
            authored_results: true,
            has_parent_page: has_parent,
        ) {
            on back => emit went_back()
            col(key: "panel", w: 320px, h: 200px) @wire(headless::CommandPalette::Content) as export part content {
                text_input(key: "input", w: 100%, h: 32px) @wire(headless::CommandPalette::Input) as export part input
                col(w: 100%) @wire(headless::CommandPalette::Results) as export part results {
                    row(key: "opt", w: 100%, h: 28px, item_key: "sub", hit: .opaque) @wire(headless::CommandPalette::Option) as export part option {
                        text("Subcommand") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                    }
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let has_parent = store.path("has_parent");
    assert!(store.set(has_parent, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let panel = node(&tree, &store, &mounted, "panel");
    let input = node(&tree, &store, &mounted, "input");
    assert!(tree.layer_surface(panel).is_some());
    assert_eq!(tree.focused(), Some(input));

    // Escape on subpage emits back and keeps palette open.
    let actions = send_event(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        key_down(KeyCode::Escape),
    );
    assert_eq!(trigger_count(&store, &actions, "palette.back"), 1);
    assert!(tree.layer_surface(panel).is_some());

    // Caret-0 Backspace on empty query emits back and keeps palette open.
    let actions = send_event(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Backspace, Modifiers::default()),
            repeat: false,
        },
    );
    assert_eq!(trigger_count(&store, &actions, "palette.back"), 1);
    assert!(tree.layer_surface(panel).is_some());

    // Typing non-empty query then Backspace deletes char without emitting back.
    let actions = send_event(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        InputEvent::TextCommit("x".into()),
    );
    assert_eq!(trigger_count(&store, &actions, "palette.back"), 0);
    let actions = send_event(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Backspace, Modifiers::default()),
            repeat: false,
        },
    );
    assert_eq!(trigger_count(&store, &actions, "palette.back"), 0);

    // Leaving subpage allows Escape to dismiss modal and park wake demand.
    assert!(store.set(has_parent, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let actions = send_event(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        key_down(KeyCode::Escape),
    );
    assert_eq!(trigger_count(&store, &actions, "palette.back"), 0);
    assert!(tree.layer_surface(panel).is_none());
    assert_eq!(wake_demand(&tree, mounted.root()), WakeDemand::Parked);
}

#[test]
fn controlled_palette_rechecks_wrapped_close_before_presenting() {
    let source = r#"@fret(1)
extern mode: Int
action closed() = "closed"
component Exit() wraps headless::Button {
    row(w: 100px, h: 32px, disabled: mode == 1, loading: mode == 2, read_only: mode == 3) @wire(headless::Button::Trigger) as export part trigger {
        on press => emit closed()
        text("Close")
    }
}
export component Main() {
    col(w: 480px, h: 360px) {
        command_palette(open: true, presentation: .modal, authored_results: true) {
            col(key: "panel", w: 320px, h: 160px) @wire(headless::CommandPalette::Content) as export part content {
                text_input(w: 100%, h: 32px) @wire(headless::CommandPalette::Input) as export part input
                row(display: .contents) @wire(headless::CommandPalette::Close) as export part close {
                    if mode == 5 { button(label: "Unwired") }
                    else if mode == 6 { button(label: "Replacement") { on click => emit closed() } }
                    else if mode != 4 { Exit() }
                }
                col(w: 100%) @wire(headless::CommandPalette::Results) as export part results {}
            }
        }
    }
}"#;
    let mut store = DataStore::new();
    let mode = store.path("mode");
    let _ = store.set(mode, UiValue::I64(0));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    for state in [0, 1, 0, 2, 0, 3, 0, 4, 6, 5, 0] {
        let _ = store.set(mode, UiValue::I64(state));
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        let panel = node(&tree, &store, &mounted, "panel");
        assert_eq!(
            tree.layer_surface(panel).is_some(),
            matches!(state, 0 | 6),
            "mode {state}"
        );
    }
}

#[test]
fn command_palette_intra_group_and_nested_visibility_follow_authored_display() {
    let source = r#"@fret(1)
extern hide: Bool
export component Main() {
    command_palette(presentation: .embedded, open: true, authored_results: true) {
        col(w: 300px) @wire(headless::CommandPalette::Content) as export part content {
            text_input(w: 100%, h: 32px) @wire(headless::CommandPalette::Input) as export part input
            col @wire(headless::CommandPalette::Results) as export part results {
                col @wire(headless::CommandPalette::Group) as export part group {
                    row(item_key: "a") @wire(headless::CommandPalette::Option) as export part option { text("A") @wire(headless::CommandPalette::OptionLabel) as export part option_label }
                    frame(key: "within", h: 1px) @wire(headless::CommandPalette::GroupSeparator) as export part group_separator
                    frame(key: "repeat", h: 1px) @wire(headless::CommandPalette::GroupSeparator) as export part group_separator
                    row(item_key: "b") @wire(headless::CommandPalette::Option) as export part option { text("B") @wire(headless::CommandPalette::OptionLabel) as export part option_label }
                }
                frame(key: "between", h: 1px) @wire(headless::CommandPalette::GroupSeparator) as export part group_separator
                col @wire(headless::CommandPalette::Group) as export part group { text("Empty") @wire(headless::CommandPalette::GroupLabel) as export part group_label }
                col { col(key: "wrapper", display: hide ? .none : .auto) {
                    row(item_key: "c") @wire(headless::CommandPalette::Option) as export part option { text("C") @wire(headless::CommandPalette::OptionLabel) as export part option_label }
                } }
            }
        }
    }
}"#;
    let mut store = DataStore::new();
    let hide = store.path("hide");
    let _ = store.set(hide, UiValue::Bool(false));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    for hidden in [false, true, false] {
        let _ = store.set(hide, UiValue::Bool(hidden));
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        assert_eq!(
            ["within", "repeat", "between"].map(|k| tree
                .eligibility(node(&tree, &store, &mounted, k))
                .is_painted()),
            [true, false, !hidden]
        );
    }
}

#[test]
fn command_palette_warmed_separator_projection_across_many_parents_and_wide_lists() {
    use std::fmt::Write;
    for (parents, width) in [(5, 3), (22, 2), (1, 256)] {
        let mut source = String::from(
            r#"@fret(1)
export component Main() {
    command_palette(key: "palette", presentation: .embedded, open: true, authored_results: true) {
        col(w: 300px) @wire(headless::CommandPalette::Content) as export part content {
            text_input(w: 100%, h: 32px) @wire(headless::CommandPalette::Input) as export part input
            col @wire(headless::CommandPalette::Results) as export part results {
                frame(key: "decoration", h: 1px)
"#,
        );
        for group in 0..parents {
            source.push_str("col @wire(headless::CommandPalette::Group) as export part group {\n");
            for index in 0..width {
                if index != 0 {
                    source.push_str("frame(h: 1px) @wire(headless::CommandPalette::GroupSeparator) as export part group_separator\n");
                }
                writeln!(source, r#"row(item_key: "{group}-{index}") @wire(headless::CommandPalette::Option) as export part option {{ text("Item") @wire(headless::CommandPalette::OptionLabel) as export part option_label }}"#).unwrap();
            }
            source.push_str("}\n");
        }
        source.push_str("} } } }");
        let (mut base, mut tree, mut store, mut mounted) = mount(&source, "Main", DataStore::new());
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        tree.clear_focus_for_seat(SeatId::PRIMARY);
        // Replay an unowned descendant change so the palette actually projects
        // every separator on each measured frame, even with unchanged results.
        let mut delta = fret_data::patch::MountDelta::default();
        delta
            .props_changed
            .push(node(&tree, &store, &mounted, "decoration"));
        let mut step = |frame| {
            base.reconcile(&mut tree, &mut store, &mounted, &delta);
            base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
            base.sync_layout(&mut tree);
            base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        };
        (1..=3).for_each(&mut step);
        let stats = measure(|| (4..=9).for_each(&mut step));
        assert_eq!(stats.bytes_total, 0, "{parents} x {width}: {stats:?}");
    }
}

#[test]
fn command_palette_click_enter_and_semantic_selection_have_one_delivery_per_listener() {
    for (root_listener, item_listener, host) in [
        (true, false, false),
        (false, true, false),
        (true, true, false),
        (true, false, true),
    ] {
        let root_event = if root_listener {
            "on select(key) => emit picked(key)"
        } else {
            ""
        };
        let item_event = if item_listener {
            "on select(key) => emit chosen(key)"
        } else {
            ""
        };
        let source = format!(
            r#"@fret(1)
import {{ CommandRoot, CommandInput, CommandList, CommandItem, light }} from "@fret_ui/app"
action picked(RowKey) = "root.picked"
action chosen(RowKey) = "item.chosen"
export component Main() {{
    col(w: 450px,h: 330px) @theme(apply: light) {{
        CommandRoot() {{
            {root_event}
            CommandInput(key: "input")
            CommandList() {{
                CommandItem(key: "run", value: 42u64, label: "Run") {{ {item_event} }}
            }}
        }}
    }}
}}"#
        );
        let (mut base, mut tree, mut store, mut mounted) = if host {
            mount(
                r#"@fret(1)
action picked(String?) = "root.picked"
export component Main() {
    command_palette(open: true, presentation: .embedded, authored_results: true) {
        on select(key) => emit picked(key)
        col(w: 420px) @wire(headless::CommandPalette::Content) as export part content {
            text_input(key: "input", w: 100%, h: 32px) @wire(headless::CommandPalette::Input) as export part input
            col(w: 100%) @wire(headless::CommandPalette::Results) as export part results {
                row(key: "run", item_key: "run", hit: .opaque, w: 100%, h: 32px) @wire(headless::CommandPalette::Option) as export part option {
                    text("Run") @wire(headless::CommandPalette::OptionLabel) as export part option_label
                }
            }
        }
    }
}"#,
                "Main",
                DataStore::new(),
            )
        } else {
            super::compound_wave_d::mount_app_source(&source, DataStore::new())
        };
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        let run = node(&tree, &store, &mounted, "run");
        if host {
            tree.set_click_action(run, Some(ActionId(909)));
        }
        for input in 1..=3 {
            base.advance(&mut tree, &mut store, input, Duration::from_millis(16));
            let actions = match input {
                1 => click_node(&mut base, &mut tree, &mut store, &mut mounted, run),
                2 => {
                    let editor = node(
                        &tree,
                        &store,
                        &mounted,
                        if host { "input" } else { "command_input" },
                    );
                    let _ = tree.set_focus_for_seat(mounted.root(), SeatId::PRIMARY, editor);
                    send_event(
                        &mut base,
                        &mut tree,
                        &mut store,
                        &mut mounted,
                        key_down(KeyCode::Home),
                    );
                    send_event(
                        &mut base,
                        &mut tree,
                        &mut store,
                        &mut mounted,
                        key_down(KeyCode::Enter),
                    )
                }
                _ => {
                    let semantics_id = tree.semantics_id(run);
                    assert!(
                        base.dispatch_semantic_detailed(
                            &mut tree,
                            &mut store,
                            mounted.root(),
                            SeatId::PRIMARY,
                            SemanticActionRequest {
                                target: run,
                                semantics_id,
                                action: SemanticsActions::ACTIVATE,
                                numeric: None
                            }
                        )
                        .handled
                    );
                    flush_all(&mut base, &mut tree, &mut store, &mut mounted)
                }
            };
            for (event, expected) in [
                ("root.picked", root_listener && !host),
                ("item.chosen", item_listener),
            ] {
                assert_eq!(
                    trigger_payloads(&store, &actions, event),
                    vec![UiValue::U64(42); usize::from(expected)],
                    "{event} path {input}: {actions:?}"
                );
            }
            assert_eq!(
                actions
                    .iter()
                    .filter(|a| matches!(
                        a,
                        UiAction::Trigger {
                            action: ActionId(909),
                            ..
                        }
                    ))
                    .count(),
                usize::from(host),
                "path {input}: {actions:?}"
            );
        }
    }
}
