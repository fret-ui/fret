use super::*;
use fret_core::{
    InputEvent, KeyStroke, Modifiers,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::runtime::{BundleMountOptions, FretBundle};

#[test]
fn managed_portal_reanchored_to_surface_is_independent_of_old_parent() {
    use crate::overlay::{FloatingRequest, OverlayRequests, layer};
    use fret_core::{
        NodeKind,
        behaviors::{LayerKind, PortalClip, PortalModal, PortalSpec},
    };

    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, Default::default());
    let outside = tree
        .spawn_child(surface, NodeKind::Box, Default::default())
        .unwrap();
    let parent = tree
        .spawn_child(surface, NodeKind::Box, Default::default())
        .unwrap();
    let inside = tree
        .spawn_child(parent, NodeKind::Box, Default::default())
        .unwrap();
    let child = tree
        .spawn_child(surface, NodeKind::Box, Default::default())
        .unwrap();
    let seat = tree.capture_presentation_seat(SeatId::PRIMARY);
    let mut floating = OverlayRequests::default();
    floating
        .present(
            &mut tree,
            FloatingRequest::new(surface, seat, layer(parent, LayerKind::Popover)),
        )
        .unwrap();
    let host = tree
        .capture_portal_host(surface, surface, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let declare = |tree: &mut UiTree, anchor| {
        tree.publish_declarative_portal(
            surface,
            child,
            true,
            Some(PortalSpec::new(host, seat).with_anchor(tree.occupant_id(anchor))),
        );
    };
    declare(&mut tree, inside);
    let old = floating
        .present(
            &mut tree,
            FloatingRequest::new(surface, seat, layer(child, LayerKind::Popover)),
        )
        .unwrap();
    assert_eq!(
        tree.presentation_layer(old).unwrap().parent_layer,
        Some(parent)
    );
    declare(&mut tree, outside);
    floating.refresh(&mut tree);
    let new = floating.opening(&tree, child).unwrap();
    assert_ne!(old, new);
    assert_eq!(tree.presentation_layer(new).unwrap().parent_layer, None);
    assert!(floating.close(&mut tree, parent));
    assert_eq!(floating.opening(&tree, child), Some(new));
}

#[test]
fn overlay_request_resumes_only_its_own_occupant_and_seat() {
    use crate::overlay::{FloatingRequest, OverlayRequests, layer};
    use fret_core::{
        NodeKind,
        behaviors::{LayerKind, OpenPresentation, PortalClip, PortalModal, PortalSpec},
    };
    let mut tree = UiTree::new();
    let surface = tree.spawn(NodeKind::Box, Default::default());
    let content = tree
        .spawn_child(surface, NodeKind::Box, Default::default())
        .unwrap();
    let host = tree
        .capture_portal_host(surface, surface, PortalClip::Panel, PortalModal::Local)
        .unwrap();
    let seat = tree.capture_presentation_seat(SeatId(7));
    let policy = layer(content, LayerKind::Popover);
    let request = FloatingRequest::new(surface, seat, policy);
    let portal = PortalSpec::new(host, seat);
    let mut requests = OverlayRequests::default();
    tree.publish_declarative_portal(surface, content, true, Some(portal.clone()));
    let original = requests.present(&mut tree, request.clone()).unwrap();
    tree.publish_declarative_portal(surface, content, true, None);
    requests.refresh(&mut tree);
    assert!(requests.is_suspended(&tree, content));
    assert!(tree.opening_id(content).is_none());
    tree.publish_declarative_portal(surface, content, true, Some(portal.clone()));
    requests.refresh(&mut tree);
    let resumed = requests.opening(&tree, content).unwrap();
    assert_ne!(original, resumed);
    assert_eq!(tree.presentation_seat(content), Some(seat.stamp()));
    tree.publish_declarative_portal(surface, content, true, None);
    requests.refresh(&mut tree);
    tree.retire_input_seat(seat.seat());
    tree.publish_declarative_portal(surface, content, true, Some(portal));
    requests.refresh(&mut tree);
    assert!(!requests.is_suspended(&tree, content));
    assert!(tree.opening_id(content).is_none());
    let fresh = tree.capture_presentation_seat(seat.seat());
    let next = requests
        .present(&mut tree, FloatingRequest::new(surface, fresh, policy))
        .unwrap();
    assert_eq!(tree.presentation_seat(content), Some(fresh.stamp()));
    let foreign = tree
        .replace_presentation(next, OpenPresentation::surface(surface, policy))
        .unwrap();
    requests.refresh(&mut tree);
    assert!(!requests.close(&mut tree, content));
    requests.unregister(&mut tree, content);
    assert_eq!(tree.opening_id(content), Some(foreign));
}

#[test]
fn binary_rating_outputs_use_current_inputs_without_idle_range_work() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern score: Number
extern half: Bool
export component Main() {
col {
    rating &rating(value <=> score, count: 20, allow_half: half) {
        for i in [1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20] key i {
            row(size: 10px) @wire(headless::Rating::Item) as part item
        }
    }
    text &sample(f"{&rating.value}")
}
}"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let score = store.path("score");
    let half = store.path("half");
    assert!(store.set(score, 3.6.into()));
    assert!(store.set(half, true.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[score, half])
                .with_tags(CONTROL_TAGS),
        )
        .unwrap();
    let mut runtime = BaseRuntime::default();
    runtime
        .attach_bundle(&mut tree, &mut store, &mount)
        .unwrap();
    for (raw, halves, expected) in [(3.6, true, 3.5), (3.6, false, 4.), (1.3, true, 1.5)] {
        let _ = store.set(score, raw.into());
        let _ = store.set(half, halves.into());
        runtime
            .flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
        let result = mount.named_node("sample").unwrap();
        assert_eq!(
            tree.text_content(result)
                .unwrap()
                .as_str()
                .parse::<f64>()
                .unwrap(),
            expected
        );
    }
    let id = runtime
        .control(mount.named_node("rating").unwrap())
        .unwrap();
    assert_eq!(runtime.state(id).unwrap().parts().len(), 20);
    assert!(!runtime.index.ranges.contains(&id));
    assert!(runtime.active.hovered_ratings.is_empty());
    tree.layout(LayoutPass::new(ViewportMetrics::new([640., 480.])));
    tree.clear_dirty();
    runtime.sync_layout(&mut tree);
    assert!(tree.dirty_nodes().is_empty());
}

