use fret_base::{WriteOutcome, WriteRejection};
use fret_core::{
    EditMode, EditPhase, FocusMode, FocusOnPointer, InputEvent, KeyCode, NavDirection, PointerId,
    SeatId, UiAction, UiTree,
    input::PointerPhase,
    layout::{LayoutPass, ViewportMetrics},
    semantics::{HasPopup, SemanticsActions, SemanticsRole},
    text::TextContent,
};
use fret_data::{DataStore, PathId, UiValue, patch::MountedBlueprint};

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
    tree.layout(LayoutPass::new(ViewportMetrics::new([420.0, 320.0])));
}

fn plain_text(tree: &UiTree, id: fret_core::NodeId) -> String {
    match tree.text_content(id) {
        Some(TextContent::Plain(text)) => text.to_owned(),
        other => panic!("expected plain text on {id:?}, got {other:?}"),
    }
}

fn settle_single(
    base: &mut fret_base::BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    path: PathId,
    accept: bool,
) -> UiValue {
    let actions = store
        .publish_frame(tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    let commit = actions
        .iter()
        .find(|action| {
            matches!(
                action,
                UiAction::SetPath {
                    phase: EditPhase::Commit,
                    ..
                }
            )
        })
        .unwrap_or_else(|| panic!("expected Commit SetPath action, got {actions:?}"));
    let proposal = base.proposal_for_action(tree, commit).unwrap();
    let EditMode::Absolute(value) = proposal.mode else {
        panic!("expected absolute proposal, got {:?}", proposal.mode);
    };
    let key = base.edit_key_for_action(commit).unwrap();
    if accept {
        assert!(store.set(path, value.clone()));
        let revision = store.revision(path).unwrap();
        assert!(base.acknowledge_write(
            tree,
            store,
            key,
            WriteOutcome::Accepted {
                canonical: value.clone(),
                revision,
            },
        ));
    } else {
        assert!(base.acknowledge_write(
            tree,
            store,
            key,
            WriteOutcome::Rejected(WriteRejection {
                code: "locked".into(),
                message: "Selection is locked".into(),
            }),
        ));
    }
    value
}

const COMPOUND_INLINE_COMBOBOX: &str = r#"@fret(1)
extern chosen: String?

component TestComboboxRoot(inout value: String? = state(null)) wraps headless::Combobox {
    col(key: "combo_root", w: 240px, value <=>? value) {
        slot
    }
}

component TestComboboxInput(placeholder: String = "Select framework...") {
    row(key: "combo_anchor", w: 240px, h: 36px, align_y: .center) @wire(headless::Combobox::Anchor) as export part anchor {
        text_input(key: "combo_input", w: 1fr, h: 32px, placeholder: placeholder) @wire(headless::Combobox::Input) as export part input
        frame(key: "combo_clear", w: 24px, h: 24px, hit: .opaque, a11y_label: "Clear") @wire(headless::Combobox::Clear) as export part clear
        frame(key: "combo_trigger", w: 24px, h: 24px, hit: .opaque, a11y_label: "Toggle") @wire(headless::Combobox::Trigger) as export part trigger
    }
}

component TestComboboxContent() {
    col(key: "combo_content", w: clamp(128px, .fit, 420px)) @wire(headless::Combobox::Content) as export part content {
        slot
    }
}

component TestComboboxItem(item_key: String, label: String, key_name: String) {
    row(key: key_name, item_key: item_key, w: 100%, h: 30px, hit: .opaque, a11y_label: label) @wire(headless::Combobox::Option) as export part option {
        text(label, selectable: false) @wire(headless::Combobox::OptionLabel) as export part option_label
    }
}

export component Main() {
    col(w: 420px, h: 320px, pad: 16px, gap: 8px) {
        TestComboboxRoot(value <=> chosen) {
            TestComboboxInput()
            TestComboboxContent() {
                TestComboboxItem(item_key: "next", label: "Next.js", key_name: "opt_next")
                TestComboboxItem(item_key: "svelte", label: "SvelteKit", key_name: "opt_svelte")
                TestComboboxItem(item_key: "astro", label: "Astro", key_name: "opt_astro")
            }
        }
        button(key: "after_btn", w: 100px, h: 32px, a11y_label: "After") {
            text("After")
        }
    }
}
"#;

#[test]
fn inline_combobox_anchor_width_trigger_toggle_clear_and_escape_restore() {
    let mut store = DataStore::new();
    let chosen = store.path("chosen");
    let _ = store.set(chosen, UiValue::Null);

    let (mut base, mut tree, mut store, mut mounted) =
        mount(COMPOUND_INLINE_COMBOBOX, "Main", store);
    let root = mounted.root();
    layout(&mut tree);

    let anchor = node(&tree, &store, &mounted, "combo_anchor");
    let input = node(&tree, &store, &mounted, "combo_input");
    let clear = node(&tree, &store, &mounted, "combo_clear");
    let trigger = node(&tree, &store, &mounted, "combo_trigger");
    let content = node(&tree, &store, &mounted, "combo_content");
    let after = node(&tree, &store, &mounted, "after_btn");

    // Clear button starts hidden when selection and query are empty.
    assert!(!tree.is_painted(clear));
    assert!(!tree.is_painted(content));

    // Clicking the 24px chevron trigger opens the popup at full 240px anchor width and focuses input.
    let trig_pt = center(&tree, trigger);
    for event in click_events(trig_pt) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);

    assert!(tree.layer_surface(content).is_some());
    assert_eq!(tree.focused(), Some(input));
    let popup_bounds = tree.layer_placement(content).unwrap().bounds;
    let anchor_bounds = tree.bounds(anchor).unwrap();
    assert_eq!(anchor_bounds.width, 240.0);
    assert_eq!(
        popup_bounds.width, 240.0,
        "popup must match full anchor width, not 24px chevron"
    );

    // Clicking chevron again closes popup while keeping focus on inline input.
    for event in click_events(center(&tree, trigger)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert!(tree.layer_surface(content).is_none());
    assert_eq!(tree.focused(), Some(input));

    // Tabbing from inline input skips the non-focusable chevron trigger and lands on the next control.
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Tab),
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert_eq!(tree.focused(), Some(after));

    // Clicking inline input focuses it and opens the popup.
    for event in click_events(center(&tree, input)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert!(tree.layer_surface(content).is_some());
    assert_eq!(tree.focused(), Some(input));

    // Pointer hover moves single active cursor; keyboard ArrowDown advances active cleanly (never 2 active).
    let opt_next = node(&tree, &store, &mounted, "opt_next");
    let opt_svelte = node(&tree, &store, &mounted, "opt_svelte");
    let opt_astro = node(&tree, &store, &mounted, "opt_astro");
    let opt_next_pt = center(&tree, opt_next);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, opt_next_pt),
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert_eq!(tree.state_attr(opt_next, "data-active"), Some("true"));
    assert_ne!(tree.state_attr(opt_svelte, "data-active"), Some("true"));

    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Arrow(NavDirection::Down)),
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    let active_count = [opt_next, opt_svelte, opt_astro]
        .into_iter()
        .filter(|&opt| tree.state_attr(opt, "data-active") == Some("true"))
        .count();
    assert_eq!(
        active_count, 1,
        "exactly one option must be active at any instant"
    );
    assert_eq!(tree.state_attr(opt_svelte, "data-active"), Some("true"));

    // Pressing Enter commits SvelteKit, closes popup, writes label into inline input, and reveals clear.
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Enter),
        Default::default(),
    );
    let committed = settle_single(&mut base, &mut tree, &mut store, chosen, true);
    assert_eq!(committed, UiValue::from("svelte"));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);

    assert_eq!(store.get(chosen), Some(&UiValue::from("svelte")));
    assert!(tree.layer_surface(content).is_none());
    assert_eq!(plain_text(&tree, input), "SvelteKit");
    assert!(
        tree.is_painted(clear),
        "clear button must appear once a value is selected"
    );

    // Re-clicking inline input opens full unfiltered list; typing non-matching text then Escape restores "SvelteKit".
    for event in click_events(center(&tree, input)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert!(tree.layer_surface(content).is_some());
    assert!(tree.is_painted(opt_next));
    assert!(tree.is_painted(opt_svelte));
    assert!(tree.is_painted(opt_astro));

    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::TextCommit("zzz".into()),
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(!tree.is_painted(opt_next));

    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Escape),
        Default::default(),
    );
    let attempt = tree.drain_dismiss_attempts().next().unwrap();
    assert!(base.resolve_collection_dismissal(&mut tree, &store, attempt, true));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert!(tree.layer_surface(content).is_none());
    assert_eq!(plain_text(&tree, input), "SvelteKit");

    // Clicking clear button commits Null, clears inline text, hides clear button, and keeps focus on input.
    for event in click_events(center(&tree, clear)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let cleared = settle_single(&mut base, &mut tree, &mut store, chosen, true);
    assert_eq!(cleared, UiValue::Null);
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);

    assert_eq!(store.get(chosen), Some(&UiValue::Null));
    assert_eq!(plain_text(&tree, input), "");
    assert!(!tree.is_painted(clear));
    assert_eq!(tree.focused_for_seat(SeatId::PRIMARY), Some(input));

    // Steady-state warmed flush allocates 0 B across compound inline Combobox.
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    let idle = allocation_counter::measure(|| {
        for _ in 0..32 {
            base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        }
    });
    assert_eq!(
        idle.count_total, 0,
        "steady-state compound inline Combobox flush must allocate 0 B: {idle:?}"
    );
}

