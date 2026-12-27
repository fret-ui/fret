use std::time::Duration;

use allocation_counter::measure;
use fret_base::{BaseRuntime, CONTROL_TAGS, WriteOutcome};
use fret_core::{
    EditMode, EditPhase, FocusMode, InputDeviceId, InputEvent, InputRoutePolicy, KeyCode,
    KeyStroke, Modifiers, PhysicalSequenceId, PointerButton, PointerId, PointerSequenceKey, SeatId,
    UiAction, UiTree,
    behaviors::{PlacementSide, PlacementTarget},
    input::{DragKindId, DragPayload, PointerPhase},
    layout::{LayoutPass, ViewportMetrics},
    semantics::{HasPopup, SemanticActionRequest, SemanticsActions, SemanticsRole},
    text::TextLayoutCache,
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

fn pointer_move(point: [f32; 2]) -> InputEvent {
    PointerPhase::Move([16.0, 0.0]).at(PointerId::Mouse, point)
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

fn layout_with_text(tree: &mut UiTree, text: &mut TextLayoutCache) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([480.0, 360.0])).with_text(text, 1.0));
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
    layout(tree);
    actions
}

fn flush_all_with_text(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBlueprint,
    text: &mut TextLayoutCache,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    for _ in 0..3 {
        base.flush(tree, store, mounted).unwrap();
        let batch = store.publish_frame(tree, [&mut *mounted]).unwrap();
        actions.extend(batch.into_actions());
        base.flush(tree, store, mounted).unwrap();
        layout_with_text(tree, text);
        base.sync_layout_with_text(tree, text);
    }
    layout_with_text(tree, text);
    actions
}