#[test]
fn attachment_checkpoints_initial_spawns_but_preserves_first_edits() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
extern readonly disabled: Bool
export component Main() {
col {
    for item in items key item { row { text(f"{item}"); frame() } }
    toggle &toggle(disabled: disabled) {
        col { frame &trigger @wire(headless::Toggle::Trigger) as part trigger }
    }
}
}"#,
    )
    .unwrap();
    for noop in [false, true] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let items = store.path("items");
        let disabled = store.path("disabled");
        assert!(store.set(items, (0..256).map(UiValue::I64).collect::<Vec<_>>().into()));
        assert!(store.set(disabled, false.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[items, disabled])
                    .with_tags(CONTROL_TAGS)
                    .with(|o| o.capture_properties = true),
            )
            .unwrap();
        let mut runtime = BaseRuntime::default();
        runtime
            .attach_bundle(&mut tree, &mut store, &mount)
            .unwrap();
        assert!(mount.live_nodes().count() > 750);
        assert_eq!(mount.control_candidates().count(), 2);
        assert_eq!(runtime.take_delta().part_nodes_visited, 2);
        let toggle = mount.named_node("toggle").unwrap();
        let trigger = mount.named_node("trigger").unwrap();
        assert_eq!(
            runtime.control(toggle),
            runtime.part_owner(trigger).map(|owner| owner.control)
        );
        runtime.scratch.reconciled_spawns = 0;
        runtime.scratch.control_nodes_visited = 0;
        if noop {
            runtime
                .flush_bundle(&mut tree, &mut store, &mut mount)
                .unwrap();
            assert_eq!(runtime.scratch.reconciled_spawns, 0);
            assert_eq!(runtime.take_delta().part_nodes_visited, 0);
        }
        assert!(store.set(disabled, true.into()));
        runtime
            .flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
        assert_eq!(runtime.scratch.reconciled_spawns, 0);
        assert_eq!(runtime.take_delta().part_nodes_visited, 0);
        assert!((1..=2).contains(&runtime.scratch.control_nodes_visited));
    }
}