#[test]
fn inline_combobox_clear_veto_restores_accepted_label() {
    let mut store = DataStore::new();
    let chosen = store.path("chosen");
    assert!(store.set(chosen, UiValue::from("next")));

    let (mut base, mut tree, mut store, mut mounted) =
        mount(COMPOUND_INLINE_COMBOBOX, "Main", store);
    let root = mounted.root();
    layout(&mut tree);

    let input = node(&tree, &store, &mounted, "combo_input");
    let clear = node(&tree, &store, &mounted, "combo_clear");
    assert_eq!(plain_text(&tree, input), "Next.js");
    assert!(tree.is_painted(clear));

    for event in click_events(center(&tree, clear)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let proposed = settle_single(&mut base, &mut tree, &mut store, chosen, false);
    assert_eq!(proposed, UiValue::Null);
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);

    assert_eq!(store.get(chosen), Some(&UiValue::from("next")));
    assert_eq!(plain_text(&tree, input), "Next.js");
    assert!(tree.is_painted(clear));
}

#[test]
fn compound_select_primitives_propagate_parts_without_manual_rebinding() {
    const SOURCE: &str = r#"@fret(1)
extern chosen: String?

component TestSelectRoot(inout value: String? = state(null)) wraps headless::Select {
    col(key: "sel_root", w: 220px, value <=>? value) {
        slot
    }
}

component TestSelectTrigger() {
    row(key: "sel_trigger", w: 220px, h: 36px, hit: .opaque, placeholder: "Choose...") @wire(headless::Select::Trigger) as export part trigger {
        slot
    }
}

component TestSelectValue() {
    text("Choose...", key: "sel_value", selectable: false) @wire(headless::Select::ValueLabel) as export part value_label
}

component TestSelectContent() {
    col(key: "sel_content", w: clamp(128px, .fit, 420px)) @wire(headless::Select::Content) as export part content {
        slot
    }
}

component TestSelectGroup(heading: String) {
    col(key: "sel_group", w: 100%) @wire(headless::Select::Group) as export part group {
        text(heading, selectable: false) @wire(headless::Select::GroupLabel) as export part group_label
        slot
    }
}

component TestSelectItem(item_key: String, label: String, key_name: String) {
    row(key: key_name, item_key: item_key, w: 100%, h: 30px, hit: .opaque, a11y_label: label) @wire(headless::Select::Option) as export part option {
        text(label, selectable: false) @wire(headless::Select::OptionLabel) as export part option_label
    }
}

export component Main() {
    col(w: 400px, h: 300px, pad: 16px) {
        TestSelectRoot(value <=> chosen) {
            TestSelectTrigger() {
                TestSelectValue()
            }
            TestSelectContent() {
                TestSelectGroup(heading: "Frameworks") {
                    TestSelectItem(item_key: "next", label: "Next.js", key_name: "sel_next")
                    TestSelectItem(item_key: "astro", label: "Astro", key_name: "sel_astro")
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let chosen = store.path("chosen");
    assert!(store.set(chosen, UiValue::from("astro")));

    let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
    let root = mounted.root();
    layout(&mut tree);

    let trigger = node(&tree, &store, &mounted, "sel_trigger");
    let value_label = node(&tree, &store, &mounted, "sel_value");
    let content = node(&tree, &store, &mounted, "sel_content");
    let opt_next = node(&tree, &store, &mounted, "sel_next");

    assert_eq!(plain_text(&tree, value_label), "Astro");

    for event in click_events(center(&tree, trigger)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);

    assert!(tree.layer_surface(content).is_some());
    assert_eq!(tree.layer_placement(content).unwrap().bounds.width, 220.0);

    for event in click_events(center(&tree, opt_next)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let committed = settle_single(&mut base, &mut tree, &mut store, chosen, true);
    assert_eq!(committed, UiValue::from("next"));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);

    assert_eq!(store.get(chosen), Some(&UiValue::from("next")));
    assert_eq!(plain_text(&tree, value_label), "Next.js");
    assert!(tree.layer_surface(content).is_none());
}

#[test]
fn inline_combobox_zero_alloc_across_selected_open_and_empty_states() {
    const LONG_KEY: &str = "framework_svelte_kit_production_long_key_0123456789";
    const SOURCE: &str = r#"@fret(1)
extern chosen: String?

component TestComboboxRoot(inout value: String? = state(null)) wraps headless::Combobox {
    col(key: "combo_root", w: 240px, value <=>? value) { slot }
}

export component Main() {
    col(w: 420px, h: 320px, pad: 16px) {
        TestComboboxRoot(value <=> chosen) {
            row(key: "combo_anchor", w: 240px, h: 36px, align_y: .center) @wire(headless::Combobox::Anchor) as export part anchor {
                text_input(key: "combo_input", w: 1fr, h: 32px, placeholder: "Choose...") @wire(headless::Combobox::Input) as export part input
                frame(key: "combo_clear", w: 24px, h: 24px, hit: .opaque, a11y_label: "Clear") @wire(headless::Combobox::Clear) as export part clear
                frame(key: "combo_trigger", w: 24px, h: 24px, hit: .opaque, a11y_label: "Options") @wire(headless::Combobox::Trigger) as export part trigger
            }
            col(key: "combo_content", w: clamp(128px, .fit, 420px)) @wire(headless::Combobox::Content) as export part content {
                row(key: "opt_long", item_key: "framework_svelte_kit_production_long_key_0123456789", w: 100%, h: 30px, hit: .opaque, a11y_label: "SvelteKit Long") @wire(headless::Combobox::Option) as export part option {
                    text("SvelteKit Long", selectable: false) @wire(headless::Combobox::OptionLabel) as export part option_label
                }
                row(key: "opt_next", item_key: "next", w: 100%, h: 30px, hit: .opaque, a11y_label: "Next.js") @wire(headless::Combobox::Option) as export part option {
                    text("Next.js", selectable: false) @wire(headless::Combobox::OptionLabel) as export part option_label
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let chosen = store.path("chosen");
    assert!(store.set(chosen, UiValue::from(LONG_KEY)));

    let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
    let root = mounted.root();
    layout(&mut tree);

    // 1. Closed with long String key selected.
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    let closed_selected = allocation_counter::measure(|| {
        for _ in 0..32 {
            base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        }
    });
    assert_eq!(
        closed_selected.count_total, 0,
        "steady-state closed selected flush must allocate 0 B: {closed_selected:?}"
    );

    // 2. Open with active filter query.
    let input = node(&tree, &store, &mounted, "combo_input");
    for event in click_events(center(&tree, input)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::TextCommit("kit".into()),
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    let open_filtering = allocation_counter::measure(|| {
        for _ in 0..32 {
            base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        }
    });
    assert_eq!(
        open_filtering.count_total, 0,
        "steady-state open filtering flush must allocate 0 B: {open_filtering:?}"
    );
}

#[test]
fn multi_combobox_clear_preserves_locked_and_disabled_items() {
    const SOURCE: &str = r#"@fret(1)
struct ChipMeta {
    id: RowKey
    label: String
    removable: Bool = true
    disabled: Bool = false
}

extern chosen: List<RowKey>

component MultiRoot(selected_items: List<ChipMeta>, inout value: List<RowKey> = state([])) wraps headless::Combobox {
    col(
        key: "combo_root",
        w: 280px,
        multiple: true,
        selected_items: selected_items,
        value <=>? value,
    ) {
        slot
    }
}

export component Main() {
    let meta: List<ChipMeta> = [
        { id: 1u64, label: "Locked Remote", removable: false, disabled: false },
        { id: 2u64, label: "Disabled Chip", removable: true, disabled: true },
        { id: 3u64, label: "Normal", removable: true, disabled: false },
    ]
    col(w: 420px, h: 320px, pad: 16px) {
        MultiRoot(selected_items: meta, value <=> chosen) {
            row(key: "combo_anchor", w: 280px, h: 36px, align_y: .center) @wire(headless::Combobox::Anchor) as export part anchor {
                row(key: "chip_disabled", item_key: 2u64, disabled: true) @wire(headless::Combobox::Chip) as export part chip {
                    text("Disabled Chip", selectable: false)
                }
                text_input(key: "combo_input", w: 1fr, h: 32px, placeholder: "Filter...") @wire(headless::Combobox::Input) as export part input
                frame(key: "combo_clear", w: 24px, h: 24px, hit: .opaque, a11y_label: "Clear") @wire(headless::Combobox::Clear) as export part clear
            }
            col(key: "combo_content", w: 280px) @wire(headless::Combobox::Content) as export part content {
                row(key: "opt_normal", item_key: 3u64, w: 100%, h: 30px, hit: .opaque, a11y_label: "Normal") @wire(headless::Combobox::Option) as export part option {
                    text("Normal", selectable: false) @wire(headless::Combobox::OptionLabel) as export part option_label
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let chosen = store.path("chosen");
    assert!(store.set(
        chosen,
        UiValue::List(std::sync::Arc::from([
            UiValue::U64(1),
            UiValue::U64(2),
            UiValue::U64(3),
        ]))
    ));

    let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
    let root = mounted.root();
    layout(&mut tree);

    let input = node(&tree, &store, &mounted, "combo_input");
    let clear = node(&tree, &store, &mounted, "combo_clear");
    assert!(tree.is_painted(clear));

    // Clicking clear removes only 3u64 ("Normal"), preserving 1u64 (locked remote) and 2u64 (disabled chip) in order.
    for event in click_events(center(&tree, clear)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let committed = settle_single(&mut base, &mut tree, &mut store, chosen, true);
    assert_eq!(
        committed,
        UiValue::List(std::sync::Arc::from([UiValue::U64(1), UiValue::U64(2)]))
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);

    // With only non-removable items left and no query, clear hides automatically.
    assert!(!tree.is_painted(clear));

    // Typing a query while only locked items exist re-shows clear; clicking clears ONLY the query.
    for event in click_events(center(&tree, input)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::TextCommit("abc".into()),
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert!(tree.is_painted(clear));

    for event in click_events(center(&tree, clear)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert_eq!(plain_text(&tree, input), "");
    assert_eq!(
        store.get(chosen),
        Some(&UiValue::List(std::sync::Arc::from([
            UiValue::U64(1),
            UiValue::U64(2),
        ])))
    );
    assert!(!tree.is_painted(clear));
}

#[test]
fn read_only_inline_input_blocks_clear_click_and_semantic_activate() {
    const SOURCE: &str = r#"@fret(1)
extern chosen: String?

component ReadOnlyComboRoot(inout value: String? = state(null)) wraps headless::Combobox {
    col(key: "combo_root", w: 240px, value <=>? value) { slot }
}

export component Main() {
    col(w: 420px, h: 320px, pad: 16px) {
        ReadOnlyComboRoot(value <=> chosen) {
            row(key: "combo_anchor", w: 240px, h: 36px, align_y: .center) @wire(headless::Combobox::Anchor) as export part anchor {
                text_input(key: "combo_input", w: 1fr, h: 32px, read_only: true) @wire(headless::Combobox::Input) as export part input
                frame(key: "combo_clear", w: 24px, h: 24px, hit: .opaque, a11y_label: "Clear") @wire(headless::Combobox::Clear) as export part clear
            }
            col(key: "combo_content", w: 240px) @wire(headless::Combobox::Content) as export part content {
                row(key: "opt_next", item_key: "next", w: 100%, h: 30px, hit: .opaque, a11y_label: "Next.js") @wire(headless::Combobox::Option) as export part option {
                    text("Next.js", selectable: false) @wire(headless::Combobox::OptionLabel) as export part option_label
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let chosen = store.path("chosen");
    assert!(store.set(chosen, UiValue::from("next")));

    let (mut base, mut tree, mut store, mounted) = mount(SOURCE, "Main", store);
    let root = mounted.root();
    layout(&mut tree);

    let clear = node(&tree, &store, &mounted, "combo_clear");
    let sem = tree.control_semantics(clear).unwrap();
    assert!(sem.aria_disabled);
    assert!(sem.actions.is_empty());

    // Pointer click on clear must not produce a write action.
    for event in click_events(center(&tree, clear)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, UiAction::SetPath { .. })),
        "read_only input must block CLEAR pointer click: {actions:?}"
    );

    // Semantic ACTIVATE on clear must also be rejected.
    let clear_sem_id = tree.semantics_id(clear);
    let dispatch = base.dispatch_semantic_detailed(
        &mut tree,
        &mut store,
        root,
        SeatId::PRIMARY,
        fret_core::semantics::SemanticActionRequest {
            target: clear,
            action: SemanticsActions::ACTIVATE,
            semantics_id: clear_sem_id,
            numeric: None,
        },
    );
    assert!(dispatch.edit_key.is_none());
    assert_eq!(store.get(chosen), Some(&UiValue::from("next")));
}

#[test]
fn inline_combobox_a11y_roles_expand_collapse_and_topology_reset() {
    const SOURCE: &str = r#"@fret(1)
extern chosen: String?
extern popup_search: Bool

component TopologyComboRoot(inout value: String? = state(null)) wraps headless::Combobox {
    col(key: "combo_root", w: 240px, value <=>? value) { slot }
}

export component Main() {
    col(w: 420px, h: 320px, pad: 16px) {
        TopologyComboRoot(value <=> chosen) {
            frame(key: "combo_trigger", w: 24px, h: 24px, hit: .opaque, a11y_label: "Options") @wire(headless::Combobox::Trigger) as export part trigger
            if popup_search {
                col(key: "combo_content", w: 240px) @wire(headless::Combobox::Content) as export part content {
                    text_input(key: "combo_popup_input", w: 100%, h: 32px, a11y_label: "Search") @wire(headless::Combobox::Input) as export part input
                    row(key: "opt_next", item_key: "next", w: 100%, h: 30px, hit: .opaque, a11y_label: "Next.js") @wire(headless::Combobox::Option) as export part option {
                        text("Next.js", selectable: false) @wire(headless::Combobox::OptionLabel) as export part option_label
                    }
                }
            } else {
                row(key: "combo_anchor", w: 240px, h: 36px, align_y: .center) @wire(headless::Combobox::Anchor) as export part anchor {
                    text_input(key: "combo_input", w: 1fr, h: 32px, a11y_label: "Framework") @wire(headless::Combobox::Input) as export part input
                }
                col(key: "combo_content", w: 240px) @wire(headless::Combobox::Content) as export part content {
                    row(key: "opt_next", item_key: "next", w: 100%, h: 30px, hit: .opaque, a11y_label: "Next.js") @wire(headless::Combobox::Option) as export part option {
                        text("Next.js", selectable: false) @wire(headless::Combobox::OptionLabel) as export part option_label
                    }
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let _chosen = store.path("chosen");
    let popup_search = store.path("popup_search");
    assert!(store.set(popup_search, UiValue::Bool(false)));

    let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
    let root = mounted.root();
    layout(&mut tree);

    let input = node(&tree, &store, &mounted, "combo_input");
    let trigger = node(&tree, &store, &mounted, "combo_trigger");
    let content = node(&tree, &store, &mounted, "combo_content");

    // Inline mode: input owns Role::ComboBox + HasPopup::ListBox + EXPAND; trigger is auxiliary Role::Button.
    let input_sem = tree.control_semantics(input).unwrap();
    assert_eq!(input_sem.role, SemanticsRole::ComboBox);
    assert_eq!(input_sem.has_popup, Some(HasPopup::ListBox));
    assert!(input_sem.actions.contains(SemanticsActions::EXPAND));
    assert!(!input_sem.actions.contains(SemanticsActions::COLLAPSE));

    let trigger_sem = tree.control_semantics(trigger).unwrap();
    assert_eq!(trigger_sem.role, SemanticsRole::Button);
    assert_eq!(trigger_sem.has_popup, None);
    assert!(!trigger_sem.actions.contains(SemanticsActions::EXPAND));
    assert_eq!(tree.focus_mode(trigger), FocusMode::None);
    assert_eq!(tree.focus_on_pointer(trigger), FocusOnPointer::KeepPrior);

    // Semantic EXPAND / COLLAPSE on input actually opens and closes the popup.
    let input_sem_id = tree.semantics_id(input);
    base.dispatch_semantic(
        &mut tree,
        &mut store,
        root,
        SeatId::PRIMARY,
        fret_core::semantics::SemanticActionRequest {
            target: input,
            action: SemanticsActions::EXPAND,
            semantics_id: input_sem_id,
            numeric: None,
        },
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert!(tree.layer_surface(content).is_some());
    assert!(
        tree.control_semantics(input)
            .unwrap()
            .actions
            .contains(SemanticsActions::COLLAPSE)
    );

    let input_sem_id = tree.semantics_id(input);
    base.dispatch_semantic(
        &mut tree,
        &mut store,
        root,
        SeatId::PRIMARY,
        fret_core::semantics::SemanticActionRequest {
            target: input,
            action: SemanticsActions::COLLAPSE,
            semantics_id: input_sem_id,
            numeric: None,
        },
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(tree.layer_surface(content).is_none());

    // Dynamically switching back to popup-search while preserving trigger's node identity restores ComboBox + FocusOnPointer::Default.
    assert!(store.set(popup_search, UiValue::Bool(true)));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    let trigger_after = node(&tree, &store, &mounted, "combo_trigger");
    assert_eq!(trigger_after, trigger);
    let trigger_after_sem = tree.control_semantics(trigger_after).unwrap();
    assert_eq!(trigger_after_sem.role, SemanticsRole::ComboBox);
    assert!(trigger_after_sem.actions.contains(SemanticsActions::EXPAND));
    assert_eq!(tree.focus_mode(trigger_after), FocusMode::All);
    assert_eq!(
        tree.focus_on_pointer(trigger_after),
        FocusOnPointer::Default
    );
}

#[test]
fn inline_combobox_clear_blocked_during_pending_ime_commit() {
    let mut store = DataStore::new();
    let chosen = store.path("chosen");
    assert!(store.set(chosen, UiValue::from("next")));

    let (mut base, mut tree, mut store, mut mounted) =
        mount(COMPOUND_INLINE_COMBOBOX, "Main", store);
    let root = mounted.root();
    layout(&mut tree);

    let input = node(&tree, &store, &mounted, "combo_input");
    let clear = node(&tree, &store, &mounted, "combo_clear");
    for event in click_events(center(&tree, input)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();

    // Non-empty preedit followed by empty preedit leaves IME in Pending commit state.
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::ImePreedit {
            text: "ni".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::ImePreedit {
            text: "".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(tree.marked_range_utf16(input).is_none());
    assert!(tree.text_commit_is_ime(input));
    assert!(tree.control_semantics(clear).unwrap().aria_disabled);

    for event in click_events(center(&tree, clear)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert!(
        !actions
            .iter()
            .any(|action| matches!(action, UiAction::SetPath { .. })),
        "CLEAR must not fire while IME commit is pending"
    );
    assert_eq!(store.get(chosen), Some(&UiValue::from("next")));
}

#[test]
fn inline_combobox_clear_veto_preserves_open_query_until_accepted() {
    let mut store = DataStore::new();
    let chosen = store.path("chosen");
    assert!(store.set(chosen, UiValue::from("next")));

    let (mut base, mut tree, mut store, mut mounted) =
        mount(COMPOUND_INLINE_COMBOBOX, "Main", store);
    let root = mounted.root();
    layout(&mut tree);

    let input = node(&tree, &store, &mounted, "combo_input");
    let clear = node(&tree, &store, &mounted, "combo_clear");
    let opt_next = node(&tree, &store, &mounted, "opt_next");
    let opt_svelte = node(&tree, &store, &mounted, "opt_svelte");

    for event in click_events(center(&tree, input)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);

    assert!(tree.set_text_selection_utf16(input, [0, 7]));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::TextCommit("svelte".into()),
        Default::default(),
    );
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert!(!tree.is_painted(opt_next));
    assert!(tree.is_painted(opt_svelte));

    // Clicking clear then rejecting the write must preserve the active "svelte" query and filtered list.
    for event in click_events(center(&tree, clear)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let rejected = settle_single(&mut base, &mut tree, &mut store, chosen, false);
    assert_eq!(rejected, UiValue::Null);
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);

    assert_eq!(store.get(chosen), Some(&UiValue::from("next")));
    assert_eq!(plain_text(&tree, input), "svelte");
    assert!(!tree.is_painted(opt_next));
    assert!(tree.is_painted(opt_svelte));

    // Clicking clear again and accepting clears both selection and search query.
    for event in click_events(center(&tree, clear)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let accepted = settle_single(&mut base, &mut tree, &mut store, chosen, true);
    assert_eq!(accepted, UiValue::Null);
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);

    assert_eq!(store.get(chosen), Some(&UiValue::Null));
    assert_eq!(plain_text(&tree, input), "");
    assert!(tree.is_painted(opt_next));
    assert!(tree.is_painted(opt_svelte));
}

#[test]
fn sibling_anchor_preserves_logical_opener_and_resyncs_while_open() {
    const SOURCE: &str = r#"@fret(1)
extern chosen: String?
extern explicit_anchor: Bool

component SiblingAnchorRoot(inout value: String? = state(null)) wraps headless::Combobox {
    col(key: "combo_root", w: 340px, gap: 4px, value <=>? value) { slot }
}

export component Main() {
    col(w: 420px, h: 320px, pad: 16px) {
        SiblingAnchorRoot(value <=> chosen) {
            if explicit_anchor {
                frame(key: "anchor_wide", w: 320px, h: 8px) @wire(headless::Combobox::Anchor) as export part anchor
            }
            row(w: 240px, h: 36px, align_y: .center) {
                text_input(key: "combo_input", w: 200px, h: 32px) @wire(headless::Combobox::Input) as export part input
                frame(key: "combo_clear", w: 24px, h: 24px, hit: .opaque, a11y_label: "Clear") @wire(headless::Combobox::Clear) as export part clear
            }
            col(key: "combo_content", w: clamp(128px, .fit, 420px)) @wire(headless::Combobox::Content) as export part content {
                row(key: "opt_next", item_key: "next", w: 100%, h: 30px, hit: .opaque, a11y_label: "Next.js") @wire(headless::Combobox::Option) as export part option {
                    text("Next.js", selectable: false) @wire(headless::Combobox::OptionLabel) as export part option_label
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let chosen = store.path("chosen");
    let explicit_anchor = store.path("explicit_anchor");
    assert!(store.set(chosen, UiValue::from("next")));
    assert!(store.set(explicit_anchor, UiValue::Bool(false)));

    let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
    let root = mounted.root();
    layout(&mut tree);

    let input = node(&tree, &store, &mounted, "combo_input");
    let content = node(&tree, &store, &mounted, "combo_content");

    // 1. Open without explicit anchor -> popup matches fallback input width (200px).
    for event in click_events(center(&tree, input)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert!(tree.layer_surface(content).is_some());
    assert_eq!(tree.layer_placement(content).unwrap().bounds.width, 200.0);

    // 2. Mounting explicit sibling anchor while open dynamically updates placement width to 320px without closing.
    assert!(store.set(explicit_anchor, UiValue::Bool(true)));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert!(tree.layer_surface(content).is_some());
    assert_eq!(tree.layer_placement(content).unwrap().bounds.width, 320.0);

    // 3. Clicking sibling input while anchored to sibling anchor must NOT dismiss popup as an outside click.
    for event in click_events(center(&tree, input)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    assert!(tree.drain_dismiss_attempts().next().is_none());
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    assert!(tree.layer_surface(content).is_some());

    // 4. Unmounting the active explicit anchor retires the detached popup cleanly without leaving stale open state.
    assert!(store.set(explicit_anchor, UiValue::Bool(false)));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert!(tree.layer_surface(content).is_none());
}

#[test]
fn single_select_combobox_respects_close_on_select_false() {
    const SOURCE: &str = r#"@fret(1)
extern chosen: String?

component KeepOpenComboRoot(inout value: String? = state(null)) wraps headless::Combobox {
    col(key: "combo_root", w: 240px, close_on_select: false, value <=>? value) { slot }
}

export component Main() {
    col(w: 420px, h: 320px, pad: 16px) {
        KeepOpenComboRoot(value <=> chosen) {
            row(key: "combo_anchor", w: 240px, h: 36px, align_y: .center) @wire(headless::Combobox::Anchor) as export part anchor {
                text_input(key: "combo_input", w: 1fr, h: 32px) @wire(headless::Combobox::Input) as export part input
                frame(key: "combo_trigger", w: 24px, h: 24px, hit: .opaque, a11y_label: "Options") @wire(headless::Combobox::Trigger) as export part trigger
            }
            col(key: "combo_content", w: 240px) @wire(headless::Combobox::Content) as export part content {
                row(key: "opt_next", item_key: "next", w: 100%, h: 30px, hit: .opaque, a11y_label: "Next.js") @wire(headless::Combobox::Option) as export part option {
                    text("Next.js", selectable: false) @wire(headless::Combobox::OptionLabel) as export part option_label
                }
                row(key: "opt_svelte", item_key: "svelte", w: 100%, h: 30px, hit: .opaque, a11y_label: "SvelteKit") @wire(headless::Combobox::Option) as export part option {
                    text("SvelteKit", selectable: false) @wire(headless::Combobox::OptionLabel) as export part option_label
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let chosen = store.path("chosen");

    let (mut base, mut tree, mut store, mut mounted) = mount(SOURCE, "Main", store);
    let root = mounted.root();
    layout(&mut tree);

    let trigger = node(&tree, &store, &mounted, "combo_trigger");
    let content = node(&tree, &store, &mounted, "combo_content");
    let opt_svelte = node(&tree, &store, &mounted, "opt_svelte");

    for event in click_events(center(&tree, trigger)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);
    assert!(tree.layer_surface(content).is_some());

    for event in click_events(center(&tree, opt_svelte)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let committed = settle_single(&mut base, &mut tree, &mut store, chosen, true);
    assert_eq!(committed, UiValue::from("svelte"));
    base.flush(&mut tree, &mut store, &mut mounted).unwrap();
    layout(&mut tree);

    assert_eq!(store.get(chosen), Some(&UiValue::from("svelte")));
    assert!(
        tree.layer_surface(content).is_some(),
        "single-select Combobox with close_on_select: false must stay open after selection"
    );
}