#[test]
fn popover_separate_trigger_and_anchor_targets_anchor_toggles_and_tracks_anchor_visibility() {
    let source = r#"@fret(1)
extern hide_anchor: Bool
export component Main() {
    col(w: 480px, h: 360px, gap: 16px, pad: 12px) {
        popover(key: "pop", side: .bottom, align: .start) {
            col(gap: 12px) {
                button(key: "trig", value: "Toggle", w: 96px, h: 32px) @wire(headless::Popover::Trigger) as export part trigger
                scroll_view(key: "scroll", w: 220px, h: 72px) {
                    col(h: 260px) {
                        row(key: "anchor_box", w: 140px, h: 32px, visible: !hide_anchor)
                            @wire(headless::Popover::PopoverAnchor) as export part popover_anchor {
                            text("Anchor target")
                        }
                    }
                }
            }
            col(key: "panel", w: 180px, h: 80px) @wire(headless::Popover::Content) as export part content {
                text("Anchored to anchor_box")
                button(key: "inside", value: "Inside", w: 60px, h: 24px)
            }
        }
        button(key: "outside", value: "Outside", w: 80px, h: 28px)
    }
}
"#;
    let mut store = DataStore::new();
    let hide_anchor = store.path("hide_anchor");
    assert!(store.set(hide_anchor, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let trig = node(&tree, &store, &mounted, "trig");
    let anchor_box = node(&tree, &store, &mounted, "anchor_box");
    let scroll = node(&tree, &store, &mounted, "scroll");
    let panel = node(&tree, &store, &mounted, "panel");
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);

    // Clicking trigger opens popover anchored to anchor_box (NOT trig).
    for event in click_events(center(&tree, trig)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel).unwrap().target,
        PlacementTarget::Anchor(anchor_box),
        "Popover with PopoverAnchor must anchor to anchor_box, not trigger"
    );
    assert_eq!(tree.state_attr(panel, "data-anchor-hidden"), None);

    // Scrolling anchor_box out of view hides popover and sets data-anchor-hidden="true"
    // even while trigger remains fully visible!
    assert!(tree.set_scroll_offset(scroll, [0.0, 140.0]));
    base.sync_overlay_layout(&mut tree, root);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(tree.state_attr(panel, "data-anchor-hidden"), Some("true"));

    // Scrolling anchor_box back into view restores popover cleanly.
    assert!(tree.set_scroll_offset(scroll, [0.0, 0.0]));
    base.sync_overlay_layout(&mut tree, root);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(tree.state_attr(panel, "data-anchor-hidden"), None);

    // Hiding anchor_box via visible: false sets data-anchor-hidden="true" and parks popover.
    assert!(store.set(hide_anchor, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(tree.state_attr(panel, "data-anchor-hidden"), Some("true"));

    // Showing anchor_box again restores popover cleanly.
    assert!(store.set(hide_anchor, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(tree.state_attr(panel, "data-anchor-hidden"), None);

    // Clicking separate trigger while open toggles popover CLOSED cleanly (no close-then-reopen).
    for event in click_events(center(&tree, trig)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.overlay_state(&tree, pop).unwrap().presented,
        "clicking separate PopoverTrigger while open must toggle closed"
    );

    // Re-open via trigger, then clicking anchor_box (outside content and trigger) dismisses it.
    for event in click_events(center(&tree, trig)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);

    for event in click_events(center(&tree, anchor_box)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
}

#[test]
fn popover_rtl_layout_direction_follows_anchor() {
    let source = r#"@fret(1)
export component Main() {
    row(w: 480px, h: 360px, pad: 120px) {
        popover(key: "pop", default_open: true, side: .start) {
            col(gap: 12px) {
                button(key: "trig", value: "Open", w: 80px, h: 28px) @wire(headless::Popover::Trigger) as export part trigger
                row(direction: .rtl) {
                    row(key: "rtl_anchor", w: 100px, h: 32px) @wire(headless::Popover::PopoverAnchor) as export part popover_anchor
                }
            }
            col(key: "panel", w: 120px, h: 48px) @wire(headless::Popover::Content) as export part content
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let panel = node(&tree, &store, &mounted, "panel");
    let rtl_anchor = node(&tree, &store, &mounted, "rtl_anchor");
    let placed = tree.layer_placement(panel).unwrap();
    assert_eq!(placed.target, PlacementTarget::Anchor(rtl_anchor));
    assert_eq!(
        placed.side,
        PlacementSide::Right,
        "inline_start on RTL PopoverAnchor must resolve to Right"
    );
}

#[test]
fn controlled_anchor_only_popover_presents_and_dismisses_and_anchorless_popover_stays_parked() {
    // Part A: Controlled anchor-only Popover (NO trigger part).
    let source = r#"@fret(1)
extern shown: Bool
export component Main() {
    col(w: 480px, h: 360px, pad: 24px, gap: 20px) {
        popover(key: "pop", open <=> shown, side: .bottom) {
            row(key: "anchor_box", w: 160px, h: 36px) @wire(headless::Popover::PopoverAnchor) as export part popover_anchor {
                text("Search input anchor")
            }
            col(key: "panel", w: 180px, h: 90px) @wire(headless::Popover::Content) as export part content {
                text("Suggestions")
                button(key: "close_btn", value: "Close", w: 72px, h: 28px) @wire(headless::Popover::Close) as export part close
            }
        }
        button(key: "outside", value: "Outside", w: 90px, h: 32px)
    }
}
"#;
    let mut store = DataStore::new();
    let shown = store.path("shown");
    assert!(store.set(shown, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let anchor_box = node(&tree, &store, &mounted, "anchor_box");
    let panel = node(&tree, &store, &mounted, "panel");
    let close_btn = node(&tree, &store, &mounted, "close_btn");
    let outside = node(&tree, &store, &mounted, "outside");

    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel).unwrap().target,
        PlacementTarget::Anchor(anchor_box)
    );

    let accept_close = |base: &mut BaseRuntime,
                        tree: &mut UiTree,
                        store: &mut DataStore,
                        mounted: &mut MountedBlueprint,
                        actions: &[UiAction]| {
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
            .expect("controlled popover dismissal must propose open=false");
        let next_rev = store.revision(shown).unwrap() + 1;
        assert!(store.set(shown, UiValue::Bool(false)));
        assert!(base.acknowledge_write(
            tree,
            store,
            key,
            WriteOutcome::Accepted {
                canonical: UiValue::Bool(false),
                revision: next_rev,
            },
        ));
        flush_all(base, tree, store, mounted);
    };

    // 1. Dismiss via Escape.
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Escape),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    accept_close(&mut base, &mut tree, &mut store, &mut mounted, &actions);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);

    // 2. Re-open and dismiss via outside press.
    assert!(store.set(shown, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    for event in click_events(center(&tree, outside)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    accept_close(&mut base, &mut tree, &mut store, &mut mounted, &actions);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);

    // 3. Re-open and dismiss via close part.
    assert!(store.set(shown, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    for event in click_events(center(&tree, close_btn)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    accept_close(&mut base, &mut tree, &mut store, &mut mounted, &actions);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);

    // Part B: Popover with NEITHER trigger NOR anchor must remain non-presenting.
    let anchorless = r#"@fret(1)
export component Main() {
    col(w: 480px, h: 360px) {
        popover(key: "pop", default_open: true) {
            col(key: "panel", w: 140px, h: 60px) @wire(headless::Popover::Content) as export part content {
                text("Orphaned popover")
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(anchorless, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    assert!(
        !base.overlay_state(&tree, pop).unwrap().presented,
        "Popover with neither trigger nor anchor must stay parked"
    );
}

#[test]
fn popover_display_contents_trigger_resolves_anchor_and_supports_all_activations_and_spring_load() {
    // Part A: Wrapped Button WITH on press.
    let source = r#"@fret(1)
action trigger_pressed()
component TriggerBtn() wraps headless::Button {
    row(key: "inner_btn", w: 120px, h: 36px, a11y_label: "Open popover")
        @wire(headless::Button::Trigger) as export part trigger {
        on press => emit trigger_pressed()
        text("Open popover")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 24px, gap: 16px) {
        row(key: "drag_source", w: 80px, h: 28px)
        popover(key: "pop", spring_load_delay: 25) {
            col(key: "trig_wrap", display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                TriggerBtn()
            }
            col(key: "panel", w: 200px, h: 90px) @wire(headless::Popover::Content) as export part content {
                text("Wrapped popover")
                button(key: "inside", value: "Inside", w: 72px, h: 28px)
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let trig_wrap = node(&tree, &store, &mounted, "trig_wrap");
    let inner_btn = node(&tree, &store, &mounted, "inner_btn");
    let panel = node(&tree, &store, &mounted, "panel");

    // Wrapper stays transparent; wrapped Button gets popup semantics.
    assert_eq!(tree.focus_mode(trig_wrap), FocusMode::None);
    assert_eq!(
        tree.semantic_node(trig_wrap).unwrap().role,
        SemanticsRole::Box
    );
    let btn_sem = tree.semantic_node(inner_btn).unwrap();
    assert_eq!(btn_sem.role, SemanticsRole::Button);
    assert_eq!(btn_sem.has_popup, Some(HasPopup::Dialog));
    assert_eq!(btn_sem.controls, [panel]);
    assert!(btn_sem.actions.contains(SemanticsActions::ACTIVATE));

    // 1. Pointer click opens popover anchored to inner_btn (NOT trig_wrap!) and fires press once.
    for event in click_events(center(&tree, inner_btn)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel).unwrap().target,
        PlacementTarget::Anchor(inner_btn),
        "Display::Contents PopoverTrigger must anchor to wrapped Button, not wrapper"
    );
    assert_eq!(trigger_names(&store, &actions), ["trigger_pressed"]);

    // Clicking wrapped Button again toggles closed cleanly.
    for event in click_events(center(&tree, inner_btn)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["trigger_pressed"]);

    // 2. Enter key opens, Escape closes and restores focus to inner_btn.
    assert!(tree.set_focus_in(root, inner_btn));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Enter),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["trigger_pressed"]);

    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Escape),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(tree.focused(), Some(inner_btn));

    // 3. Space keydown/repeat does not open; Space keyup opens once.
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Space),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down_repeat(KeyCode::Space),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_up(KeyCode::Space),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["trigger_pressed"]);

    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Escape),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);

    // 4. AccessKit semantic ACTIVATE opens and closes.
    let open_res = semantic_activate(&mut base, &mut tree, &mut store, root, inner_btn);
    assert!(open_res.handled);
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["trigger_pressed"]);

    let close_res = semantic_activate(&mut base, &mut tree, &mut store, root, inner_btn);
    assert!(close_res.handled);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);

    // 5. Spring-load dwell on wrapped Display::Contents PopoverTrigger opens popover.
    let drag_source = node(&tree, &store, &mounted, "drag_source");
    tree.set_drag_source(drag_source, Some(DragPayload::new(DragKindId(1), 7)));
    tree.sample_frame_time(10_000_000);
    let key = PointerSequenceKey {
        device: InputDeviceId(19),
        pointer: PointerId::Mouse,
        button: PointerButton::Primary,
        sequence: PhysicalSequenceId(1),
    };
    let drag_start = center(&tree, drag_source);
    let inner_center = center(&tree, inner_btn);
    let gesture = tree
        .begin_pointer_sequence(root, SeatId::PRIMARY, key, drag_start, 1)
        .unwrap();
    tree.register_transfer_drag_candidate(gesture, drag_source, 1, 6.0, false)
        .unwrap();
    assert!(tree.seal_pointer_sequence(gesture).is_empty());
    let _ = tree.advance_pointer_sequence(key, [drag_start[0] + 12.0, drag_start[1]], 2);
    let _ = tree.dispatch_transfer_drag(
        root,
        key,
        PointerPhase::Move([0.0; 2]),
        inner_center,
        Default::default(),
    );
    assert!(
        tree.surface_wake_snapshot(root, tree.frame_monotonic_ns())
            .unwrap()
            .sources
            .iter()
            .any(|src| src.reason == fret_core::WakeReason::SpringLoad),
        "spring-load wake must arm on wrapped Display::Contents PopoverTrigger"
    );
    for (frame, ms) in [(1, 34), (2, 35)] {
        tree.sample_frame_time(ms * 1_000_000);
        let _ = tree.tick_animations(0.0);
        base.advance(&mut tree, &mut store, frame, Duration::ZERO);
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        base.overlay_state(&tree, pop).unwrap().presented,
        "spring-load dwell must open Popover on wrapped Display::Contents trigger"
    );

    // Part B: Silent wrapped Button (NO on press) still advertises ACTIVATE and toggles Popover.
    let silent_source = r#"@fret(1)
component SilentTriggerBtn() wraps headless::Button {
    row(key: "silent_btn", w: 120px, h: 36px, a11y_label: "Silent open") @wire(headless::Button::Trigger) as export part trigger {
        text("Silent open")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 24px) {
        popover(key: "pop") {
            col(key: "trig_wrap", display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                SilentTriggerBtn()
            }
            col(key: "panel", w: 180px, h: 72px) @wire(headless::Popover::Content) as export part content {
                text("Silent trigger popover")
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) =
        mount(silent_source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let silent_btn = node(&tree, &store, &mounted, "silent_btn");
    let panel = node(&tree, &store, &mounted, "panel");
    let sem = tree.semantic_node(silent_btn).unwrap();
    assert_eq!(sem.has_popup, Some(HasPopup::Dialog));
    assert_eq!(sem.controls, [panel]);
    assert!(
        sem.actions.contains(SemanticsActions::ACTIVATE),
        "silent wrapped Button inside PopoverTrigger must advertise ACTIVATE"
    );

    let res = semantic_activate(&mut base, &mut tree, &mut store, root, silent_btn);
    assert!(res.handled);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel).unwrap().target,
        PlacementTarget::Anchor(silent_btn)
    );
}

#[test]
fn popover_display_contents_anchor_resolves_inner_laid_out_element_and_scroll_hides() {
    let source = r#"@fret(1)
export component Main() {
    col(w: 480px, h: 360px, pad: 12px) {
        popover(key: "pop", default_open: true) {
            scroll_view(key: "scroll", w: 220px, h: 72px) {
                col(h: 260px) {
                    col(key: "anchor_wrap", display: .contents) @wire(headless::Popover::PopoverAnchor) as export part popover_anchor {
                        row(key: "nested_contents", display: .contents) {
                            row(key: "inner_anchor", w: 130px, h: 32px) {
                                text("Real anchor box")
                            }
                        }
                    }
                }
            }
            col(key: "panel", w: 160px, h: 64px) @wire(headless::Popover::Content) as export part content {
                text("Anchored through Display::Contents")
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let inner_anchor = node(&tree, &store, &mounted, "inner_anchor");
    let scroll = node(&tree, &store, &mounted, "scroll");
    let panel = node(&tree, &store, &mounted, "panel");

    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel).unwrap().target,
        PlacementTarget::Anchor(inner_anchor),
        "Display::Contents PopoverAnchor must resolve through nested Display::Contents to inner_anchor"
    );

    // Scrolling inner_anchor out of scroll_view hides popover and sets data-anchor-hidden="true".
    assert!(tree.set_scroll_offset(scroll, [0.0, 140.0]));
    base.sync_overlay_layout(&mut tree, root);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(tree.state_attr(panel, "data-anchor-hidden"), Some("true"));

    // Scrolling back restores popover.
    assert!(tree.set_scroll_offset(scroll, [0.0, 0.0]));
    base.sync_overlay_layout(&mut tree, root);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(tree.state_attr(panel, "data-anchor-hidden"), None);
}

#[test]
fn popover_display_contents_close_supports_wrapped_button_and_hold_button_across_all_inputs() {
    let source = r#"@fret(1)
action close_pressed()
action held_close()
extern delegate_close: Bool
component CloseBtn() wraps headless::Button {
    row(key: "close_btn", w: 96px, h: 32px, a11y_label: "Close popover") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit close_pressed()
        text("Close")
    }
}
component SilentCloseBtn() wraps headless::Button {
    row(key: "silent_close", w: 96px, h: 32px, a11y_label: "Dismiss") @wire(headless::Button::Trigger) as export part trigger {
        text("Dismiss")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 16px) {
        popover(key: "pop", delegate_close: delegate_close) {
            button(key: "trig", value: "Open", w: 90px, h: 32px) @wire(headless::Popover::Trigger) as export part trigger
            col(key: "panel", w: 260px, h: 160px, gap: 8px) @wire(headless::Popover::Content) as export part content {
                col(key: "close_wrap", display: .contents) @wire(headless::Popover::Close) as export part close {
                    CloseBtn()
                }
                col(key: "silent_close_wrap", display: .contents) @wire(headless::Popover::Close) as export part close {
                    SilentCloseBtn()
                }
                col(key: "hold_close_wrap", display: .contents) @wire(headless::Popover::Close) as export part close {
                    hold_button(key: "hold_btn", hold_ms: 100) {
                        on press => emit held_close()
                        row(key: "hold_face", w: 120px, h: 32px, a11y_label: "Hold to close")
                            @wire(headless::HoldButton::Trigger) as export part trigger {
                            text("Hold to close")
                        }
                    }
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let delegate_close = store.path("delegate_close");
    assert!(store.set(delegate_close, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let trig = node(&tree, &store, &mounted, "trig");
    let close_wrap = node(&tree, &store, &mounted, "close_wrap");
    let close_btn = node(&tree, &store, &mounted, "close_btn");
    let silent_close = node(&tree, &store, &mounted, "silent_close");
    let hold_face = node(&tree, &store, &mounted, "hold_face");
    let mut frame = 1u64;

    assert_eq!(tree.focus_mode(close_wrap), FocusMode::None);
    assert_eq!(
        tree.semantic_node(close_wrap).unwrap().role,
        SemanticsRole::Box
    );
    assert!(
        !tree
            .semantic_node(silent_close)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE),
        "closed popover's silent wrapped close button must not advertise ACTIVATE"
    );

    let open_popover = |base: &mut BaseRuntime,
                        tree: &mut UiTree,
                        store: &mut DataStore,
                        mounted: &mut MountedBlueprint| {
        for event in click_events(center(tree, trig)) {
            base.dispatch(tree, store, root, event, Default::default());
        }
        flush_all(base, tree, store, mounted);
        assert!(base.overlay_state(tree, pop).unwrap().presented);
    };

    // 1. Pointer click on wrapped Button close.
    open_popover(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        tree.semantic_node(silent_close)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE),
        "open popover's silent wrapped close button must advertise ACTIVATE"
    );
    for event in click_events(center(&tree, close_btn)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["close_pressed"]);

    // 2. Enter key on wrapped Button close.
    open_popover(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(tree.set_focus_in(root, close_btn));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Enter),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["close_pressed"]);

    // 3. Space keyup on wrapped Button close.
    open_popover(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(tree.set_focus_in(root, close_btn));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Space),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down_repeat(KeyCode::Space),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_up(KeyCode::Space),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(trigger_names(&store, &actions), ["close_pressed"]);

    // 4. AccessKit ACTIVATE on silent wrapped Button close.
    open_popover(&mut base, &mut tree, &mut store, &mut mounted);
    let res = semantic_activate(&mut base, &mut tree, &mut store, root, silent_close);
    assert!(res.handled);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);

    // 5. HoldButton inside Display::Contents PopoverClose: short click & cancelled hold stay open;
    // full hold closes and emits held_close once.
    open_popover(&mut base, &mut tree, &mut store, &mut mounted);
    for event in click_events(center(&tree, hold_face)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(trigger_names(&store, &actions).is_empty());
    assert!(
        base.overlay_state(&tree, pop).unwrap().presented,
        "short click on wrapped HoldButton must not close popover"
    );

    // Early PointerCancel during hold must not close popover.
    let pt = center(&tree, hold_face);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, pt),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(40));
    frame += 1;
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(trigger_names(&store, &actions).is_empty());
    assert!(base.overlay_state(&tree, pop).unwrap().presented);

    // Complete hold via Space closes popover and emits held_close once.
    assert!(tree.set_focus_in(root, hold_face));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Space),
        Default::default(),
    );
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["held_close"]);
    assert!(
        !base.overlay_state(&tree, pop).unwrap().presented,
        "completed HoldButton hold inside PopoverClose must close popover"
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_up(KeyCode::Space),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // AccessKit two-step confirm_hold on wrapped HoldButton inside PopoverClose.
    open_popover(&mut base, &mut tree, &mut store, &mut mounted);
    let first = semantic_activate(&mut base, &mut tree, &mut store, root, hold_face);
    assert!(first.handled && first.consumed_activate);
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    let mid_actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(trigger_names(&store, &mid_actions).is_empty());
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert!(base.state(pop).unwrap().edit_key().is_none());

    let second = semantic_activate(&mut base, &mut tree, &mut store, root, hold_face);
    assert!(second.handled && second.consumed_activate);
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["held_close"]);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);

    // delegate_close: true fires press without closing.
    assert!(store.set(delegate_close, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    open_popover(&mut base, &mut tree, &mut store, &mut mounted);
    for event in click_events(center(&tree, close_btn)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["close_pressed"]);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
}

#[test]
fn popover_and_hover_card_project_overlay_title_and_description_collision_proof_and_reactive() {
    for (tag, controller) in [("popover", "Popover"), ("hover_card", "HoverCard")] {
        let source = format!(
            r#"@fret(1)
extern show_title_group: Bool
extern show_desc_group: Bool
export component Main() {{
    col(w: 480px, h: 360px, pad: 16px) {{
        {tag}(key: "ctrl", default_open: true) {{
            button(key: "trig", value: "Trigger", w: 90px, h: 32px) @wire(headless::{controller}::Trigger) as export part trigger
            col(key: "panel", w: 240px, h: 140px) @wire(headless::{controller}::Content) as export part content {{
                col(key: "title_group", visible: show_title_group) {{
                    col {{
                        text("Anchored Title", key: "heading") @wire(headless::{controller}::OverlayTitle) as export part overlay_title
                    }}
                }}
                col(key: "desc_group", visible: show_desc_group) {{
                    col {{
                        text("Anchored Description", key: "desc") @wire(headless::{controller}::OverlayDescription) as export part overlay_description
                    }}
                }}
                col {{
                    text("Nested Card Title", key: "nested_title") as export part title
                    text("Nested Card Desc", key: "nested_desc") as export part description
                }}
            }}
        }}
    }}
}}
"#
        );
        let mut store = DataStore::new();
        let show_title = store.path("show_title_group");
        let show_desc = store.path("show_desc_group");
        assert!(store.set(show_title, UiValue::Bool(true)));
        assert!(store.set(show_desc, UiValue::Bool(true)));
        let (mut base, mut tree, mut store, mut mounted) = mount(&source, "Main", store);
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);

        let panel = node(&tree, &store, &mounted, "panel");
        let heading = node(&tree, &store, &mounted, "heading");
        let desc = node(&tree, &store, &mounted, "desc");
        let sem = tree.semantic_node(panel).unwrap();
        assert_eq!(sem.role, SemanticsRole::Dialog, "{tag}");
        assert_eq!(sem.labelled_by, Some(heading), "{tag}: labelled_by");
        assert_eq!(sem.described_by, Some(desc), "{tag}: described_by");

        // Dynamic ancestor visibility toggle clears and restores relations on flush.
        assert!(store.set(show_title, UiValue::Bool(false)));
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        assert_eq!(
            tree.semantic_node(panel).unwrap().labelled_by,
            None,
            "{tag}"
        );
        assert_eq!(
            tree.semantic_node(panel).unwrap().described_by,
            Some(desc),
            "{tag}"
        );

        assert!(store.set(show_desc, UiValue::Bool(false)));
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        assert_eq!(
            tree.semantic_node(panel).unwrap().labelled_by,
            None,
            "{tag}"
        );
        assert_eq!(
            tree.semantic_node(panel).unwrap().described_by,
            None,
            "{tag}"
        );

        assert!(store.set(show_title, UiValue::Bool(true)));
        assert!(store.set(show_desc, UiValue::Bool(true)));
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        assert_eq!(
            tree.semantic_node(panel).unwrap().labelled_by,
            Some(heading),
            "{tag}"
        );
        assert_eq!(
            tree.semantic_node(panel).unwrap().described_by,
            Some(desc),
            "{tag}"
        );
    }
}

#[test]
fn managed_hover_card_with_display_contents_trigger_anchors_keeps_corridor_and_dismisses() {
    let source = r#"@fret(1)
component ProfileLink() wraps headless::Button {
    row(key: "link_btn", w: 110px, h: 30px, a11y_label: "@fret") @wire(headless::Button::Trigger) as export part trigger {
        text("@fret")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad_start: 80px, pad_top: 60px) {
        hover_card(key: "card", delay_ms: 40, side: .bottom, placement_gap: 24) {
            col(key: "trig_wrap", display: .contents) @wire(headless::HoverCard::Trigger) as export part trigger {
                ProfileLink()
            }
            col(key: "panel", w: 200px, h: 90px) @wire(headless::HoverCard::Content) as export part content {
                text("Fret UI", key: "heading") @wire(headless::HoverCard::OverlayTitle) as export part overlay_title
                text("Declarative native UI runtime", key: "desc") @wire(headless::HoverCard::OverlayDescription) as export part overlay_description
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let card = base.control(node(&tree, &store, &mounted, "card")).unwrap();
    let trig_wrap = node(&tree, &store, &mounted, "trig_wrap");
    let link_btn = node(&tree, &store, &mounted, "link_btn");
    let panel = node(&tree, &store, &mounted, "panel");
    let mut frame = 1u64;

    assert_eq!(tree.focus_mode(trig_wrap), FocusMode::None);
    assert_eq!(
        tree.semantic_node(link_btn).unwrap().has_popup,
        Some(HasPopup::Dialog)
    );
    assert_eq!(tree.semantic_node(link_btn).unwrap().controls, [panel]);

    // Hover wrapped Button -> waits delay_ms before opening.
    let btn_center = center(&tree, link_btn);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(btn_center),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(30));
    frame += 1;
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, card).unwrap().presented);

    base.advance(&mut tree, &mut store, frame, Duration::from_millis(15));
    frame += 1;
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, card).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel).unwrap().target,
        PlacementTarget::Anchor(link_btn),
        "managed HoverCard with Display::Contents trigger must anchor to wrapped Button"
    );

    // Move across the 24px gap toward content -> safe corridor keeps HoverCard open!
    let btn_bounds = tree.visual_bounds(link_btn).unwrap();
    let panel_bounds = tree.visual_bounds(panel).unwrap();
    let gap_mid = [
        btn_bounds.x + btn_bounds.width * 0.5,
        (btn_bounds.y + btn_bounds.height + panel_bounds.y) * 0.5,
    ];
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(gap_mid),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        base.overlay_state(&tree, card).unwrap().presented,
        "HoverCard safe corridor must hold open while crossing gap from wrapped trigger to content"
    );

    // Arrive on content -> stays open.
    let panel_center = center(&tree, panel);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(panel_center),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, card).unwrap().presented);

    // Leave to far corner outside trigger/corridor/content -> closes.
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move([4.0, 4.0]),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
    frame += 1;
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, card).unwrap().presented);

    // Hover again until open, then Escape dismisses cleanly.
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(btn_center),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, card).unwrap().presented);

    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Escape),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, card).unwrap().presented);
}