#[test]
fn binary_attachment_observes_controls_removed_before_the_first_flush() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly visible: Bool
export component Main() {
col {
    if visible {
        toggle &toggle(value: false) {
            frame &trigger(w: 20px, h: 20px) @wire(headless::Toggle::Trigger) as export part trigger
        }
        base_button &temporary
    }
    base_button &surviving
}
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let visible = store.path("visible");
    assert!(store.set(visible, true.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[visible])
                .with_tags(CONTROL_TAGS),
        )
        .unwrap();
    let mut runtime = BaseRuntime::default();
    runtime
        .attach_bundle(&mut tree, &mut store, &mount)
        .unwrap();
    let toggle = mount.named_node("toggle").unwrap();
    let trigger = mount.named_node("trigger").unwrap();
    let control = runtime.control(toggle).unwrap();
    assert_eq!(runtime.part_owner(trigger).unwrap().control, control);
    let temporary_node = mount.named_node("temporary").unwrap();
    let temporary = runtime.control(temporary_node).unwrap();
    let surviving = runtime
        .control(mount.named_node("surviving").unwrap())
        .unwrap();
    assert!(runtime.active.pending_bindings.is_empty());
    runtime.sync_choices(&mut tree, temporary);
    runtime.sync_choices(&mut tree, surviving);
    assert!(runtime.active.pending_bindings.contains(&temporary));
    assert!(runtime.active.pending_bindings.contains(&surviving));
    let mut removed = SmallVec::new();
    runtime.retire(&mut tree, &mut store, temporary, &mut removed);
    assert!(runtime.state(temporary).is_none());
    assert!(!runtime.active.pending_bindings.contains(&temporary));
    assert!(runtime.active.pending_bindings.contains(&surviving));

    assert!(store.set(visible, false.into()));
    runtime
        .flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert!(tree.kind(trigger).is_none());
    assert!(runtime.state(control).is_none());
    assert!(runtime.part_owner(trigger).is_none());
    assert!(runtime.state(surviving).is_some());
    assert!(runtime.active.pending_bindings.is_empty());
}

#[test]
fn binary_tabs_sync_navigation_and_root_changes_without_property_capture() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly vertical: Bool
export component Main() wraps headless::Tabs {
tabs &tabs(default_value: "a", orientation: vertical ? .vertical : .horizontal) {
    row @wire(headless::Tabs::Strip) as export part strip {
        text &a("A", item_key: "a") @wire(headless::Tabs::Tab) as export part tab
        text &b("B", item_key: "b") @wire(headless::Tabs::Tab) as export part tab
    }
    frame &panel_a(item_key: "a") @wire(headless::Tabs::Panel) as export part panel
    frame &panel_b(item_key: "b") @wire(headless::Tabs::Panel) as export part panel
}
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let vertical = store.path("vertical");
    assert!(store.set(vertical, false.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[vertical])
                .with_tags(CONTROL_TAGS),
        )
        .unwrap();
    let mut runtime = BaseRuntime::default();
    runtime
        .attach_bundle(&mut tree, &mut store, &mount)
        .unwrap();
    let root = mount.root();
    let control = mount.named_node("tabs").unwrap();
    let control_id = runtime.control(control).unwrap();
    let a = mount.named_node("a").unwrap();
    let b = mount.named_node("b").unwrap();
    let panel_a = mount.named_node("panel_a").unwrap();
    let panel_b = mount.named_node("panel_b").unwrap();
    let Behavior::Tabs(tabs) = &runtime.controls[control_id].behavior else {
        panic!("Tabs")
    };
    assert_eq!(tabs.tabs.len(), 2);
    assert_eq!(tabs.active_panel(), Some(panel_a));
    assert!(tree.pseudo_state(a).contains(PseudoState::SELECTED));
    mount.take_delta(&mut store);

    assert!(store.set(vertical, true.into()));
    runtime
        .flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    let Behavior::Tabs(tabs) = &runtime.controls[control_id].behavior else {
        panic!("Tabs")
    };
    assert_eq!(tabs.orientation, Orientation::Vertical);
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 160.0])));
    assert!(tree.set_focus_in(root, a));
    let response = runtime.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Down), Modifiers::default()),
            repeat: false,
        },
        Default::default(),
    );
    assert!(response.consumed);
    assert_eq!(tree.focused(), Some(b));
    let Behavior::Tabs(tabs) = &runtime.controls[control_id].behavior else {
        panic!("Tabs")
    };
    assert_eq!(tabs.active_panel(), Some(panel_b));
    runtime
        .flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    let allocations = allocation_counter::measure(|| {
        runtime
            .flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap()
    });
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
}

#[test]
fn binary_destroy_tabs_settle_on_the_first_flush_and_switch_panels() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
export component Main() {
tabs &tabs(default_value: "a", keep_lifecycle: .destroy) {
    row &a(item_key: "a") @wire(headless::Tabs::Tab) as export part tab
    row &b(item_key: "b") @wire(headless::Tabs::Tab) as export part tab
    row &panel_a(item_key: "a") @wire(headless::Tabs::Panel) as export part panel { text &body_a("A") }
    row &panel_b(item_key: "b") @wire(headless::Tabs::Panel) as export part panel { text &body_b("B") }
}
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_tags(CONTROL_TAGS),
        )
        .unwrap();
    let mut base = BaseRuntime::default();
    let panel_a = mount.named_node("panel_a").unwrap();
    let panel_b = mount.named_node("panel_b").unwrap();
    let first_body = tree.occupant_id(tree.children(panel_a)[0]).unwrap();
    let dormant_body = tree.occupant_id(tree.children(panel_b)[0]).unwrap();
    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert!(first_body.is_live_in(&tree));
    assert!(!dormant_body.is_live_in(&tree));
    assert!(tree.children(panel_b).is_empty());
    tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 160.0])));
    let root = mount.root();
    let a = mount.named_node("a").unwrap();
    let b = mount.named_node("b").unwrap();
    assert!(tree.set_focus_in(root, a));
    assert!(
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(
                    KeyCode::Arrow(NavDirection::Right),
                    Modifiers::default()
                ),
                repeat: false,
            },
            Default::default()
        )
        .consumed
    );
    assert_eq!(tree.focused(), Some(b));
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert!(!first_body.is_live_in(&tree));
    assert!(tree.children(panel_a).is_empty());
    assert_eq!(
        tree.text_content(tree.children(panel_b)[0])
            .unwrap()
            .as_str(),
        "B"
    );
    let allocations = allocation_counter::measure(|| {
        base.flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap()
    });
    assert_eq!(allocations.bytes_total, 0, "{allocations:?}");
}

#[test]
fn accordion_checks_evaluated_trigger_and_content_keys() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly panel_key: String
export component Main() wraps headless::Accordion {
accordion {
    text("Section", item_key: "section") @wire(headless::Accordion::Trigger) as export part trigger
    frame(item_key: panel_key) @wire(headless::Accordion::Content) as export part content
}
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let panel_key = store.path("panel_key");
    let extern_paths = &[panel_key];
    let options = BundleMountOptions::default()
        .with_extern_paths(extern_paths)
        .with_tags(CONTROL_TAGS);
    assert!(store.set(panel_key, "different".into()));
    assert!(matches!(
        bundle.mount("Main", &mut tree, &mut store, options),
        Err(BundleError::ControlPart(_))
    ));
    assert!(store.set(panel_key, "section".into()));
    assert!(bundle.mount("Main", &mut tree, &mut store, options).is_ok());
}