#[test]
fn tooltip_display_contents_warm_group_describedby_popover_suppression_and_truncation() {
    // Part A: TooltipProvider warm-group skip-delay + aria-describedby onto wrapped Button.
    let warm_source = r#"@fret(1)
context tooltip_delay: Int = 500
context tooltip_skip_delay: Number = 300.0
component TooltipProvider(delay_ms: Int = 500, skip_delay_ms: Number = 300.0) {
    col(display: .contents) {
        provide tooltip_delay: delay_ms
        provide tooltip_skip_delay: skip_delay_ms
        slot
    }
}
component ActionBtn(key_name: String, label: String) wraps headless::Button {
    row(key: key_name, w: 96px, h: 32px, a11y_label: label) @wire(headless::Button::Trigger) as export part trigger {
        text(label)
    }
}
component WarmTip(tip_key: String, btn_key: String, panel_key: String, label: String) wraps headless::Tooltip {
    consume tooltip_delay as inherited_delay
    consume tooltip_skip_delay as inherited_skip_delay
    col(
        key: tip_key,
        delay: 1ms * inherited_delay,
        skip_delay_ms: inherited_skip_delay,
    ) {
        col(display: .contents) @wire(headless::Tooltip::Trigger) as export part trigger {
            ActionBtn(key_name: btn_key, label: label)
        }
        col(key: panel_key, w: 120px, h: 28px) @wire(headless::Tooltip::Content) as export part content {
            text(label)
        }
    }
}
export component Main() {
    row(w: 480px, h: 360px, pad: 24px, gap: 24px) {
        TooltipProvider(delay_ms: 80, skip_delay_ms: 300.0) {
            WarmTip(tip_key: "tip1", btn_key: "btn1", panel_key: "panel1", label: "First")
            WarmTip(tip_key: "tip2", btn_key: "btn2", panel_key: "panel2", label: "Second")
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(warm_source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let tip1 = base.control(node(&tree, &store, &mounted, "tip1")).unwrap();
    let tip2 = base.control(node(&tree, &store, &mounted, "tip2")).unwrap();
    let btn1 = node(&tree, &store, &mounted, "btn1");
    let btn2 = node(&tree, &store, &mounted, "btn2");
    let panel1 = node(&tree, &store, &mounted, "panel1");
    let panel2 = node(&tree, &store, &mounted, "panel2");
    let mut frame = 1u64;

    // Hover btn1: waits 80ms delay.
    let btn1_center = center(&tree, btn1);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(btn1_center),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(60));
    frame += 1;
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, tip1).unwrap().presented);

    base.advance(&mut tree, &mut store, frame, Duration::from_millis(25));
    frame += 1;
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, tip1).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel1).unwrap().target,
        PlacementTarget::Anchor(btn1)
    );
    assert_eq!(
        tree.semantic_node(btn1).unwrap().described_by,
        Some(panel1),
        "Tooltip aria-describedby must project onto wrapped Button"
    );

    // Move immediately to btn2 within TooltipProvider skip_delay -> tip2 opens immediately
    // with data-instant="group" and hands off tip1!
    let btn2_center = center(&tree, btn2);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(btn2_center),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(5));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, tip1).unwrap().presented);
    assert!(
        base.overlay_state(&tree, tip2).unwrap().presented,
        "TooltipProvider warm group must skip delay on second wrapped tooltip"
    );
    assert_eq!(tree.state_attr(panel2, "data-instant"), Some("group"));
    assert_eq!(tree.semantic_node(btn1).unwrap().described_by, None);
    assert_eq!(tree.semantic_node(btn2).unwrap().described_by, Some(panel2));

    // Part B: Sibling compound Popover wrapping the same Button suppresses Tooltip.
    let sibling_source = r#"@fret(1)