#[test]
fn sparse_control_delta_reconciles_controls_mixed_with_many_plain_display_nodes() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly page: Int
extern readonly items: List<Int>
extern readonly locked: Bool
export component Main() {
    col {
        toggle &keep_toggle(value: false) {
            frame &keep_trigger(focusable: true) @wire(headless::Toggle::Trigger) { text("keep") }
        }
        if page == 0 {
            col {
                toggle &page_toggle(value: false, disabled: locked) {
                    frame &page_trigger(focusable: true) @wire(headless::Toggle::Trigger) { text("page") }
                }
                text_input &page_editor(value: "hello", readonly: true)
                col &rows {
                    for item in items key item {
                        row {
                            frame(w: 8px, h: 8px, bg: #336699)
                            text(f"row-{item}")
                        }
                    }
                }
            }
        } else {
            col {
                for item in items key item {
                    row {
                        frame(w: 8px, h: 8px, bg: #993366)
                        text(f"alt-{item}")
                    }
                }
            }
        }
    }
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let page = store.path("page");
    let items = store.path("items");
    let locked = store.path("locked");
    let many: Vec<UiValue> = (0..300).map(UiValue::I64).collect();
    assert!(store.set(page, 0i64.into()));
    assert!(store.set(items, UiValue::from(many)));
    assert!(store.set(locked, false.into()));

    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[page, items, locked])
                .with_tags(CONTROL_TAGS)
                .with(|o| o.capture_properties = true),
        )
        .unwrap();
    let mut base = BaseRuntime::default();
    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();

    // > 900 plain display nodes alongside 5 control candidates (keep_toggle/trigger, page_toggle/trigger, page_editor).
    assert!(mount.live_nodes().count() > 900);
    let keep_toggle = mount.named_node("keep_toggle").unwrap();
    let page_toggle = mount.named_node("page_toggle").unwrap();
    let page_trigger = mount.named_node("page_trigger").unwrap();
    let page_editor = mount.named_node("page_editor").unwrap();
    assert!(base.control(keep_toggle).is_some());
    assert!(base.control(page_toggle).is_some());
    assert_eq!(
        base.part_owner(page_trigger).map(|o| o.control),
        base.control(page_toggle),
    );
    assert!(base.index.authored_read_only.contains(&page_editor));

    // Switch 0 -> 1: retires > 900 plain display nodes + page_toggle + page_trigger + page_editor.
    assert!(store.set(page, 1i64.into()));
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert!(base.control(keep_toggle).is_some());
    assert!(base.control(page_toggle).is_none());
    assert!(base.part_owner(page_trigger).is_none());
    assert!(!base.index.authored_read_only.contains(&page_editor));

    // Switch 1 -> 0: spawns > 900 plain display nodes + fresh page_toggle + page_trigger + page_editor.
    assert!(store.set(page, 0i64.into()));
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    let new_toggle = mount.named_node("page_toggle").unwrap();
    let new_trigger = mount.named_node("page_trigger").unwrap();
    let new_editor = mount.named_node("page_editor").unwrap();
    assert!(base.control(keep_toggle).is_some());
    assert!(base.control(new_toggle).is_some());
    assert_eq!(
        base.part_owner(new_trigger).map(|o| o.control),
        base.control(new_toggle),
    );
    assert!(base.index.authored_read_only.contains(&new_editor));

    // Property update on surviving control still propagates cleanly.
    assert!(store.set(locked, true.into()));
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert!(
        tree.pseudo_state(new_toggle)
            .contains(fret_core::PseudoState::DISABLED)
    );
}

#[test]
fn public_reconcile_handles_large_unsorted_mount_delta_without_missing_controls() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly page: Int
extern readonly items: List<Int>
export component Main() {
    col {
        if page == 0 {
            col {
                toggle &page_toggle(value: false) {
                    frame &page_trigger(focusable: true) @wire(headless::Toggle::Trigger) { text("page") }
                }
                text_input &page_editor(value: "hello", readonly: true)
                col {
                    for item in items key item {
                        row {
                            frame(w: 8px, h: 8px, bg: #336699)
                            text(f"row-{item}")
                        }
                    }
                }
            }
        } else {
            text("empty")
        }
    }
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let page = store.path("page");
    let items = store.path("items");
    let many: Vec<UiValue> = (0..120).map(UiValue::I64).collect();
    assert!(store.set(page, 0i64.into()));
    assert!(store.set(items, UiValue::from(many)));

    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[page, items])
                .with_tags(CONTROL_TAGS)
                .with(|o| o.capture_properties = true),
        )
        .unwrap();
    let mut base = BaseRuntime::default();
    // Establish ownership without consuming the initial delta, then pass a reversed/unsorted delta
    // directly into public BaseRuntime::reconcile.
    let mut spawn_delta = mount.take_delta(&mut store);
    assert!(spawn_delta.spawned.len() > 200);
    spawn_delta.spawned.reverse();
    assert!(!spawn_delta.spawned.is_sorted());
    base.owner = Some((tree.id(), store.id()));
    base.reconcile(&mut tree, &mut store, &mount, &spawn_delta);

    let toggle = mount.named_node("page_toggle").unwrap();
    let trigger = mount.named_node("page_trigger").unwrap();
    let editor = mount.named_node("page_editor").unwrap();
    assert!(base.control(toggle).is_some());
    assert_eq!(
        base.part_owner(trigger).map(|o| o.control),
        base.control(toggle)
    );
    assert!(base.index.authored_read_only.contains(&editor));

    // Switch 0 -> 1 and feed an unsorted removed delta directly into public BaseRuntime::reconcile.
    assert!(store.set(page, 1i64.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    let mut retire_delta = mount.take_delta(&mut store);
    assert!(retire_delta.removed.len() > 200);
    retire_delta.removed.reverse();
    assert!(!retire_delta.removed.is_sorted());
    base.reconcile(&mut tree, &mut store, &mount, &retire_delta);

    assert!(base.control(toggle).is_none());
    assert!(base.part_owner(trigger).is_none());
    assert!(!base.index.authored_read_only.contains(&editor));
}

#[test]
fn recheck_controls_counter_tracks_ancestry_families_in_constant_time() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
extern readonly show_layer: Bool
extern readonly disabled: Bool
export component Main() {
    col {
        for item in items key item {
            toggle(value: false, disabled: disabled) {
                frame(focusable: true) @wire(headless::Toggle::Trigger) { text(f"{item}") }
            }
        }
        if show_layer {
            tooltip &tip(open: false) {
                frame(focusable: true) @wire(headless::Tooltip::Trigger) { text("tip") }
                frame @wire(headless::Tooltip::Content) { text("body") }
            }
        }
    }
}
"#,
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let items = store.path("items");
    let show_layer = store.path("show_layer");
    let disabled = store.path("disabled");
    let many: Vec<UiValue> = (0..120).map(UiValue::I64).collect();
    assert!(store.set(items, UiValue::from(many)));
    assert!(store.set(show_layer, false.into()));
    assert!(store.set(disabled, false.into()));

    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[items, show_layer, disabled])
                .with_tags(CONTROL_TAGS),
        )
        .unwrap();
    let mut base = BaseRuntime::default();
    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
    let instance = mount.root_instance();
    assert_eq!(base.mount_controls[&instance].ids.len(), 120);
    assert_eq!(base.mount_controls[&instance].recheck_controls, 0);

    // Warmed empty-delta flush stays zero-alloc with O(1) recheck_controls check.
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    let idle = allocation_counter::measure(|| {
        base.flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
    });
    assert_eq!(idle.bytes_total, 0, "{idle:?}");

    // Adding a Layers control increments recheck_controls to 1; removing decrements back to 0.
    assert!(store.set(show_layer, true.into()));
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert_eq!(base.mount_controls[&instance].ids.len(), 121);
    assert_eq!(base.mount_controls[&instance].recheck_controls, 1);

    assert!(store.set(show_layer, false.into()));
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert_eq!(base.mount_controls[&instance].ids.len(), 120);
    assert_eq!(base.mount_controls[&instance].recheck_controls, 0);
}