component SharedBtn() wraps headless::Button {
    row(key: "shared_btn", w: 110px, h: 32px, a11y_label: "Options") @wire(headless::Button::Trigger) as export part trigger {
        text("Options")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 24px) {
        popover(key: "pop") {
            col(key: "pop_trig", display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                tooltip(key: "tip", delay_ms: 0) {
                    col(key: "tip_trig", display: .contents) @wire(headless::Tooltip::Trigger) as export part trigger {
                        SharedBtn()
                    }
                    col(key: "tip_panel", w: 120px, h: 28px) @wire(headless::Tooltip::Content) as export part content {
                        text("Options tip")
                    }
                }
            }
            col(key: "pop_panel", w: 180px, h: 80px) @wire(headless::Popover::Content) as export part content {
                text("Popover menu")
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) =
        mount(sibling_source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let tip = base.control(node(&tree, &store, &mounted, "tip")).unwrap();
    let shared_btn = node(&tree, &store, &mounted, "shared_btn");
    let tip_panel = node(&tree, &store, &mounted, "tip_panel");
    let mut frame = 1u64;

    // Hovering shared_btn opens Tooltip while Popover is closed.
    let shared_center = center(&tree, shared_btn);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(shared_center),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(10));
    frame += 1;
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, tip).unwrap().presented);
    assert_eq!(
        tree.semantic_node(shared_btn).unwrap().described_by,
        Some(tip_panel)
    );

    // Opening Popover via AccessKit ACTIVATE immediately suppresses and closes Tooltip.
    let res = semantic_activate(&mut base, &mut tree, &mut store, root, shared_btn);
    assert!(res.handled);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert!(
        !base.overlay_state(&tree, tip).unwrap().presented,
        "opening sibling compound Popover must suppress Tooltip on shared Button"
    );

    // Re-hovering shared_btn while Popover is open keeps Tooltip suppressed.
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move([4.0, 4.0]),
        Default::default(),
    );
    let shared_center = center(&tree, shared_btn);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(shared_center),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
    frame += 1;
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.overlay_state(&tree, tip).unwrap().presented,
        "Tooltip must stay suppressed while sibling compound Popover is open"
    );

    // Closing Popover restores Tooltip hover behavior.
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Escape),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move([4.0, 4.0]),
        Default::default(),
    );
    let shared_center = center(&tree, shared_btn);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(shared_center),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(20));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, tip).unwrap().presented);

    // Part C: only-when-truncated with Display::Contents wrapping truncated Button text.
    let trunc_source = r#"@fret(1)
extern wide: Bool
component TruncBtn(wide: Bool) wraps headless::Button {
    row(key: "trunc_btn", w: wide ? 360px : 66px, h: 36px, a11y_label: "Title")
        @wire(headless::Button::Trigger) as export part trigger {
        text("A long, overflowing document title", key: "label", truncate: true)
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 12px) {
        tooltip(key: "tip", only_when_truncated: true, delay_ms: 0) {
            col(key: "trig_wrap", display: .contents) @wire(headless::Tooltip::Trigger) as export part trigger {
                TruncBtn(wide: wide)
            }
            text("Full document title", key: "help") @wire(headless::Tooltip::Content) as export part content
        }
    }
}
"#;
    let mut store = DataStore::new();
    let wide = store.path("wide");
    assert!(store.set(wide, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(trunc_source, "Main", store);
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    flush_all_with_text(&mut base, &mut tree, &mut store, &mut mounted, &mut text);

    let root = mounted.root();
    let tip = base.control(node(&tree, &store, &mounted, "tip")).unwrap();
    let trunc_btn = node(&tree, &store, &mounted, "trunc_btn");
    let help = node(&tree, &store, &mounted, "help");
    let mut frame = 1u64;

    // Wide (not truncated): hovering must NOT present Tooltip.
    let trunc_bounds = tree.visual_bounds(trunc_btn).unwrap();
    let trunc_point = [
        trunc_bounds.x + 10.0,
        trunc_bounds.y + trunc_bounds.height * 0.5,
    ];
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(trunc_point),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(20));
    frame += 1;
    flush_all_with_text(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    assert!(
        !base.overlay_state(&tree, tip).unwrap().presented,
        "wide untruncated wrapped button must not present only-when-truncated Tooltip"
    );
    assert_eq!(tree.semantic_node(trunc_btn).unwrap().described_by, None);

    // Narrow (truncated): Tooltip presents and links described_by onto wrapped Button!
    assert!(store.set(wide, UiValue::Bool(false)));
    flush_all_with_text(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(20));
    flush_all_with_text(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    assert!(
        base.overlay_state(&tree, tip).unwrap().presented,
        "truncated wrapped button inside Display::Contents trigger must present Tooltip"
    );
    assert_eq!(
        tree.semantic_node(trunc_btn).unwrap().described_by,
        Some(help)
    );
    assert_eq!(
        tree.layer_placement(help).unwrap().target,
        PlacementTarget::Anchor(trunc_btn)
    );
}

#[test]
fn compound_popover_hover_card_and_tooltip_source_and_fretb_bundle_parity() {
    let source = r#"@fret(1)
action trigger_pressed()
action close_pressed()
component PopTriggerBtn() wraps headless::Button {
    row(key: "pop_btn", w: 100px, h: 32px, a11y_label: "Open popover") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit trigger_pressed()
        text("Open popover")
    }
}
component PopCloseBtn() wraps headless::Button {
    row(key: "pop_close", w: 80px, h: 28px, a11y_label: "Close popover") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit close_pressed()
        text("Close")
    }
}
component CardTriggerBtn() wraps headless::Button {
    row(key: "card_btn", w: 100px, h: 32px, a11y_label: "Preview") @wire(headless::Button::Trigger) as export part trigger {
        text("Preview")
    }
}
component TipTriggerBtn() wraps headless::Button {
    row(key: "tip_btn", w: 100px, h: 32px, a11y_label: "Help") @wire(headless::Button::Trigger) as export part trigger {
        text("Help")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 16px, gap: 16px) {
        popover(key: "pop") {
            col(gap: 12px) {
                col(key: "pop_trig_wrap", display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                    PopTriggerBtn()
                }
                col(key: "pop_anchor_wrap", display: .contents) @wire(headless::Popover::PopoverAnchor) as export part popover_anchor {
                    row(key: "pop_anchor", w: 140px, h: 28px) {
                        text("Anchor")
                    }
                }
            }
            col(key: "pop_panel", w: 200px, h: 100px) @wire(headless::Popover::Content) as export part content {
                text("Pop heading", key: "pop_heading") @wire(headless::Popover::OverlayTitle) as export part overlay_title
                text("Pop details", key: "pop_desc") @wire(headless::Popover::OverlayDescription) as export part overlay_description
                col(key: "pop_close_wrap", display: .contents) @wire(headless::Popover::Close) as export part close {
                    PopCloseBtn()
                }
            }
        }
        hover_card(key: "card", delay_ms: 0) {
            col(key: "card_trig_wrap", display: .contents) @wire(headless::HoverCard::Trigger) as export part trigger {
                CardTriggerBtn()
            }
            col(key: "card_panel", w: 180px, h: 80px) @wire(headless::HoverCard::Content) as export part content {
                text("Card heading", key: "card_heading") @wire(headless::HoverCard::OverlayTitle) as export part overlay_title
                text("Card details", key: "card_desc") @wire(headless::HoverCard::OverlayDescription) as export part overlay_description
            }
        }
        tooltip(key: "tip", delay_ms: 0) {
            col(key: "tip_trig_wrap", display: .contents) @wire(headless::Tooltip::Trigger) as export part trigger {
                TipTriggerBtn()
            }
            col(key: "tip_panel", w: 120px, h: 28px) @wire(headless::Tooltip::Content) as export part content {
                text("Tooltip text")
            }
        }
    }
}
"#;

    let run_scenario = |from_bundle: bool| -> (Vec<String>, Vec<String>) {
        if !from_bundle {
            let (mut base, mut tree, mut store, mut mounted) =
                mount(source, "Main", DataStore::new());
            flush_all(&mut base, &mut tree, &mut store, &mut mounted);
            let root = mounted.root();
            let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
            let card = base.control(node(&tree, &store, &mounted, "card")).unwrap();
            let tip = base.control(node(&tree, &store, &mounted, "tip")).unwrap();
            let pop_btn = node(&tree, &store, &mounted, "pop_btn");
            let pop_anchor = node(&tree, &store, &mounted, "pop_anchor");
            let pop_panel = node(&tree, &store, &mounted, "pop_panel");
            let pop_heading = node(&tree, &store, &mounted, "pop_heading");
            let pop_desc = node(&tree, &store, &mounted, "pop_desc");
            let pop_close = node(&tree, &store, &mounted, "pop_close");
            let card_btn = node(&tree, &store, &mounted, "card_btn");
            let card_panel = node(&tree, &store, &mounted, "card_panel");
            let card_heading = node(&tree, &store, &mounted, "card_heading");
            let card_desc = node(&tree, &store, &mounted, "card_desc");
            let tip_btn = node(&tree, &store, &mounted, "tip_btn");
            let tip_panel = node(&tree, &store, &mounted, "tip_panel");

            // Popover open/close + anchor + title/desc.
            for event in click_events(center(&tree, pop_btn)) {
                base.dispatch(&mut tree, &mut store, root, event, Default::default());
            }
            let open_actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
            assert!(base.overlay_state(&tree, pop).unwrap().presented);
            assert_eq!(
                tree.layer_placement(pop_panel).unwrap().target,
                PlacementTarget::Anchor(pop_anchor)
            );
            assert_eq!(
                tree.semantic_node(pop_panel).unwrap().labelled_by,
                Some(pop_heading)
            );
            assert_eq!(
                tree.semantic_node(pop_panel).unwrap().described_by,
                Some(pop_desc)
            );

            for event in click_events(center(&tree, pop_close)) {
                base.dispatch(&mut tree, &mut store, root, event, Default::default());
            }
            let close_actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
            assert!(!base.overlay_state(&tree, pop).unwrap().presented);

            // HoverCard open + anchor + title/desc.
            let card_center = center(&tree, card_btn);
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                pointer_move(card_center),
                Default::default(),
            );
            base.advance(&mut tree, &mut store, 1, Duration::from_millis(10));
            flush_all(&mut base, &mut tree, &mut store, &mut mounted);
            assert!(base.overlay_state(&tree, card).unwrap().presented);
            assert_eq!(
                tree.layer_placement(card_panel).unwrap().target,
                PlacementTarget::Anchor(card_btn)
            );
            assert_eq!(
                tree.semantic_node(card_panel).unwrap().labelled_by,
                Some(card_heading)
            );
            assert_eq!(
                tree.semantic_node(card_panel).unwrap().described_by,
                Some(card_desc)
            );
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                key_down(KeyCode::Escape),
                Default::default(),
            );
            flush_all(&mut base, &mut tree, &mut store, &mut mounted);
            assert!(!base.overlay_state(&tree, card).unwrap().presented);

            // Tooltip open + anchor + described_by.
            let tip_center = center(&tree, tip_btn);
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                pointer_move(tip_center),
                Default::default(),
            );
            base.advance(&mut tree, &mut store, 2, Duration::from_millis(10));
            flush_all(&mut base, &mut tree, &mut store, &mut mounted);
            assert!(base.overlay_state(&tree, tip).unwrap().presented);
            assert_eq!(
                tree.layer_placement(tip_panel).unwrap().target,
                PlacementTarget::Anchor(tip_btn)
            );
            assert_eq!(
                tree.semantic_node(tip_btn).unwrap().described_by,
                Some(tip_panel)
            );

            (
                trigger_names(&store, &open_actions),
                trigger_names(&store, &close_actions),
            )
        } else {
            let bundle = FretBundle::compile_single_module(source).expect("compile .fretb bundle");
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let mut base = BaseRuntime::default();
            let mut mounted = bundle
                .mount(
                    "Main",
                    &mut tree,
                    &mut store,
                    BundleMountOptions::default()
                        .with_actions(&["trigger_pressed", "close_pressed"])
                        .with_tags(CONTROL_TAGS),
                )
                .expect("mount .fretb bundle");
            base.attach_bundle(&mut tree, &mut store, &mounted)
                .expect("attach bundle");
            let flush_bundle =
                |base: &mut BaseRuntime,
                 tree: &mut UiTree,
                 store: &mut DataStore,
                 mounted: &mut fret_data::runtime::MountedBundle| {
                    let mut actions = Vec::new();
                    for _ in 0..3 {
                        base.flush_bundle(tree, store, mounted).unwrap();
                        let batch = store.publish_frame(tree, []).unwrap();
                        actions.extend(batch.into_actions());
                        base.flush_bundle(tree, store, mounted).unwrap();
                        layout(tree);
                        base.sync_layout(tree);
                    }
                    layout(tree);
                    actions
                };
            flush_bundle(&mut base, &mut tree, &mut store, &mut mounted);

            let root = mounted.root();
            let pop = base
                .control(tree.find_by_key(root, "pop").unwrap())
                .unwrap();
            let card = base
                .control(tree.find_by_key(root, "card").unwrap())
                .unwrap();
            let tip = base
                .control(tree.find_by_key(root, "tip").unwrap())
                .unwrap();
            let pop_btn = tree.find_by_key(root, "pop_btn").unwrap();
            let pop_anchor = tree.find_by_key(root, "pop_anchor").unwrap();
            let pop_panel = tree.find_by_key(root, "pop_panel").unwrap();
            let pop_heading = tree.find_by_key(root, "pop_heading").unwrap();
            let pop_desc = tree.find_by_key(root, "pop_desc").unwrap();
            let pop_close = tree.find_by_key(root, "pop_close").unwrap();
            let card_btn = tree.find_by_key(root, "card_btn").unwrap();
            let card_panel = tree.find_by_key(root, "card_panel").unwrap();
            let card_heading = tree.find_by_key(root, "card_heading").unwrap();
            let card_desc = tree.find_by_key(root, "card_desc").unwrap();
            let tip_btn = tree.find_by_key(root, "tip_btn").unwrap();
            let tip_panel = tree.find_by_key(root, "tip_panel").unwrap();

            for event in click_events(center(&tree, pop_btn)) {
                base.dispatch(&mut tree, &mut store, root, event, Default::default());
            }
            let open_actions = flush_bundle(&mut base, &mut tree, &mut store, &mut mounted);
            assert!(base.overlay_state(&tree, pop).unwrap().presented);
            assert_eq!(
                tree.layer_placement(pop_panel).unwrap().target,
                PlacementTarget::Anchor(pop_anchor)
            );
            assert_eq!(
                tree.semantic_node(pop_panel).unwrap().labelled_by,
                Some(pop_heading)
            );
            assert_eq!(
                tree.semantic_node(pop_panel).unwrap().described_by,
                Some(pop_desc)
            );

            for event in click_events(center(&tree, pop_close)) {
                base.dispatch(&mut tree, &mut store, root, event, Default::default());
            }
            let close_actions = flush_bundle(&mut base, &mut tree, &mut store, &mut mounted);
            assert!(!base.overlay_state(&tree, pop).unwrap().presented);

            let card_center = center(&tree, card_btn);
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                pointer_move(card_center),
                Default::default(),
            );
            base.advance(&mut tree, &mut store, 1, Duration::from_millis(10));
            flush_bundle(&mut base, &mut tree, &mut store, &mut mounted);
            assert!(base.overlay_state(&tree, card).unwrap().presented);
            assert_eq!(
                tree.layer_placement(card_panel).unwrap().target,
                PlacementTarget::Anchor(card_btn)
            );
            assert_eq!(
                tree.semantic_node(card_panel).unwrap().labelled_by,
                Some(card_heading)
            );
            assert_eq!(
                tree.semantic_node(card_panel).unwrap().described_by,
                Some(card_desc)
            );
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                key_down(KeyCode::Escape),
                Default::default(),
            );
            flush_bundle(&mut base, &mut tree, &mut store, &mut mounted);
            assert!(!base.overlay_state(&tree, card).unwrap().presented);

            let tip_center = center(&tree, tip_btn);
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                pointer_move(tip_center),
                Default::default(),
            );
            base.advance(&mut tree, &mut store, 2, Duration::from_millis(10));
            flush_bundle(&mut base, &mut tree, &mut store, &mut mounted);
            assert!(base.overlay_state(&tree, tip).unwrap().presented);
            assert_eq!(
                tree.layer_placement(tip_panel).unwrap().target,
                PlacementTarget::Anchor(tip_btn)
            );
            assert_eq!(
                tree.semantic_node(tip_btn).unwrap().described_by,
                Some(tip_panel)
            );

            (
                trigger_names(&store, &open_actions),
                trigger_names(&store, &close_actions),
            )
        }
    };

    let src = run_scenario(false);
    let bnd = run_scenario(true);
    assert_eq!(src.0, ["trigger_pressed"]);
    assert_eq!(src.1, ["close_pressed"]);
    assert_eq!(bnd, src);
}

#[test]
fn wide_display_contents_popover_anchor_trigger_close_allocates_zero_bytes_in_steady_state() {
    let source = r#"@fret(1)
extern shown: Bool
component TargetBtn() wraps headless::Button {
    row(key: "target_btn", w: 100px, h: 32px, a11y_label: "Open") @wire(headless::Button::Trigger) as export part trigger {
        text("Open")
    }
}
component CloseBtn() wraps headless::Button {
    row(key: "close_btn", w: 96px, h: 28px, a11y_label: "Close") @wire(headless::Button::Trigger) as export part trigger {
        text("Close")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 12px) {
        popover(key: "pop", open: shown) {
            col(key: "trig_wrap", display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                text("t0")
                text("t1")
                text("t2")
                text("t3")
                text("t4")
                text("t5")
                text("t6")
                text("t7")
                text("t8")
                text("t9")
                text("t10")
                text("t11")
                text("t12")
                TargetBtn()
            }
            col(key: "anchor_wrap", display: .contents) @wire(headless::Popover::PopoverAnchor) as export part popover_anchor {
                col(display: .contents) {
                    text("a0")
                }
                row(key: "anchor_target", w: 120px, h: 28px)
            }
            col(key: "panel", w: 220px, h: 120px) @wire(headless::Popover::Content) as export part content {
                text("Wide anchored popover") @wire(headless::Popover::OverlayTitle) as export part overlay_title
                col(key: "close_wrap", display: .contents) @wire(headless::Popover::Close) as export part close {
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
    // 1. Source mount: closed & open steady-state sync_layout / sync_overlay_layout allocate 0 B.
    let mut store = DataStore::new();
    let shown = store.path("shown");
    assert!(store.set(shown, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();
    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let target_btn = node(&tree, &store, &mounted, "target_btn");
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(
        tree.semantic_node(target_btn).unwrap().has_popup,
        Some(HasPopup::Dialog)
    );
    for _ in 0..3 {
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

    assert!(store.set(shown, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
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

    // 2. Verified .fretb bundle mount: closed & open steady-state allocate 0 B.
    let bundle = FretBundle::compile_single_module(source).expect("compile wide popover bundle");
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
                .with_tags(CONTROL_TAGS),
        )
        .expect("mount wide popover bundle");
    b_base
        .attach_bundle(&mut b_tree, &mut b_store, &b_mount)
        .expect("attach wide popover bundle");
    b_base
        .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
        .unwrap();
    layout(&mut b_tree);
    b_base.sync_layout(&mut b_tree);
    let b_root = b_mount.root();
    let b_pop = b_base
        .control(b_tree.find_by_key(b_root, "pop").unwrap())
        .unwrap();
    assert!(!b_base.overlay_state(&b_tree, b_pop).unwrap().presented);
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
    assert!(b_base.overlay_state(&b_tree, b_pop).unwrap().presented);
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

#[test]
fn display_contents_popover_trigger_and_close_suppress_raw_click_while_inner_button_keeps_activate()
{
    let source = r#"@fret(1)
action wrap_trig_click()
action wrap_close_click()
action inner_press()
action close_press()
component TriggerBtn() wraps headless::Button {
    row(key: "inner_btn", w: 110px, h: 32px, a11y_label: "Open") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit inner_press()
        text("Open")
    }
}
component CloseBtn() wraps headless::Button {
    row(key: "close_btn", w: 96px, h: 28px, a11y_label: "Close") @wire(headless::Button::Trigger) as export part trigger {
        on press => emit close_press()
        text("Close")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 16px) {
        popover(key: "pop", default_open: true) {
            col(key: "trig_wrap", display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                on click => emit wrap_trig_click()
                TriggerBtn()
            }
            col(key: "panel", w: 200px, h: 100px) @wire(headless::Popover::Content) as export part content {
                col(key: "close_wrap", display: .contents) @wire(headless::Popover::Close) as export part close {
                    on click => emit wrap_close_click()
                    CloseBtn()
                }
            }
        }
    }
}
"#;
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let trig_wrap = node(&tree, &store, &mounted, "trig_wrap");
    let close_wrap = node(&tree, &store, &mounted, "close_wrap");
    let inner_btn = node(&tree, &store, &mounted, "inner_btn");
    let close_btn = node(&tree, &store, &mounted, "close_btn");

    for (name, wrapper) in [("trig_wrap", trig_wrap), ("close_wrap", close_wrap)] {
        let sem = tree.semantic_node(wrapper).unwrap();
        assert_eq!(sem.role, SemanticsRole::Box, "{name} role");
        assert!(
            !sem.actions.contains(SemanticsActions::ACTIVATE),
            "{name} must suppress fallback ACTIVATE from raw on click"
        );
    }
    for (name, button) in [("inner_btn", inner_btn), ("close_btn", close_btn)] {
        let sem = tree.semantic_node(button).unwrap();
        assert_eq!(sem.role, SemanticsRole::Button, "{name} role");
        assert!(
            sem.actions.contains(SemanticsActions::ACTIVATE),
            "{name} must keep ACTIVATE"
        );
    }
}

#[test]
fn popover_content_nesting_multiple_anchor_parts_has_zero_collision_in_source_and_bundle() {
    let source = r#"@fret(1)
component DisplayBadge(badge_key: String, label: String) {
    row(key: badge_key, w: 48px, h: 20px) as export part anchor: Skin<Paint> {
        text(label)
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 16px, gap: 12px) {
        popover(key: "pop_trig_anchored", default_open: true) {
            button(key: "real_trig", value: "Trigger", w: 96px, h: 32px) @wire(headless::Popover::Trigger) as export part trigger
            col(key: "panel_a", w: 200px, h: 100px) @wire(headless::Popover::Content) as export part content {
                DisplayBadge(badge_key: "badge_a1", label: "One")
                DisplayBadge(badge_key: "badge_a2", label: "Two")
            }
        }
        popover(key: "pop_explicit_anchored", default_open: true) {
            row(key: "real_anchor", w: 120px, h: 32px) @wire(headless::Popover::PopoverAnchor) as export part popover_anchor {
                text("Explicit anchor")
            }
            col(key: "panel_b", w: 200px, h: 100px) @wire(headless::Popover::Content) as export part content {
                DisplayBadge(badge_key: "badge_b1", label: "Three")
                DisplayBadge(badge_key: "badge_b2", label: "Four")
            }
        }
    }
}
"#;
    // 1. Source mount
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let pop_a = base
        .control(node(&tree, &store, &mounted, "pop_trig_anchored"))
        .unwrap();
    let pop_b = base
        .control(node(&tree, &store, &mounted, "pop_explicit_anchored"))
        .unwrap();
    let real_trig = node(&tree, &store, &mounted, "real_trig");
    let real_anchor = node(&tree, &store, &mounted, "real_anchor");
    let panel_a = node(&tree, &store, &mounted, "panel_a");
    let panel_b = node(&tree, &store, &mounted, "panel_b");
    assert!(base.overlay_state(&tree, pop_a).unwrap().presented);
    assert!(base.overlay_state(&tree, pop_b).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel_a).unwrap().target,
        PlacementTarget::Anchor(real_trig),
        "nested `as export part anchor` must not hijack trigger-anchored popover"
    );
    assert_eq!(
        tree.layer_placement(panel_b).unwrap().target,
        PlacementTarget::Anchor(real_anchor),
        "nested `as export part anchor` must not collide with `popover_anchor`"
    );

    // 2. .fretb bundle mount
    let bundle = FretBundle::compile_single_module(source).expect("compile anchor isolation");
    let mut b_tree = UiTree::new();
    let mut b_store = DataStore::new();
    let mut b_base = BaseRuntime::default();
    let mut b_mount = bundle
        .mount(
            "Main",
            &mut b_tree,
            &mut b_store,
            BundleMountOptions::default().with_tags(CONTROL_TAGS),
        )
        .expect("mount anchor isolation bundle");
    b_base
        .attach_bundle(&mut b_tree, &mut b_store, &b_mount)
        .expect("attach anchor isolation bundle");
    for _ in 0..3 {
        b_base
            .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
            .unwrap();
        let _ = b_store.publish_frame(&mut b_tree, []).unwrap();
        b_base
            .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
            .unwrap();
        layout(&mut b_tree);
        b_base.sync_layout(&mut b_tree);
    }
    let b_root = b_mount.root();
    let b_pop_a = b_base
        .control(b_tree.find_by_key(b_root, "pop_trig_anchored").unwrap())
        .unwrap();
    let b_pop_b = b_base
        .control(b_tree.find_by_key(b_root, "pop_explicit_anchored").unwrap())
        .unwrap();
    let b_real_trig = b_tree.find_by_key(b_root, "real_trig").unwrap();
    let b_real_anchor = b_tree.find_by_key(b_root, "real_anchor").unwrap();
    let b_panel_a = b_tree.find_by_key(b_root, "panel_a").unwrap();
    let b_panel_b = b_tree.find_by_key(b_root, "panel_b").unwrap();
    assert!(b_base.overlay_state(&b_tree, b_pop_a).unwrap().presented);
    assert!(b_base.overlay_state(&b_tree, b_pop_b).unwrap().presented);
    assert_eq!(
        b_tree.layer_placement(b_panel_a).unwrap().target,
        PlacementTarget::Anchor(b_real_trig)
    );
    assert_eq!(
        b_tree.layer_placement(b_panel_b).unwrap().target,
        PlacementTarget::Anchor(b_real_anchor)
    );
}

#[test]
fn display_contents_popover_anchor_and_trigger_temporary_unavailability_matrix_restores() {
    let cases = [
        (
            "popover_anchor",
            r#"@fret(1)
extern hide_visible: Bool
extern hide_display: Bool
extern make_disabled: Bool
export component Main() {
    col(w: 480px, h: 360px, pad: 16px) {
        popover(key: "pop", default_open: true) {
            col(key: "anchor_wrap", display: .contents) @wire(headless::Popover::PopoverAnchor) as export part popover_anchor {
                row(
                    key: "target_child",
                    w: 130px,
                    h: 32px,
                    visible: !hide_visible,
                    display: hide_display ? .none : .auto,
                    disabled: make_disabled,
                ) {
                    text("Anchor")
                }
            }
            col(key: "panel", w: 180px, h: 72px) @wire(headless::Popover::Content) as export part content {
                text("Body")
            }
        }
    }
}
"#,
        ),
        (
            "trigger",
            r#"@fret(1)
extern hide_visible: Bool
extern hide_display: Bool
extern make_disabled: Bool
component TriggerBtn(vis: Bool, none_disp: Bool, dis: Bool) wraps headless::Button {
    row(
        key: "target_child",
        w: 120px,
        h: 32px,
        visible: vis,
        display: none_disp ? .none : .auto,
        disabled: dis,
        a11y_label: "Trigger",
    ) @wire(headless::Button::Trigger) as export part trigger {
        text("Trigger")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 16px) {
        popover(key: "pop", default_open: true) {
            col(key: "trig_wrap", display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                TriggerBtn(vis: !hide_visible, none_disp: hide_display, dis: make_disabled)
            }
            col(key: "panel", w: 180px, h: 72px) @wire(headless::Popover::Content) as export part content {
                text("Body")
            }
        }
    }
}
"#,
        ),
    ];

    for (wrapper_kind, source) in cases {
        for flag_name in ["hide_visible", "hide_display", "make_disabled"] {
            let mut store = DataStore::new();
            let hide_visible = store.path("hide_visible");
            let hide_display = store.path("hide_display");
            let make_disabled = store.path("make_disabled");
            assert!(store.set(hide_visible, UiValue::Bool(false)));
            assert!(store.set(hide_display, UiValue::Bool(false)));
            assert!(store.set(make_disabled, UiValue::Bool(false)));
            let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
            flush_all(&mut base, &mut tree, &mut store, &mut mounted);

            let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
            let child = node(&tree, &store, &mounted, "target_child");
            let panel = node(&tree, &store, &mounted, "panel");
            assert!(
                base.overlay_state(&tree, pop).unwrap().presented,
                "{wrapper_kind}/{flag_name}: initially open"
            );
            assert_eq!(
                tree.layer_placement(panel).unwrap().target,
                PlacementTarget::Anchor(child),
                "{wrapper_kind}/{flag_name}: initial anchor"
            );

            let toggle_path = match flag_name {
                "hide_visible" => hide_visible,
                "hide_display" => hide_display,
                _ => make_disabled,
            };
            assert!(store.set(toggle_path, UiValue::Bool(true)));
            flush_all(&mut base, &mut tree, &mut store, &mut mounted);
            let hidden_state = base.overlay_state(&tree, pop).unwrap();
            assert!(
                hidden_state.requested_open && !hidden_state.presented,
                "{wrapper_kind}/{flag_name}: must park while child unavailable"
            );
            assert_eq!(
                tree.state_attr(panel, "data-anchor-hidden"),
                Some("true"),
                "{wrapper_kind}/{flag_name}: must set data-anchor-hidden"
            );

            assert!(store.set(toggle_path, UiValue::Bool(false)));
            flush_all(&mut base, &mut tree, &mut store, &mut mounted);
            let restored = base.overlay_state(&tree, pop).unwrap();
            assert!(
                restored.requested_open && restored.presented,
                "{wrapper_kind}/{flag_name}: must restore automatically without retiring"
            );
            assert_eq!(
                tree.state_attr(panel, "data-anchor-hidden"),
                None,
                "{wrapper_kind}/{flag_name}: data-anchor-hidden must clear"
            );
            assert_eq!(
                tree.layer_placement(panel).unwrap().target,
                PlacementTarget::Anchor(child),
                "{wrapper_kind}/{flag_name}: restored anchor must match original child"
            );
        }
    }
}

#[test]
fn fixed_popover_anchor_with_swapped_wrapped_trigger_retires_without_reopening() {
    let source = r#"@fret(1)
extern use_b: Bool
extern pop_open: Bool
component BtnA() wraps headless::Button {
    row(key: "btn_a", w: 100px, h: 32px, a11y_label: "Trigger A") @wire(headless::Button::Trigger) as export part trigger {
        text("Trigger A")
    }
}
component BtnB() wraps headless::Button {
    row(key: "btn_b", w: 100px, h: 32px, a11y_label: "Trigger B") @wire(headless::Button::Trigger) as export part trigger {
        text("Trigger B")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 16px, gap: 12px) {
        popover(key: "pop", open: pop_open) {
            col(gap: 8px) {
                col(key: "trig_wrap", display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                    if use_b {
                        BtnB()
                    } else {
                        BtnA()
                    }
                }
                row(key: "fixed_anchor", w: 140px, h: 32px) @wire(headless::Popover::PopoverAnchor) as export part popover_anchor {
                    text("Fixed Anchor")
                }
            }
            col(key: "panel", w: 180px, h: 72px) @wire(headless::Popover::Content) as export part content {
                text("Body")
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let use_b = store.path("use_b");
    let pop_open = store.path("pop_open");
    assert!(store.set(use_b, UiValue::Bool(false)));
    assert!(store.set(pop_open, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let fixed_anchor = node(&tree, &store, &mounted, "fixed_anchor");
    let panel = node(&tree, &store, &mounted, "panel");
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel).unwrap().target,
        PlacementTarget::Anchor(fixed_anchor)
    );

    // Swap wrapped Button A -> Button B while Popover stays requested open and anchor stays fixed.
    assert!(store.set(use_b, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    base.sync_overlay_layout(&mut tree, root);
    assert!(
        !base.overlay_state(&tree, pop).unwrap().presented,
        "swapping wrapped opener Button A -> Button B must retire the old opening"
    );

    // Must not silently re-open on Button B on subsequent syncs while requested_open hasn't cycled.
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);

    // Closing and reopening starts a fresh opening for Button B.
    assert!(store.set(pop_open, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(store.set(pop_open, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
}

#[test]
fn sibling_popover_and_tooltip_controlled_preservation_programmatic_open_and_cleanup_leave() {
    // Part A (P1-3): Externally controlled Tooltip(open: tip_open) suppressed while sibling
    // Popover opens and immediately restored on Popover close without mutating requested_open.
    let controlled_source = r#"@fret(1)
extern pop_open: Bool
extern tip_open: Bool
component SharedBtn() wraps headless::Button {
    row(key: "shared_btn", w: 110px, h: 32px, a11y_label: "Share") @wire(headless::Button::Trigger) as export part trigger {
        text("Share")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 24px) {
        popover(key: "pop", open: pop_open) {
            col(display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                tooltip(key: "tip", open: tip_open) {
                    col(display: .contents) @wire(headless::Tooltip::Trigger) as export part trigger {
                        SharedBtn()
                    }
                    col(key: "tip_panel", w: 120px, h: 28px) @wire(headless::Tooltip::Content) as export part content {
                        text("Controlled tip")
                    }
                }
            }
            col(key: "pop_panel", w: 180px, h: 80px) @wire(headless::Popover::Content) as export part content {
                text("Controlled pop")
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let pop_open = store.path("pop_open");
    let tip_open = store.path("tip_open");
    assert!(store.set(pop_open, UiValue::Bool(false)));
    assert!(store.set(tip_open, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(controlled_source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let tip = base.control(node(&tree, &store, &mounted, "tip")).unwrap();
    assert!(base.overlay_state(&tree, tip).unwrap().presented);
    assert!(base.overlay_state(&tree, tip).unwrap().requested_open);

    // Programmatically open sibling Popover -> Tooltip parks visually, preserves requested_open.
    assert!(store.set(pop_open, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    let tip_while_pop_open = base.overlay_state(&tree, tip).unwrap();
    assert!(
        !tip_while_pop_open.presented,
        "controlled Tooltip must be visually suppressed while sibling Popover is open"
    );
    assert!(
        tip_while_pop_open.requested_open,
        "controlled Tooltip must preserve requested_open=true"
    );
    assert_eq!(
        base.state(tip).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );

    // Close sibling Popover -> controlled Tooltip immediately re-presents without touching tip_open.
    assert!(store.set(pop_open, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);
    let tip_after_pop_close = base.overlay_state(&tree, tip).unwrap();
    assert!(
        tip_after_pop_close.presented && tip_after_pop_close.requested_open,
        "controlled Tooltip must automatically re-present when sibling Popover closes"
    );

    // Part B & C (P2-3): Programmatic Popover open/close before first hover + EngineOnly,
    // PointerCancel, and WindowFocus(false) clearing suppression on leave.
    let local_source = r#"@fret(1)
extern pop_open: Bool
component SharedBtn() wraps headless::Button {
    row(key: "shared_btn", w: 110px, h: 32px, a11y_label: "Share") @wire(headless::Button::Trigger) as export part trigger {
        text("Share")
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 24px, gap: 24px) {
        popover(key: "pop", open: pop_open) {
            col(display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                tooltip(key: "tip", delay_ms: 0) {
                    col(display: .contents) @wire(headless::Tooltip::Trigger) as export part trigger {
                        SharedBtn()
                    }
                    col(key: "tip_panel", w: 120px, h: 28px) @wire(headless::Tooltip::Content) as export part content {
                        text("Local tip")
                    }
                }
            }
            col(key: "pop_panel", w: 180px, h: 80px) @wire(headless::Popover::Content) as export part content {
                text("Pop")
            }
        }
        row(key: "engine_zone", w: 160px, h: 64px)
    }
}
"#;
    let mut store = DataStore::new();
    let pop_open = store.path("pop_open");
    assert!(store.set(pop_open, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(local_source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let tip = base.control(node(&tree, &store, &mounted, "tip")).unwrap();
    let shared_btn = node(&tree, &store, &mounted, "shared_btn");
    let engine_zone = node(&tree, &store, &mounted, "engine_zone");
    assert!(
        tree.set_active_stack_scope(engine_zone, Some(InputRoutePolicy::EngineOnly))
            .is_some()
    );
    let mut frame = 1u64;

    // Programmatic Popover open & close BEFORE first hover must NOT pre-suppress the Tooltip.
    assert!(store.set(pop_open, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(store.set(pop_open, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let btn_pt = center(&tree, shared_btn);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(btn_pt),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(10));
    frame += 1;
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        base.overlay_state(&tree, tip).unwrap().presented,
        "first hover after programmatic Popover open/close must present Tooltip immediately"
    );

    // Helper: click trigger to suppress Tooltip while pointer stays on trigger.
    let suppress_by_click = |base: &mut BaseRuntime,
                             tree: &mut UiTree,
                             store: &mut DataStore,
                             mounted: &mut MountedBlueprint| {
        for event in click_events(center(tree, shared_btn)) {
            base.dispatch(tree, store, root, event, Default::default());
        }
        flush_all(base, tree, store, mounted);
        assert!(!base.overlay_state(tree, tip).unwrap().presented);
    };

    // 1. Leave into EngineOnly (cleanup_only PointerMove) -> clears suppression -> re-enter opens.
    suppress_by_click(&mut base, &mut tree, &mut store, &mut mounted);
    let engine_pt = center(&tree, engine_zone);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(engine_pt),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(btn_pt),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(10));
    frame += 1;
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        base.overlay_state(&tree, tip).unwrap().presented,
        "moving pointer to EngineOnly then back to trigger must re-open Tooltip"
    );

    // 2. PointerCancel while suppressed -> clears suppression -> re-enter opens.
    suppress_by_click(&mut base, &mut tree, &mut store, &mut mounted);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(btn_pt),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(10));
    frame += 1;
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        base.overlay_state(&tree, tip).unwrap().presented,
        "PointerCancel then re-entering trigger must re-open Tooltip"
    );

    // 3. WindowFocus(false) while suppressed -> clears suppression -> WindowFocus(true) + re-enter opens.
    suppress_by_click(&mut base, &mut tree, &mut store, &mut mounted);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::WindowFocus(false),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::WindowFocus(true),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(btn_pt),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(10));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        base.overlay_state(&tree, tip).unwrap().presented,
        "WindowFocus(false)->(true) then re-entering trigger must re-open Tooltip"
    );
}

#[test]
fn ten_closed_compound_overlays_allocate_zero_bytes_in_steady_state_source_and_bundle() {
    let source = r#"@fret(1)
component TriggerBtn(btn_key: String, label: String) wraps headless::Button {
    row(key: btn_key, w: 72px, h: 24px, a11y_label: label) @wire(headless::Button::Trigger) as export part trigger {
        text(label)
    }
}
component AttachedPop(pop_key: String, btn_key: String, anc_key: String) {
    popover(key: pop_key) {
        col(display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
            TriggerBtn(btn_key: btn_key, label: pop_key)
        }
        col(display: .contents) @wire(headless::Popover::PopoverAnchor) as export part popover_anchor {
            row(key: anc_key, w: 60px, h: 20px)
        }
        col(w: 120px, h: 48px) @wire(headless::Popover::Content) as export part content {
            text(pop_key)
        }
    }
}
component AttachedCard(card_key: String, btn_key: String) {
    hover_card(key: card_key, delay_ms: 0) {
        col(display: .contents) @wire(headless::HoverCard::Trigger) as export part trigger {
            TriggerBtn(btn_key: btn_key, label: card_key)
        }
        col(w: 120px, h: 48px) @wire(headless::HoverCard::Content) as export part content {
            text(card_key)
        }
    }
}
component AttachedTip(tip_key: String, btn_key: String) {
    tooltip(key: tip_key, delay_ms: 0) {
        col(display: .contents) @wire(headless::Tooltip::Trigger) as export part trigger {
            TriggerBtn(btn_key: btn_key, label: tip_key)
        }
        col(w: 100px, h: 24px) @wire(headless::Tooltip::Content) as export part content {
            text(tip_key)
        }
    }
}
export component Main() {
    col(w: 480px, h: 360px, pad: 8px, gap: 4px) {
        row(gap: 4px) {
            AttachedPop(pop_key: "p1", btn_key: "pb1", anc_key: "pa1")
            AttachedPop(pop_key: "p2", btn_key: "pb2", anc_key: "pa2")
            AttachedPop(pop_key: "p3", btn_key: "pb3", anc_key: "pa3")
            AttachedPop(pop_key: "p4", btn_key: "pb4", anc_key: "pa4")
        }
        row(gap: 4px) {
            AttachedCard(card_key: "c1", btn_key: "cb1")
            AttachedCard(card_key: "c2", btn_key: "cb2")
            AttachedCard(card_key: "c3", btn_key: "cb3")
        }
        row(gap: 4px) {
            AttachedTip(tip_key: "t1", btn_key: "tb1")
            AttachedTip(tip_key: "t2", btn_key: "tb2")
            AttachedTip(tip_key: "t3", btn_key: "tb3")
        }
        row(key: "idle_pad", w: 80px, h: 24px)
    }
}
"#;
    // 1. Source mount (10 closed compound overlays, plus suppressed tooltip state)
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", DataStore::new());
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();
    let tb1 = node(&tree, &store, &mounted, "tb1");
    let idle_pad = node(&tree, &store, &mounted, "idle_pad");
    for event in click_events(center(&tree, tb1)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let idle_pt = center(&tree, idle_pad);
    for _ in 0..3 {
        base.sync_layout(&mut tree);
        base.sync_overlay_layout(&mut tree, root);
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            pointer_move(idle_pt),
            Default::default(),
        );
    }
    for round in 0..4 {
        let allocations = measure(|| {
            base.sync_layout(&mut tree);
            base.sync_overlay_layout(&mut tree, root);
            base.flush(&mut tree, &mut store, &mut mounted).unwrap();
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                pointer_move(idle_pt),
                Default::default(),
            );
        });
        assert_eq!(
            allocations.bytes_total, 0,
            "source 10 closed overlays round {round} allocated: {allocations:?}"
        );
        assert_eq!(allocations.count_total, 0);
    }

    // 2. .fretb bundle mount
    let bundle = FretBundle::compile_single_module(source).expect("compile 10 overlays bundle");
    let mut b_tree = UiTree::new();
    let mut b_store = DataStore::new();
    let mut b_base = BaseRuntime::default();
    let mut b_mount = bundle
        .mount(
            "Main",
            &mut b_tree,
            &mut b_store,
            BundleMountOptions::default().with_tags(CONTROL_TAGS),
        )
        .expect("mount 10 overlays bundle");
    b_base
        .attach_bundle(&mut b_tree, &mut b_store, &b_mount)
        .expect("attach 10 overlays bundle");
    for _ in 0..3 {
        b_base
            .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
            .unwrap();
        let _ = b_store.publish_frame(&mut b_tree, []).unwrap();
        b_base
            .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
            .unwrap();
        layout(&mut b_tree);
        b_base.sync_layout(&mut b_tree);
    }
    let b_root = b_mount.root();
    let b_idle_pt = center(&b_tree, b_tree.find_by_key(b_root, "idle_pad").unwrap());
    for _ in 0..3 {
        b_base.sync_layout(&mut b_tree);
        b_base.sync_overlay_layout(&mut b_tree, b_root);
        b_base
            .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
            .unwrap();
        b_base.dispatch(
            &mut b_tree,
            &mut b_store,
            b_root,
            pointer_move(b_idle_pt),
            Default::default(),
        );
    }
    for round in 0..4 {
        let allocations = measure(|| {
            b_base.sync_layout(&mut b_tree);
            b_base.sync_overlay_layout(&mut b_tree, b_root);
            b_base
                .flush_bundle(&mut b_tree, &mut b_store, &mut b_mount)
                .unwrap();
            b_base.dispatch(
                &mut b_tree,
                &mut b_store,
                b_root,
                pointer_move(b_idle_pt),
                Default::default(),
            );
        });
        assert_eq!(
            allocations.bytes_total, 0,
            "bundle 10 closed overlays round {round} allocated: {allocations:?}"
        );
        assert_eq!(allocations.count_total, 0);
    }
}

#[test]
fn popover_toggling_direction_on_separate_anchor_ancestor_updates_placement_while_open() {
    let source = r#"@fret(1)
extern is_rtl: Bool
export component Main() {
    row(w: 480px, h: 360px, pad: 160px) {
        popover(key: "pop", default_open: true, side: .start) {
            col(gap: 12px) {
                button(key: "trig", value: "Open", w: 80px, h: 28px) @wire(headless::Popover::Trigger) as export part trigger
                row(key: "dir_scope", direction: is_rtl ? .rtl : .ltr) {
                    row(key: "sep_anchor", w: 100px, h: 32px) @wire(headless::Popover::PopoverAnchor) as export part popover_anchor
                }
            }
            col(key: "panel", w: 80px, h: 48px) @wire(headless::Popover::Content) as export part content
        }
    }
}
"#;
    let mut store = DataStore::new();
    let is_rtl = store.path("is_rtl");
    assert!(store.set(is_rtl, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let panel = node(&tree, &store, &mounted, "panel");
    let sep_anchor = node(&tree, &store, &mounted, "sep_anchor");
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel).unwrap().target,
        PlacementTarget::Anchor(sep_anchor)
    );
    assert_eq!(
        tree.layer_placement(panel).unwrap().side,
        PlacementSide::Left
    );

    // Toggle LTR -> RTL while Popover stays open.
    assert!(store.set(is_rtl, UiValue::Bool(true)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel).unwrap().side,
        PlacementSide::Right,
        "switching separate anchor ancestor to RTL while open must flip placement immediately"
    );

    // Toggle RTL -> LTR while Popover stays open.
    assert!(store.set(is_rtl, UiValue::Bool(false)));
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, pop).unwrap().presented);
    assert_eq!(
        tree.layer_placement(panel).unwrap().side,
        PlacementSide::Left,
        "switching separate anchor ancestor back to LTR while open must restore placement"
    );
}

#[test]
fn hold_button_inside_display_contents_popover_trigger_and_close_full_input_matrix() {
    let source = r#"@fret(1)
action held_open()
action held_close()
extern loading: Bool
extern disabled: Bool
extern delegate_open: Bool
export component Main() {
    col(w: 480px, h: 360px, pad: 16px, gap: 16px) {
        popover(key: "pop", delegate_open: delegate_open) {
            col(key: "trig_wrap", display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                hold_button(key: "open_hold", hold_ms: 100, loading: loading) {
                    on press => emit held_open()
                    row(key: "open_face", w: 130px, h: 32px, disabled: disabled, a11y_label: "Hold to open")
                        @wire(headless::HoldButton::Trigger) as export part trigger {
                        text("Hold to open")
                    }
                }
            }
            col(key: "panel", w: 200px, h: 90px) @wire(headless::Popover::Content) as export part content {
                col(key: "close_wrap", display: .contents) @wire(headless::Popover::Close) as export part close {
                    hold_button(key: "close_hold", hold_ms: 100) {
                        on press => emit held_close()
                        row(key: "close_face", w: 130px, h: 32px, a11y_label: "Hold to close")
                            @wire(headless::HoldButton::Trigger) as export part trigger {
                            text("Hold to close")
                        }
                    }
                }
            }
        }
        popover(key: "silent_pop", delegate_open: delegate_open) {
            col(key: "silent_trig_wrap", display: .contents) @wire(headless::Popover::Trigger) as export part trigger {
                hold_button(key: "silent_hold", hold_ms: 100, loading: loading) {
                    row(key: "silent_face", w: 130px, h: 32px, disabled: disabled, a11y_label: "Silent hold")
                        @wire(headless::HoldButton::Trigger) as export part trigger {
                        text("Silent hold")
                    }
                }
            }
            col(key: "silent_panel", w: 180px, h: 72px) @wire(headless::Popover::Content) as export part content {
                text("Opened silently")
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let loading = store.path("loading");
    let disabled = store.path("disabled");
    let delegate_open = store.path("delegate_open");
    assert!(store.set(loading, UiValue::Bool(false)));
    assert!(store.set(disabled, UiValue::Bool(false)));
    assert!(store.set(delegate_open, UiValue::Bool(false)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    let root = mounted.root();
    let pop = base.control(node(&tree, &store, &mounted, "pop")).unwrap();
    let silent_pop = base
        .control(node(&tree, &store, &mounted, "silent_pop"))
        .unwrap();
    let open_face = node(&tree, &store, &mounted, "open_face");
    let close_face = node(&tree, &store, &mounted, "close_face");
    let silent_face = node(&tree, &store, &mounted, "silent_face");
    let mut frame = 1u64;

    // Silent HoldButton inside PopoverTrigger advertises ACTIVATE + HasPopup::Dialog.
    let silent_sem = tree.semantic_node(silent_face).unwrap();
    assert_eq!(silent_sem.has_popup, Some(HasPopup::Dialog));
    assert!(silent_sem.actions.contains(SemanticsActions::ACTIVATE));

    // 1. Short click on wrapped HoldButton trigger stays closed.
    for event in click_events(center(&tree, open_face)) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(trigger_names(&store, &actions).is_empty());
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);

    // 2. Cancelled mouse hold (PointerCancel before 100ms) stays closed.
    let open_pt = center(&tree, open_face);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, open_pt),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(40));
    frame += 1;
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::PointerCancel {
            id: PointerId::Mouse,
        },
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(trigger_names(&store, &actions).is_empty());
    assert!(!base.overlay_state(&tree, pop).unwrap().presented);

    // 3. Full mouse hold on HoldButton inside PopoverTrigger opens Popover!
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, open_pt),
        Default::default(),
    );
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["held_open"]);
    assert!(
        base.overlay_state(&tree, pop).unwrap().presented,
        "full mouse hold on wrapped HoldButton inside PopoverTrigger must open Popover"
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, open_pt),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // 4. Full mouse hold on HoldButton inside PopoverClose closes Popover!
    let close_pt = center(&tree, close_face);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, close_pt),
        Default::default(),
    );
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["held_close"]);
    assert!(
        !base.overlay_state(&tree, pop).unwrap().presented,
        "full mouse hold on wrapped HoldButton inside PopoverClose must close Popover"
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, close_pt),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // 5. Full Enter hold on HoldButton inside PopoverTrigger opens, and full Enter hold on Close closes!
    assert!(tree.set_focus_in(root, open_face));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Enter),
        Default::default(),
    );
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["held_open"]);
    assert!(
        base.overlay_state(&tree, pop).unwrap().presented,
        "full Enter hold on wrapped HoldButton inside PopoverTrigger must open Popover"
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_up(KeyCode::Enter),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    assert!(tree.set_focus_in(root, close_face));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Enter),
        Default::default(),
    );
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(trigger_names(&store, &actions), ["held_close"]);
    assert!(
        !base.overlay_state(&tree, pop).unwrap().presented,
        "full Enter hold on wrapped HoldButton inside PopoverClose must close Popover"
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_up(KeyCode::Enter),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // 6. AccessKit 2-step confirm on SILENT HoldButton inside PopoverTrigger opens Popover!
    let first = semantic_activate(&mut base, &mut tree, &mut store, root, silent_face);
    assert!(first.handled && first.consumed_activate);
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, silent_pop).unwrap().presented);

    let second = semantic_activate(&mut base, &mut tree, &mut store, root, silent_face);
    assert!(second.handled && second.consumed_activate);
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        base.overlay_state(&tree, silent_pop).unwrap().presented,
        "2-step AccessKit confirm on silent wrapped HoldButton must open Popover"
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Escape),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, silent_pop).unwrap().presented);

    // 7. Silent HoldButton mouse hold also opens Popover.
    let silent_pt = center(&tree, silent_face);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, silent_pt),
        Default::default(),
    );
    for _ in 0..4 {
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
        frame += 1;
    }
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(base.overlay_state(&tree, silent_pop).unwrap().presented);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, silent_pt),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Escape),
        Default::default(),
    );
    flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.overlay_state(&tree, silent_pop).unwrap().presented);

    // 8. loading, disabled, and delegate_open keep HoldButton trigger strictly blocked from opening.
    for (flag, expect_press_on_open_face) in
        [(loading, false), (disabled, false), (delegate_open, true)]
    {
        assert!(store.set(flag, UiValue::Bool(true)));
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        if flag == delegate_open {
            assert!(
                !tree
                    .semantic_node(silent_face)
                    .unwrap()
                    .actions
                    .contains(SemanticsActions::ACTIVATE),
                "silent HoldButton inside delegate_open PopoverTrigger must not advertise ACTIVATE"
            );
        }
        let open_pt = center(&tree, open_face);
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, open_pt),
            Default::default(),
        );
        for _ in 0..4 {
            base.advance(&mut tree, &mut store, frame, Duration::from_millis(50));
            frame += 1;
        }
        let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        assert!(
            !base.overlay_state(&tree, pop).unwrap().presented,
            "blocked HoldButton trigger must not auto-open Popover"
        );
        assert_eq!(
            trigger_names(&store, &actions).is_empty(),
            !expect_press_on_open_face
        );
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, open_pt),
            Default::default(),
        );
        assert!(store.set(flag, UiValue::Bool(false)));
        flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    }
}

#[test]
fn tooltip_display_contents_only_when_truncated_with_non_focusable_prefix_and_sibling_text() {
    let source = r#"@fret(1)
extern wide: Bool
export component Main() {
    col(w: 480px, h: 360px, pad: 16px) {
        row(w: wide ? 380px : 96px, h: 32px, gap: 6px, align_y: .center) {
            tooltip(key: "tip", only_when_truncated: true, delay_ms: 0) {
                col(key: "trig_wrap", display: .contents) @wire(headless::Tooltip::Trigger) as export part trigger {
                    row(key: "prefix_icon", w: 16px, h: 16px)
                    text(
                        "A very long non-focusable sibling text label",
                        key: "trunc_label",
                        w: wide ? 340px : 64px,
                        max_lines: 1,
                        truncate: true,
                    )
                }
                text("Full sibling label", key: "help") @wire(headless::Tooltip::Content) as export part content
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let wide = store.path("wide");
    assert!(store.set(wide, UiValue::Bool(true)));
    let (mut base, mut tree, mut store, mut mounted) = mount(source, "Main", store);
    let mut text = TextLayoutCache::new();
    text.register_font_bytes(ttf_noto_sans::REGULAR);
    flush_all_with_text(&mut base, &mut tree, &mut store, &mut mounted, &mut text);

    let root = mounted.root();
    let tip = base.control(node(&tree, &store, &mounted, "tip")).unwrap();
    let prefix_icon = node(&tree, &store, &mounted, "prefix_icon");
    let mut frame = 1u64;

    // Wide (not truncated): hovering prefix_icon must NOT present Tooltip.
    let hover_pt = center(&tree, prefix_icon);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(hover_pt),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(20));
    frame += 1;
    flush_all_with_text(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    assert!(
        !base.overlay_state(&tree, tip).unwrap().presented,
        "untruncated sibling text inside Display::Contents trigger must not present Tooltip"
    );

    // Narrow (truncated): Tooltip must present on hover even though prefix_icon is first!
    assert!(store.set(wide, UiValue::Bool(false)));
    flush_all_with_text(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    let hover_pt = center(&tree, prefix_icon);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        pointer_move(hover_pt),
        Default::default(),
    );
    base.advance(&mut tree, &mut store, frame, Duration::from_millis(20));
    flush_all_with_text(&mut base, &mut tree, &mut store, &mut mounted, &mut text);
    assert!(
        base.overlay_state(&tree, tip).unwrap().presented,
        "truncated sibling text after non-focusable prefix box inside Display::Contents trigger must present Tooltip"
    );
}
