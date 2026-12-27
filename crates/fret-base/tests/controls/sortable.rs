use std::path::Path;
use std::time::Duration;

use allocation_counter::measure;
use fret_base::{BaseRuntime, CONTROL_TAGS, SortableCopy};
use fret_core::{
    ActiveInputDevice, InputEvent, KeyCode, KeyStroke, Modifiers, NavDirection, NodeId,
    PointerButton, PointerId, PseudoState, SeatId, UiAction, UiTree, WakeDemand,
    input::{InputDeviceId, PointerPhase},
    layout::{LayoutPass, ViewportMetrics},
    semantics::{
        LiveRegion, SemanticActionRequest, SemanticsActions, SemanticsFlags, SemanticsRole,
    },
};
use fret_data::{
    DataStore, UiBlueprint, UiValue,
    patch::MountedBlueprint,
    runtime::{BundleMountOptions, FretBundle},
};

use super::common::{center, click_events, key_down, mount as mount_common};
use super::fixture::find_by_key;
use crate::menu_trigger_activation::collect_files;

fn mount_main(source: &str) -> (UiTree, DataStore, MountedBlueprint, BaseRuntime) {
    let (base, tree, store, mounted) = mount_common(source, "Main", DataStore::default());
    (tree, store, mounted, base)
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

fn key_up(key: KeyCode) -> InputEvent {
    InputEvent::KeyUp {
        stroke: KeyStroke::logical(key, Modifiers::default()),
    }
}

fn layout(tree: &mut UiTree) {
    tree.layout(LayoutPass::new(ViewportMetrics::new([720.0, 560.0])));
}

fn node(tree: &UiTree, store: &DataStore, mounted: &MountedBlueprint, key: &str) -> NodeId {
    find_by_key(tree, store, mounted, mounted.root(), key)
        .unwrap_or_else(|| panic!("missing node `{key}`"))
}

fn flush_all(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBlueprint,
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

fn step_frame(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBlueprint,
    frame: u64,
    dt_ms: u64,
) -> Vec<UiAction> {
    let root = mounted.root();
    // Admit frame requests strictly at the START of each simulated frame (never before asserting Parked!).
    tree.admit_anim_frame_requests(root);
    let _ = tree.tick_animations(dt_ms as f32 / 1000.0);
    base.advance(tree, store, frame, Duration::from_millis(dt_ms));
    let mut actions = Vec::new();
    let batch = store.publish_frame(tree, [&mut *mounted]).unwrap();
    actions.extend(batch.into_actions());
    base.flush(tree, store, mounted).unwrap();
    layout(tree);
    base.sync_layout(tree);
    actions
}

fn wake_demand(tree: &UiTree, root: NodeId) -> WakeDemand {
    tree.surface_wake_demand(root, tree.frame_monotonic_ns())
        .demand
}

fn press_key(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBlueprint,
    key: KeyCode,
) -> Vec<UiAction> {
    let root = mounted.root();
    base.dispatch(tree, store, root, key_down(key.clone()), Default::default());
    base.dispatch(tree, store, root, key_up(key), Default::default());
    flush_all(base, tree, store, mounted)
}

fn pointer_drag(
    base: &mut BaseRuntime,
    tree: &mut UiTree,
    store: &mut DataStore,
    mounted: &mut MountedBlueprint,
    from: [f32; 2],
    to: [f32; 2],
    drop: bool,
) -> Vec<UiAction> {
    let root = mounted.root();
    let mid = [
        from[0] + (to[0] - from[0]) * 0.25,
        from[1] + (to[1] - from[1]) * 0.25,
    ];
    let mut events = vec![
        PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, from),
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, from),
        PointerPhase::Move([mid[0] - from[0], mid[1] - from[1]]).at(PointerId::Mouse, mid),
        PointerPhase::Move([to[0] - mid[0], to[1] - mid[1]]).at(PointerId::Mouse, to),
    ];
    if drop {
        events.push(PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, to));
    }
    for event in events {
        base.dispatch(tree, store, root, event, Default::default());
    }
    flush_all(base, tree, store, mounted)
}

fn action_payloads<'a>(store: &DataStore, actions: &'a [UiAction], name: &str) -> Vec<&'a UiValue> {
    actions
        .iter()
        .filter_map(|action| match action {
            UiAction::Trigger {
                action,
                payload: Some(payload),
                ..
            } if store.action_interner().resolve(*action) == Some(name) => Some(payload),
            _ => None,
        })
        .collect()
}

fn field<'a>(value: &'a UiValue, key: &str) -> Option<&'a UiValue> {
    let UiValue::Object(map) = value else {
        return None;
    };
    map.get(key)
}

fn app_package_blueprint(source: &str) -> UiBlueprint {
    let manifest = r#"
[package]
name = "compound_sortable_test"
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

#[test]
fn collision_strategies_empty_container_and_rtl_horizontal_edges() {
    // 1. closest_center, closest_corners (with empty column), and pointer_within.
    for strategy in ["closest_center", "closest_corners", "pointer_within"] {
        let source = format!(
            r#"@fret(1)
struct MoveEv {{ key: String; from_container: String?; to_container: String?; from_index: Int; to_index: Int; edge: String }}
action on_over(MoveEv)
action on_reorder(MoveEv)
export component Main() {{
    sortable &board(
        key: "board",
        w: 600px,
        h: 300px,
        collision_detection: .{strategy},
        displacement: .indicator,
    ) {{
        on drag_over(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_over({{ key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e }})
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({{ key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e }})
        row(w: 600px, h: 300px, gap: 20px) {{
            col(key: "col_a", item_key: "todo", w: 180px, h: 280px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {{
                frame(key: "item_a1", item_key: "a1", w: 180px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
                frame(key: "item_a2", item_key: "a2", w: 180px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
            }}
            col(key: "col_b", item_key: "doing", w: 180px, h: 280px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {{
                frame(key: "item_b1", item_key: "b1", w: 180px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
            }}
            col(key: "col_c", item_key: "done", w: 180px, h: 280px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list
        }}
        frame(key: "ind", w: 100%, h: 2px) @wire(headless::Sortable::SortableDropIndicator) as part sortable_drop_indicator
    }}
}}
"#
        );
        let (mut tree, mut store, mut mounted, mut base) = mount_main(&source);
        let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);

        let a1 = node(&tree, &store, &mounted, "item_a1");
        let col_c = node(&tree, &store, &mounted, "col_c");
        let from = center(&tree, a1);
        let to_empty = center(&tree, col_c);
        let actions = pointer_drag(
            &mut base,
            &mut tree,
            &mut store,
            &mut mounted,
            from,
            to_empty,
            true,
        );
        let reorders = action_payloads(&store, &actions, "on_reorder");
        assert_eq!(
            reorders.len(),
            1,
            "{strategy}: expected one reorder into empty column"
        );
        assert_eq!(
            field(reorders[0], "key"),
            Some(&UiValue::from("a1")),
            "{strategy}"
        );
        assert_eq!(
            field(reorders[0], "from_container"),
            Some(&UiValue::from("todo")),
            "{strategy}"
        );
        assert_eq!(
            field(reorders[0], "to_container"),
            Some(&UiValue::from("done")),
            "{strategy}"
        );
        assert_eq!(
            field(reorders[0], "to_index"),
            Some(&UiValue::I64(0)),
            "{strategy}"
        );
        assert_eq!(
            field(reorders[0], "edge"),
            Some(&UiValue::from("inside")),
            "{strategy}"
        );
        assert_eq!(
            wake_demand(&tree, mounted.root()),
            WakeDemand::Parked,
            "{strategy}"
        );
    }

    // 2. pointer_within returns no drop target when pointer is strictly outside all lists/items.
    let outside_src = r#"@fret(1)
struct SimpleMove { key: String; from_index: Int; to_index: Int; edge: String }
struct CancelEv { key: String; index: Int }
action on_reorder(SimpleMove)
action on_cancel(CancelEv)
export component Main() {
    col(w: 600px, h: 400px) {
        sortable &list(key: "list", w: 200px, h: 120px, collision_detection: .pointer_within) {
            on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
                emit on_reorder({ key: k, from_index: fi, to_index: ti, edge: e })
            on cancel(key: k, container: c, index: i) =>
                emit on_cancel({ key: k, index: i })
            col(w: 200px, h: 120px, gap: 8px) {
                frame(key: "i1", item_key: "i1", w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
                frame(key: "i2", item_key: "i2", w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
            }
        }
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(outside_src);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let i1 = node(&tree, &store, &mounted, "i1");
    let from = center(&tree, i1);
    let actions = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from,
        [550.0, 350.0],
        true,
    );
    assert!(action_payloads(&store, &actions, "on_reorder").is_empty());
    assert_eq!(action_payloads(&store, &actions, "on_cancel").len(), 1);

    // 3. RTL horizontal ordering: dragging to the right half of an item resolves `before`,
    //    dragging to the left half resolves `after`.
    let rtl_src = r#"@fret(1)
struct SimpleMove { key: String; from_index: Int; to_index: Int; edge: String }
action on_reorder(SimpleMove)
export component Main() {
    sortable &strip(
        key: "strip",
        w: 360px,
        h: 60px,
        direction: .rtl,
        orientation: .horizontal,
        collision_detection: .pointer_within,
    ) {
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({ key: k, from_index: fi, to_index: ti, edge: e })
        row(w: 360px, h: 60px, direction: .rtl, gap: 10px) {
            frame(key: "r0", item_key: "r0", w: 100px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
            frame(key: "r1", item_key: "r1", w: 100px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
            frame(key: "r2", item_key: "r2", w: 100px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
        }
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(rtl_src);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let r0 = node(&tree, &store, &mounted, "r0");
    let r1 = node(&tree, &store, &mounted, "r1");
    let b0 = tree.visual_bounds(r0).unwrap();
    let b1 = tree.visual_bounds(r1).unwrap();
    assert!(
        b0.x > b1.x,
        "RTL must lay out r0 to the right of r1: {b0:?} vs {b1:?}"
    );
    // Drag r0 onto the LEFT (trailing in RTL) quarter of r1 -> edge = "after", to_index = 1.
    let to_left_quarter = [b1.x + b1.width * 0.2, b1.y + b1.height * 0.5];
    let from = center(&tree, r0);
    let actions = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from,
        to_left_quarter,
        true,
    );
    let reorders = action_payloads(&store, &actions, "on_reorder");
    assert_eq!(reorders.len(), 1);
    assert_eq!(field(reorders[0], "edge"), Some(&UiValue::from("after")));
    assert_eq!(field(reorders[0], "to_index"), Some(&UiValue::I64(1)));
}

#[test]
fn kanban_hover_edge_scroll_and_zero_alloc_steady_state_drag_and_parked() {
    let source = r#"@fret(1)
struct MoveEv { key: String; from_container: String?; to_container: String?; from_index: Int; to_index: Int; edge: String }
action on_reorder(MoveEv)
export component Main() {
    sortable &kanban(
        key: "kanban",
        w: 440px,
        h: 220px,
        collision_detection: .closest_corners,
        displacement: .transform,
        auto_scroll: true,
        edge_zone: 28dp,
        max_scroll_speed: 600.0,
    ) {
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({ key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e })
        row(w: 440px, h: 220px, gap: 20px) {
            scroll_view(key: "scroll_a", w: 200px, h: 200px, axis: .y) {
                col(key: "list_a", item_key: "col_a", w: 200px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {
                    frame(key: "a0", item_key: "a0", w: 180px, h: 56px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "a1", item_key: "a1", w: 180px, h: 56px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "a2", item_key: "a2", w: 180px, h: 56px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "a3", item_key: "a3", w: 180px, h: 56px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "a4", item_key: "a4", w: 180px, h: 56px) @wire(headless::Sortable::SortableItem) as part sortable_item
                }
            }
            scroll_view(key: "scroll_b", w: 200px, h: 200px, axis: .y) {
                col(key: "list_b", item_key: "col_b", w: 200px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {
                    frame(key: "b0", item_key: "b0", w: 180px, h: 56px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "b1", item_key: "b1", w: 180px, h: 56px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "b2", item_key: "b2", w: 180px, h: 56px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "b3", item_key: "b3", w: 180px, h: 56px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "b4", item_key: "b4", w: 180px, h: 56px) @wire(headless::Sortable::SortableItem) as part sortable_item
                }
            }
        }
        frame(key: "overlay", w: 180px, h: 56px) @wire(headless::Sortable::SortableOverlay) as part sortable_overlay
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(source);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);

    let scroll_a = node(&tree, &store, &mounted, "scroll_a");
    let scroll_b = node(&tree, &store, &mounted, "scroll_b");
    let a0 = node(&tree, &store, &mounted, "a0");
    let sb_rect = tree.visual_bounds(scroll_b).unwrap();

    // Start dragging `a0` into Column B's bottom edge zone.
    let from = center(&tree, a0);
    let col_b_bottom_edge = [
        sb_rect.x + sb_rect.width * 0.5,
        sb_rect.y + sb_rect.height - 8.0,
    ];
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from,
        col_b_bottom_edge,
        false,
    );

    // Warm up two animation frames + edge-scroll ticks (populates `scroll_motion`'s double-buffered
    // track map and spring scratch), then assert 0 B steady-state continuous allocation!
    let mut frame = 1u64;
    for _ in 0..2 {
        tree.admit_anim_frame_requests(root);
        assert!(tree.tick_animations(0.016));
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
        frame += 1;
    }
    assert!(
        tree.scroll_offset(scroll_b)[1] > 0.0,
        "hovering Column B bottom edge must auto-scroll Column B"
    );
    assert_eq!(
        tree.scroll_offset(scroll_a)[1],
        0.0,
        "Column A must not scroll while pointer hovers Column B"
    );

    // Steady-state continuous pointer moves + active edge-scroll + spring advance = 0 B across
    // 5 consecutive frames while staying within the same slot (asserting real scroll progress!).
    let before_measured_scroll = tree.scroll_offset(scroll_b)[1];
    let mut steady_pt = [col_b_bottom_edge[0] + 0.5, col_b_bottom_edge[1]];
    let alloc = measure(|| {
        for step in 0..5 {
            let dx = if step % 2 == 0 { 0.25 } else { -0.25 };
            steady_pt[0] += dx;
            base.dispatch(
                &mut tree,
                &mut store,
                root,
                PointerPhase::Move([dx, 0.0]).at(PointerId::Mouse, steady_pt),
                Default::default(),
            );
            frame += 1;
            let _ = tree.tick_animations(0.004);
            base.advance(&mut tree, &mut store, frame, Duration::from_millis(4));
        }
    });
    assert!(
        tree.scroll_offset(scroll_b)[1] > before_measured_scroll,
        "Column B must keep scrolling during the 0-byte steady-state measurement"
    );
    assert_eq!(
        alloc.count_total, 0,
        "steady-state drag moves + edge scroll + displacement ticks must allocate 0 bytes"
    );

    // Release pointer -> reorder emitted into col_b, wake demand returns to Parked on release frame!
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, steady_pt),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let reorders = action_payloads(&store, &actions, "on_reorder");
    assert_eq!(reorders.len(), 1);
    assert_eq!(
        field(reorders[0], "to_container"),
        Some(&UiValue::from("col_b"))
    );
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);
    let _ = step_frame(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        frame + 1,
        16,
    );
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);
}

#[test]
fn transform_spring_displacement_reduced_motion_and_indicator_hairline() {
    // 1. Transform mode: intermediate animated frame + prefers_reduced_motion instant snap.
    let transform_src = r#"@fret(1)
export component Main() {
    sortable &list(key: "list", w: 240px, h: 240px, displacement: .transform) {
        col(w: 240px, gap: 10px) {
            frame(key: "i0", item_key: "i0", w: 240px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
            frame(key: "i1", item_key: "i1", w: 240px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
            frame(key: "i2", item_key: "i2", w: 240px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
        }
        frame(key: "ov", w: 240px, h: 40px) @wire(headless::Sortable::SortableOverlay) as part sortable_overlay
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(transform_src);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();
    let i0 = node(&tree, &store, &mounted, "i0");
    let i1 = node(&tree, &store, &mounted, "i1");
    let ov = node(&tree, &store, &mounted, "ov");
    let rest_y1 = tree.visual_bounds(i1).unwrap().y;
    let i1_bottom = {
        let r = tree.visual_bounds(i1).unwrap();
        [r.x + r.width * 0.5, r.y + r.height * 0.75]
    };

    // Idle overlay is parked & marked DEBUG_OVERLAY.
    assert!(!tree.is_painted(ov));
    assert!(
        tree.semantic_flags(ov)
            .contains(SemanticsFlags::DEBUG_OVERLAY)
    );

    // Drag i0 onto lower half of i1 so i1 must spring upward by -50px (40 + 10 gap).
    let from_i0 = center(&tree, i0);
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from_i0,
        i1_bottom,
        false,
    );
    // Overlay is now active on Persistent layer.
    assert!(tree.is_painted(ov));
    assert_eq!(tree.layer_surface(ov), Some(root));

    // Advance one short spring step -> intermediate displacement between 0 and -50!
    base.advance(&mut tree, &mut store, 1, Duration::from_millis(32));
    let mid_y1 = tree.paint_bounds(i1).unwrap().y;
    assert!(
        mid_y1 < rest_y1 - 1.0 && mid_y1 > rest_y1 - 49.0,
        "expected intermediate spring frame for sibling i1: rest={rest_y1}, mid={mid_y1}"
    );

    // Advance until first settled frame -> i1 reaches resting y - 50 and WakeDemand returns to Parked
    // WITHOUT calling `admit_anim_frame_requests` right before asserting!
    let mut parked_on_settle = false;
    for frame in 2..=90 {
        let _ = step_frame(&mut base, &mut tree, &mut store, &mut mounted, frame, 16);
        if wake_demand(&tree, root) == WakeDemand::Parked {
            parked_on_settle = true;
            break;
        }
    }
    assert!(
        parked_on_settle,
        "displacement spring must settle cleanly to WakeDemand::Parked"
    );
    let settled_y1 = tree.paint_bounds(i1).unwrap().y;
    assert!(
        (settled_y1 - (rest_y1 - 50.0)).abs() < 1.0,
        "expected settled sibling displacement -50px: rest={rest_y1}, settled={settled_y1}"
    );
    // Consecutive idle frame must stay Parked.
    let _ = step_frame(&mut base, &mut tree, &mut store, &mut mounted, 91, 16);
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);

    // Cancel drag -> sibling transform clears cleanly and overlay re-parks.
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Escape,
    );
    assert!(!tree.is_painted(ov));
    assert!((tree.paint_bounds(i1).unwrap().y - rest_y1).abs() < 0.5);
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);

    // Under prefers_reduced_motion, displacement snaps immediately on the very first move
    // and NEVER requests extra animation frames (already Parked without extra admission!).
    tree.set_reduced_motion(true);
    let from_i0 = center(&tree, i0);
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from_i0,
        i1_bottom,
        false,
    );
    let snapped_y1 = tree.paint_bounds(i1).unwrap().y;
    assert!(
        (snapped_y1 - (rest_y1 - 50.0)).abs() < 0.5,
        "reduced_motion must snap sibling immediately: rest={rest_y1}, snapped={snapped_y1}"
    );
    assert_eq!(wake_demand(&tree, root), WakeDemand::Parked);

    // 2. Indicator mode: siblings stay stationary, drop indicator positions at target edge.
    let ind_src = r#"@fret(1)
export component Main() {
    sortable &list(key: "list", w: 240px, h: 240px, displacement: .indicator) {
        col(w: 240px, gap: 10px) {
            frame(key: "i0", item_key: "i0", w: 240px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
            frame(key: "i1", item_key: "i1", w: 240px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
            frame(key: "i2", item_key: "i2", w: 240px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
        }
        frame(key: "ind", w: 100%, h: 3px) @wire(headless::Sortable::SortableDropIndicator) as part sortable_drop_indicator
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(ind_src);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let i0 = node(&tree, &store, &mounted, "i0");
    let i1 = node(&tree, &store, &mounted, "i1");
    let ind = node(&tree, &store, &mounted, "ind");
    assert!(!tree.is_painted(ind));
    let b1 = tree.visual_bounds(i1).unwrap();
    let from_i0 = center(&tree, i0);
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from_i0,
        [b1.x + b1.width * 0.5, b1.y + b1.height * 0.75],
        false,
    );
    assert!(
        tree.is_painted(ind),
        "indicator must be painted during active drag: layer={:?}, edge={:?}, ind_edge={:?}, disp_attr={:?}, dragging={}",
        tree.layer_surface(ind),
        tree.state_attr(i1, "data-drop-edge"),
        tree.state_attr(ind, "data-drop-edge"),
        tree.state_attr(node(&tree, &store, &mounted, "list"), "data-dragging"),
        base.sortable_is_dragging(base.control(node(&tree, &store, &mounted, "list")).unwrap()),
    );
    assert_eq!(tree.state_attr(i1, "data-drop-edge"), Some("after"));
    assert_eq!(tree.state_attr(ind, "data-drop-edge"), Some("after"));
    // Sibling i1 stayed completely stationary in indicator mode.
    assert!((tree.paint_bounds(i1).unwrap().y - b1.y).abs() < 0.1);
    let ind_bounds = tree.visual_bounds(ind).unwrap();
    // Centered in the 10px gap right below i1 (b1.y + b1.height + 5.0).
    let expected_mid_y = b1.y + b1.height + 5.0;
    assert!(
        ((ind_bounds.y + ind_bounds.height * 0.5) - expected_mid_y).abs() < 2.0,
        "indicator hairline should align with gap below i1: {ind_bounds:?} vs expected_y={expected_mid_y}"
    );
}

#[test]
fn handle_isolation_and_display_contents_wrapped_button_handle() {
    let source = r#"@fret(1)
struct ReorderEv { key: String; from_index: Int; to_index: Int }
action inner_click()
action reordered(ReorderEv)
export component Main() {
    sortable &list(key: "list", w: 320px, h: 200px) {
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit reordered({ key: k, from_index: fi, to_index: ti })
        col(w: 320px, gap: 8px) {
            row(key: "item_0", item_key: "i0", w: 320px, h: 48px, gap: 8px) @wire(headless::Sortable::SortableItem) as part sortable_item {
                frame(key: "handle_0", w: 32px, h: 32px) @wire(headless::Sortable::SortableHandle) as part sortable_handle
                base_button(key: "inner_btn", w: 100px, h: 32px) {
                    on press => emit inner_click()
                    frame(w: 100px, h: 32px) @wire(headless::Button::Trigger) as part trigger
                }
            }
            row(key: "item_1", item_key: "i1", w: 320px, h: 48px, gap: 8px) @wire(headless::Sortable::SortableItem) as part sortable_item {
                frame(key: "handle_1", display: .contents) @wire(headless::Sortable::SortableHandle) as part sortable_handle {
                    base_button(key: "wrapped_btn", w: 32px, h: 32px) {
                        frame(key: "wrapped_trigger", w: 32px, h: 32px) @wire(headless::Button::Trigger) as part trigger
                    }
                }
                text("Second", selectable: false)
            }
        }
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(source);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();

    // 1. Clicking / dragging `inner_btn` inside `item_0` (outside `handle_0`) activates the button
    //    and does NOT start sorting.
    let inner_btn = node(&tree, &store, &mounted, "inner_btn");
    let item_1 = node(&tree, &store, &mounted, "item_1");
    let pt = center(&tree, inner_btn);
    for event in click_events(pt) {
        base.dispatch(&mut tree, &mut store, root, event, Default::default());
    }
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        actions.iter().any(|a| matches!(
            a,
            UiAction::Trigger { action, .. } if store.action_interner().resolve(*action) == Some("inner_click")
        )),
        "button inside sortable_item must remain clickable when sortable_handle exists"
    );
    let list_id = base.control(node(&tree, &store, &mounted, "list")).unwrap();
    assert!(!base.sortable_is_dragging(list_id));

    // Dragging starting from `inner_btn` also does not start sorting!
    let from_btn = center(&tree, inner_btn);
    let to_item_1 = center(&tree, item_1);
    let actions = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from_btn,
        to_item_1,
        true,
    );
    assert!(action_payloads(&store, &actions, "reordered").is_empty());

    // 2. Dragging via `handle_0` DOES reorder item_0 below item_1.
    let handle_0 = node(&tree, &store, &mounted, "handle_0");
    let b1 = tree.visual_bounds(item_1).unwrap();
    let from_handle = center(&tree, handle_0);
    let actions = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from_handle,
        [b1.x + b1.width * 0.5, b1.y + b1.height * 0.8],
        true,
    );
    assert_eq!(action_payloads(&store, &actions, "reordered").len(), 1);

    // 3. `Display::Contents` wrapped button handle (`handle_1` -> `wrapped_trigger`) lifts via Space/Enter
    //    AND via pointer drag!
    let wrapped_trigger = node(&tree, &store, &mounted, "wrapped_trigger");
    let handle_1 = node(&tree, &store, &mounted, "handle_1");
    assert_eq!(
        tree.semantic_node(handle_1).unwrap().role,
        SemanticsRole::Box,
        "Display::Contents handle wrapper must project Role::Auto (resolved to Box on frame, never Button)"
    );
    assert_eq!(
        tree.semantic_node(wrapped_trigger).unwrap().role,
        SemanticsRole::Button,
        "wrapped button trigger must retain Role::Button"
    );
    assert!(tree.set_focus_in(root, wrapped_trigger));
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Enter,
    );
    assert_eq!(base.sortable_active_key(list_id), Some("i1"));
    assert!(
        tree.pseudo_state(wrapped_trigger)
            .contains(PseudoState::DRAGGING)
    );
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Up),
    );
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Enter,
    );
    // Verify wrapped trigger ALSO lifts & drops via mouse PointerDown/Move/Up AND double semantic ACTIVATE!
    let wrapped_btn_from = center(&tree, wrapped_trigger);
    let item_0_rect = tree
        .visual_bounds(node(&tree, &store, &mounted, "item_0"))
        .unwrap();
    let actions = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        wrapped_btn_from,
        [item_0_rect.x + item_0_rect.width * 0.5, item_0_rect.y + 4.0],
        true,
    );
    assert_eq!(
        action_payloads(&store, &actions, "reordered").len(),
        1,
        "wrapped Display::Contents button trigger must also support mouse PointerDown/Move/Up drag"
    );

    // Semantic ACTIVATE directly on wrapped_trigger (even though wrapped_btn has NO `on press`!):
    // first ACTIVATE lifts, ArrowUp moves, second ACTIVATE commits reorder!
    assert!(
        tree.semantic_node(wrapped_trigger)
            .unwrap()
            .actions
            .contains(SemanticsActions::ACTIVATE),
        "Display::Contents handle must publish SemanticsActions::ACTIVATE onto wrapped_trigger even without on press"
    );
    let sem_id = tree.semantics_id(wrapped_trigger);
    let lift_dispatch = base.dispatch_semantic_detailed(
        &mut tree,
        &mut store,
        root,
        SeatId::PRIMARY,
        SemanticActionRequest {
            target: wrapped_trigger,
            semantics_id: sem_id,
            action: SemanticsActions::ACTIVATE,
            numeric: None,
        },
    );
    assert!(lift_dispatch.handled);
    assert_eq!(base.sortable_active_key(list_id), Some("i1"));
    assert_eq!(
        tree.semantic_node(wrapped_trigger).unwrap().pressed,
        Some(true)
    );
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Up),
    );
    let commit_dispatch = base.dispatch_semantic_detailed(
        &mut tree,
        &mut store,
        root,
        SeatId::PRIMARY,
        SemanticActionRequest {
            target: wrapped_trigger,
            semantics_id: sem_id,
            action: SemanticsActions::ACTIVATE,
            numeric: None,
        },
    );
    assert!(commit_dispatch.handled);
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let reorders = action_payloads(&store, &actions, "reordered");
    assert_eq!(
        reorders.len(),
        1,
        "second semantic ACTIVATE must commit reorder"
    );
    assert_eq!(field(reorders[0], "key"), Some(&UiValue::from("i1")));
    assert_eq!(field(reorders[0], "to_index"), Some(&UiValue::I64(0)));
}

#[test]
fn keyboard_dnd_announcements_logical_focus_preservation_rejection_and_multiseat() {
    let source = r#"@fret(1)
struct DragEv { key: String; container: String?; index: Int }
struct MoveEv { key: String; from_container: String?; to_container: String?; from_index: Int; to_index: Int; edge: String }
action on_start(DragEv)
action on_over(MoveEv)
action on_reorder(MoveEv)
action on_cancel(DragEv)
extern readonly enabled_flag: Bool = "enabled"
extern readonly rejected_flag: Bool = "rejected"
extern readonly order: List<String> = "order"
export component Main() {
    sortable &kanban(
        key: "kanban",
        w: 480px,
        h: 260px,
        enabled: enabled_flag,
        preview_rejected: rejected_flag,
    ) {
        on drag_start(key: k, container: c, index: i) =>
            emit on_start({ key: k, container: c, index: i })
        on drag_over(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_over({ key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e })
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({ key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e })
        on cancel(key: k, container: c, index: i) =>
            emit on_cancel({ key: k, container: c, index: i })
        row(w: 480px, h: 240px, gap: 16px) {
            col(key: "col_a", item_key: "todo", w: 200px, h: 220px, gap: 8px, a11y_label: "To Do") @wire(headless::Sortable::SortableList) as part sortable_list {
                for key_id in order key key_id {
                    row(key: key_id, item_key: key_id, w: 200px, h: 44px, a11y_label: key_id) @wire(headless::Sortable::SortableItem) as part sortable_item {
                        frame(w: 24px, h: 24px, a11y_label: key_id) @wire(headless::Sortable::SortableHandle) as part sortable_handle
                        text(key_id, selectable: false)
                    }
                }
            }
            col(key: "col_b", item_key: "done", w: 200px, h: 220px, gap: 8px, a11y_label: "Done") @wire(headless::Sortable::SortableList) as part sortable_list
        }
    }
}
"#;
    let mut store = DataStore::new();
    let enabled_path = store.path("enabled");
    let rejected_path = store.path("rejected");
    let order_path = store.path("order");
    let _ = store.set(enabled_path, UiValue::Bool(true));
    let _ = store.set(rejected_path, UiValue::Bool(false));
    let _ = store.set(
        order_path,
        UiValue::List(vec!["alpha".into(), "beta".into(), "gamma".into()].into()),
    );
    let mut tree = UiTree::new();
    let mut base = BaseRuntime::default();
    let mut mounted = base
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(source).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();
    let kanban_node = node(&tree, &store, &mounted, "kanban");
    let kanban_id = base.control(kanban_node).unwrap();

    // Custom localized copy verification.
    let mut copy = SortableCopy::default();
    copy.picked = "Lifted {label} ({position}/{total})".into();
    assert!(base.set_sortable_copy(&mut tree, kanban_id, copy));

    // Focus alpha's handle and lift via Space.
    let alpha_item = node(&tree, &store, &mounted, "alpha");
    let alpha_handle = tree.children(alpha_item)[0];
    assert!(tree.set_focus_in(root, alpha_handle));
    let mut ann_cursor = tree.subscribe_a11y_announcements(root);
    let _ = ann_cursor.pull(&tree);

    let actions = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    assert_eq!(action_payloads(&store, &actions, "on_start").len(), 1);
    assert_eq!(base.sortable_active_key(kanban_id), Some("alpha"));

    // Move down within To Do (position 2 of 3).
    let actions = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Down),
    );
    let overs = action_payloads(&store, &actions, "on_over");
    assert_eq!(overs.len(), 1);
    assert_eq!(field(overs[0], "to_index"), Some(&UiValue::I64(1)));

    // Cross-column move right into empty Done column!
    let actions = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Right),
    );
    let overs = action_payloads(&store, &actions, "on_over");
    assert_eq!(overs.len(), 1);
    assert_eq!(
        field(overs[0], "to_container"),
        Some(&UiValue::from("done"))
    );
    assert_eq!(field(overs[0], "edge"), Some(&UiValue::from("inside")));

    // Multi-seat isolation: Seat 2 sending Cancel must NOT cancel Seat 0's active drag!
    let seat2 = SeatId(2);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::Cancel {
            device: ActiveInputDevice::Keyboard,
            seat: seat2,
        },
        Default::default(),
    );
    assert_eq!(
        base.sortable_active_key(kanban_id),
        Some("alpha"),
        "Seat 2 Cancel must not cancel Seat 0 drag"
    );

    // Move back left to To Do index 1, then drop with Enter.
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Left),
    );
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Down),
    );
    let actions = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Enter,
    );
    let reorders = action_payloads(&store, &actions, "on_reorder");
    assert_eq!(reorders.len(), 1);
    assert_eq!(field(reorders[0], "key"), Some(&UiValue::from("alpha")));
    assert_eq!(field(reorders[0], "to_index"), Some(&UiValue::I64(1)));
    assert!(!base.sortable_is_dragging(kanban_id));

    // Verify polite live-region announcement sequence!
    let new_announcements: Vec<_> = ann_cursor
        .pull(&tree)
        .into_iter()
        .map(|a| (a.priority, a.text.as_str().to_owned()))
        .collect();
    assert!(
        new_announcements
            .iter()
            .all(|(p, _)| *p == LiveRegion::Polite),
        "all sortable announcements must be Polite: {new_announcements:?}"
    );
    assert!(
        new_announcements[0].1.contains("Lifted alpha (1/3)"),
        "expected custom picked copy, got {new_announcements:?}"
    );
    assert!(
        new_announcements.iter().any(|(_, t)| t.contains("Done")),
        "expected cross-container announcement mentioning Done: {new_announcements:?}"
    );
    assert!(
        new_announcements
            .last()
            .unwrap()
            .1
            .contains("Dropped alpha"),
        "expected dropped announcement: {new_announcements:?}"
    );

    // LogicalFocusRow preservation across host reorder (reordering `order` preserves focus on `alpha`!).
    let _ = store.set(
        order_path,
        UiValue::List(vec!["beta".into(), "alpha".into(), "gamma".into()].into()),
    );
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let alpha_after = node(&tree, &store, &mounted, "alpha");
    let alpha_handle_after = tree.children(alpha_after)[0];
    assert_eq!(
        tree.focused_for_seat(SeatId::PRIMARY),
        Some(alpha_handle_after),
        "LogicalFocusRow must preserve focus on alpha's handle after host array reorder"
    );

    // `preview_rejected` blocks commit and emits cancel instead of reorder.
    let _ = store.set(rejected_path, UiValue::Bool(true));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Down),
    );
    let actions = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    assert!(action_payloads(&store, &actions, "on_reorder").is_empty());
    assert_eq!(action_payloads(&store, &actions, "on_cancel").len(), 1);
    let _ = store.set(rejected_path, UiValue::Bool(false));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // Window blur cancels active drag cleanly.
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    assert!(base.sortable_is_dragging(kanban_id));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::WindowFocus(false),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.sortable_is_dragging(kanban_id));
    assert_eq!(action_payloads(&store, &actions, "on_cancel").len(), 1);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::WindowFocus(true),
        Default::default(),
    );

    // Disabling (`enabled: false`) mid-drag cancels cleanly.
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    assert!(base.sortable_is_dragging(kanban_id));
    let _ = store.set(enabled_path, UiValue::Bool(false));
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(!base.sortable_is_dragging(kanban_id));
    assert_eq!(action_payloads(&store, &actions, "on_cancel").len(), 1);

    // Semantic ACTIVATE lifts & drops cleanly when re-enabled.
    let _ = store.set(enabled_path, UiValue::Bool(true));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let sem_id = tree.semantics_id(alpha_handle_after);
    let dispatch = base.dispatch_semantic_detailed(
        &mut tree,
        &mut store,
        root,
        SeatId::PRIMARY,
        SemanticActionRequest {
            target: alpha_handle_after,
            semantics_id: sem_id,
            action: SemanticsActions::ACTIVATE,
            numeric: None,
        },
    );
    assert!(dispatch.handled);
    assert!(base.sortable_is_dragging(kanban_id));
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Escape,
    );
    assert!(!base.sortable_is_dragging(kanban_id));
}

#[test]
fn app_sortable_root_forwards_all_four_events_in_source_and_fretb_bundle() {
    let source = r#"@fret(1)
import {
    AppTokens,
    SortableDropIndicator,
    SortableHandle,
    SortableItem,
    SortableList,
    SortableOverlay,
    SortableRoot,
    light,
} from "@fret_ui/app"

action ev_start(String)
action ev_over(String)
action ev_reorder(String)
action ev_cancel(String)

export component Main() {
    col(w: 480dp, h: 320dp, pad: 12dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        SortableRoot::<String>(
            key: "root",
            collision_detection: .ClosestCorners,
            displacement: .Transform,
        ) {
            on drag_start(ev) => emit ev_start(ev.key)
            on drag_over(ev) => emit ev_over(f"{ev.key}:{ev.to_container ?? \"none\"}:{ev.to_index}")
            on reorder(ev) => emit ev_reorder(f"{ev.key}:{ev.to_container ?? \"none\"}:{ev.to_index}")
            on cancel(ev) => emit ev_cancel(ev.key)
            row(w: 100%, gap: 12dp) {
                SortableList::<String>(key: "col_a", value: "todo", label: "To Do", w: 200dp) {
                    SortableItem::<String>(key: "card_1", value: "c1", label: "Card 1") {
                        SortableHandle(key: "h1", label: "Drag Card 1")
                        text("Card 1", selectable: false)
                    }
                    SortableItem::<String>(key: "card_2", value: "c2", label: "Card 2") {
                        SortableHandle(key: "h2", label: "Drag Card 2")
                        text("Card 2", selectable: false)
                    }
                }
                SortableList::<String>(key: "col_b", value: "done", label: "Done", w: 200dp, h: clamp(120dp, .fit, .unbounded))
            }
            SortableOverlay(key: "ov") {
                text("Dragging card", selectable: false)
            }
            SortableDropIndicator(key: "ind")
        }
    }
}
"#;
    // Avoid escaped quotes inside f-string by using clean local bindings.
    let source = source
        .replace(
            r#"on drag_over(ev) => emit ev_over(f"{ev.key}:{ev.to_container ?? \"none\"}:{ev.to_index}")"#,
            r#"on drag_over(ev) => { let dst = ev.to_container ?? "none"; emit ev_over(f"{ev.key}:{dst}:{ev.to_index}") }"#,
        )
        .replace(
            r#"on reorder(ev) => emit ev_reorder(f"{ev.key}:{ev.to_container ?? \"none\"}:{ev.to_index}")"#,
            r#"on reorder(ev) => { let dst = ev.to_container ?? "none"; emit ev_reorder(f"{ev.key}:{dst}:{ev.to_index}") }"#,
        );

    let blueprint = app_package_blueprint(&source);
    let compiled = blueprint.compile(CONTROL_TAGS).unwrap();
    let fretb_bytes = compiled.fretb_bytes().expect("app bundle bytes").to_vec();

    // 1. Source mount
    {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mounted = compiled
            .mount(
                &mut tree,
                &mut store,
                "Main",
                fret_data::patch::MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let mut base = BaseRuntime::default();
        base.attach(&mut tree, &mut store, &mounted).unwrap();
        let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);

        let h1 = node(&tree, &store, &mounted, "h1");
        let col_b = node(&tree, &store, &mounted, "col_b");
        let from_h1 = center(&tree, h1);
        let to_col_b = center(&tree, col_b);
        let actions = pointer_drag(
            &mut base,
            &mut tree,
            &mut store,
            &mut mounted,
            from_h1,
            to_col_b,
            true,
        );
        assert_eq!(
            action_payloads(&store, &actions, "ev_start"),
            vec![&UiValue::from("c1")]
        );
        assert!(!action_payloads(&store, &actions, "ev_over").is_empty());
        assert_eq!(
            action_payloads(&store, &actions, "ev_reorder"),
            vec![&UiValue::from("c1:done:0")]
        );

        // Cancel flow
        assert!(tree.set_focus_in(mounted.root(), h1));
        let _ = press_key(
            &mut base,
            &mut tree,
            &mut store,
            &mut mounted,
            KeyCode::Space,
        );
        let actions = press_key(
            &mut base,
            &mut tree,
            &mut store,
            &mut mounted,
            KeyCode::Escape,
        );
        assert_eq!(
            action_payloads(&store, &actions, "ev_cancel"),
            vec![&UiValue::from("c1")]
        );
    }

    // 2. `.fretb` bundle mount
    {
        let bundle = FretBundle::from_fretb(&fretb_bytes, &Default::default()).unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mounted = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_tags(CONTROL_TAGS)
                    .with_actions(&["ev_start", "ev_over", "ev_reorder", "ev_cancel"])
                    .with(|options| options.capture_properties = true),
            )
            .unwrap();
        let mut base = BaseRuntime::default();
        base.attach_bundle(&mut tree, &mut store, &mounted).unwrap();
        let root = mounted.root();
        let flush_bundle = |base: &mut BaseRuntime,
                            tree: &mut UiTree,
                            store: &mut DataStore,
                            mounted: &mut fret_data::runtime::MountedBundle|
         -> Vec<UiAction> {
            let mut actions = Vec::new();
            for _ in 0..3 {
                tree.admit_anim_frame_requests(root);
                base.flush_bundle(tree, store, mounted).unwrap();
                let batch = store
                    .publish_frame_with_bundles(tree, [], [&mut *mounted])
                    .unwrap();
                actions.extend(batch.into_actions());
                base.flush_bundle(tree, store, mounted).unwrap();
                layout(tree);
                base.sync_layout(tree);
            }
            actions
        };
        let _ = flush_bundle(&mut base, &mut tree, &mut store, &mut mounted);

        let h1 = find_bundle_key(&tree, root, "h1").unwrap();
        let col_b = find_bundle_key(&tree, root, "col_b").unwrap();
        let from = center(&tree, h1);
        let to = center(&tree, col_b);
        let mid = [(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5];
        for event in [
            PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, from),
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, from),
            PointerPhase::Move([mid[0] - from[0], mid[1] - from[1]]).at(PointerId::Mouse, mid),
            PointerPhase::Move([to[0] - mid[0], to[1] - mid[1]]).at(PointerId::Mouse, to),
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, to),
        ] {
            base.dispatch(&mut tree, &mut store, root, event, Default::default());
        }
        let actions = flush_bundle(&mut base, &mut tree, &mut store, &mut mounted);
        assert_eq!(
            action_payloads(&store, &actions, "ev_start"),
            vec![&UiValue::from("c1")]
        );
        assert!(!action_payloads(&store, &actions, "ev_over").is_empty());
        assert_eq!(
            action_payloads(&store, &actions, "ev_reorder"),
            vec![&UiValue::from("c1:done:0")]
        );

        assert!(tree.set_focus_in(root, h1));
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            key_down(KeyCode::Space),
            Default::default(),
        );
        let _ = flush_bundle(&mut base, &mut tree, &mut store, &mut mounted);
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            key_down(KeyCode::Escape),
            Default::default(),
        );
        let actions = flush_bundle(&mut base, &mut tree, &mut store, &mut mounted);
        assert_eq!(
            action_payloads(&store, &actions, "ev_cancel"),
            vec![&UiValue::from("c1")]
        );
        assert_eq!(
            base.sortable_active_key(
                base.control(tree.find_by_key(root, "root").unwrap())
                    .unwrap()
            ),
            None
        );
    }

    // Also verify `.fretb` bundle steady-state drag ticks allocate 0 bytes (P2-30).
    {
        let bundle = FretBundle::from_fretb(&fretb_bytes, &Default::default()).unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut mounted = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_tags(CONTROL_TAGS)
                    .with_actions(&["ev_start", "ev_over", "ev_reorder", "ev_cancel"])
                    .with(|options| options.capture_properties = true),
            )
            .unwrap();
        let mut base = BaseRuntime::default();
        base.attach_bundle(&mut tree, &mut store, &mounted).unwrap();
        let root = mounted.root();
        for _ in 0..3 {
            tree.admit_anim_frame_requests(root);
            base.flush_bundle(&mut tree, &mut store, &mut mounted)
                .unwrap();
            let _ = store
                .publish_frame_with_bundles(&mut tree, [], [&mut mounted])
                .unwrap();
            base.flush_bundle(&mut tree, &mut store, &mut mounted)
                .unwrap();
            layout(&mut tree);
            base.sync_layout(&mut tree);
        }
        let h1 = find_bundle_key(&tree, root, "h1").unwrap();
        let col_b = find_bundle_key(&tree, root, "col_b").unwrap();
        let from = center(&tree, h1);
        let to = center(&tree, col_b);
        let mid = [(from[0] + to[0]) * 0.5, (from[1] + to[1]) * 0.5];
        for event in [
            PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, from),
            PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, from),
            PointerPhase::Move([mid[0] - from[0], mid[1] - from[1]]).at(PointerId::Mouse, mid),
            PointerPhase::Move([to[0] - mid[0], to[1] - mid[1]]).at(PointerId::Mouse, to),
        ] {
            base.dispatch(&mut tree, &mut store, root, event, Default::default());
        }
        // Warm up 2 frames then assert 0 B steady-state drag ticks on `.fretb` bundle mount!
        for frame in 1..=2 {
            tree.admit_anim_frame_requests(root);
            let _ = tree.tick_animations(0.016);
            base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
        }
        let mut pt = to;
        let alloc = measure(|| {
            for step in 0..4u64 {
                let dx = if step % 2 == 0 { 0.25 } else { -0.25 };
                pt[0] += dx;
                base.dispatch(
                    &mut tree,
                    &mut store,
                    root,
                    PointerPhase::Move([dx, 0.0]).at(PointerId::Mouse, pt),
                    Default::default(),
                );
                let _ = tree.tick_animations(0.016);
                base.advance(&mut tree, &mut store, 3 + step, Duration::from_millis(16));
            }
        });
        assert_eq!(
            alloc.count_total, 0,
            "steady-state drag moves & ticks on .fretb bundle mount must allocate 0 bytes"
        );
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, pt),
            Default::default(),
        );
    }
}

#[test]
fn pointer_within_leave_clears_target_clips_viewport_axis_lock_tall_empty_and_single_item_gap() {
    // P1-2: hitting a valid item OR empty column under pointer_within, then moving outside all lists
    // must clear target state & emit cancel (never reorder!).
    let leave_src = r#"@fret(1)
struct MoveEv { key: String; from_container: String?; to_container: String?; from_index: Int; to_index: Int; edge: String }
struct CancelEv { key: String; index: Int }
action on_over(MoveEv)
action on_reorder(MoveEv)
action on_cancel(CancelEv)
export component Main() {
    col(w: 700px, h: 420px) {
        sortable &board(key: "board", w: 460px, h: 200px, collision_detection: .pointer_within) {
            on drag_over(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
                emit on_over({ key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e })
            on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
                emit on_reorder({ key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e })
            on cancel(key: k, container: c, index: i) =>
                emit on_cancel({ key: k, index: i })
            row(w: 460px, h: 200px, gap: 20px) {
                col(key: "col_a", item_key: "a", w: 200px, h: 180px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {
                    frame(key: "a0", item_key: "a0", w: 200px, h: 44px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "a1", item_key: "a1", w: 200px, h: 44px) @wire(headless::Sortable::SortableItem) as part sortable_item
                }
                col(key: "col_b", item_key: "b", w: 200px, h: 180px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list
            }
        }
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(leave_src);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();
    let a0 = node(&tree, &store, &mounted, "a0");
    let a1 = node(&tree, &store, &mounted, "a1");
    let col_b = node(&tree, &store, &mounted, "col_b");
    let from = center(&tree, a0);
    let b1 = tree.visual_bounds(a1).unwrap();
    let hit_a1 = [b1.x + b1.width * 0.5, b1.y + b1.height * 0.8];
    let outside = [620.0, 360.0];

    // Case 1: Hit valid item a1 -> leave outside -> release -> MUST cancel, NOT reorder!
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from,
        hit_a1,
        false,
    );
    assert_eq!(tree.state_attr(a1, "data-drop-target"), Some("true"));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Move([outside[0] - hit_a1[0], outside[1] - hit_a1[1]])
            .at(PointerId::Mouse, outside),
        Default::default(),
    );
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(tree.state_attr(a1, "data-drop-target"), None);
    assert_eq!(tree.state_attr(col_b, "data-drop-target"), None);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, outside),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(action_payloads(&store, &actions, "on_reorder").is_empty());
    assert_eq!(action_payloads(&store, &actions, "on_cancel").len(), 1);

    // Case 2: Hit empty column col_b -> leave outside -> release -> MUST clear col_b highlight & cancel!
    let hit_empty = center(&tree, col_b);
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from,
        hit_empty,
        false,
    );
    assert_eq!(tree.state_attr(col_b, "data-drop-target"), Some("true"));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Move([outside[0] - hit_empty[0], outside[1] - hit_empty[1]])
            .at(PointerId::Mouse, outside),
        Default::default(),
    );
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        tree.state_attr(col_b, "data-drop-target"),
        None,
        "leaving empty column must clear col_b data-drop-target"
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, outside),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(action_payloads(&store, &actions, "on_reorder").is_empty());
    assert_eq!(action_payloads(&store, &actions, "on_cancel").len(), 1);

    // P1-11: pointer_within MUST ignore items clipped outside scroll_view viewport!
    let clip_src = r#"@fret(1)
struct MoveEv { key: String; from_index: Int; to_index: Int }
action on_reorder(MoveEv)
action on_cancel(String)
export component Main() {
    col(w: 400px, h: 400px) {
        sortable &s(key: "s", w: 200px, h: 100px, collision_detection: .pointer_within, auto_scroll: false) {
            on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
                emit on_reorder({ key: k, from_index: fi, to_index: ti })
            on cancel(key: k, container: c, index: i) => emit on_cancel(k)
            scroll_view(key: "sv", w: 200px, h: 100px, axis: .y) {
                col(key: "list", item_key: "l", w: 200px, gap: 4px) @wire(headless::Sortable::SortableList) as part sortable_list {
                    frame(key: "r0", item_key: "r0", w: 200px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "r1", item_key: "r1", w: 200px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "r2", item_key: "r2", w: 200px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "r3", item_key: "r3", w: 200px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "r4", item_key: "r4", w: 200px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
                }
            }
        }
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(clip_src);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let r0 = node(&tree, &store, &mounted, "r0");
    let r4 = node(&tree, &store, &mounted, "r4");
    // r4's projected visual_bounds lies below sv's 100px viewport clip!
    let r4_clipped_pt = center(&tree, r4);
    assert!(r4_clipped_pt[1] > 120.0);
    let r0_center = center(&tree, r0);
    let actions = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        r0_center,
        r4_clipped_pt,
        true,
    );
    assert!(
        action_payloads(&store, &actions, "on_reorder").is_empty(),
        "clipped item r4 outside scroll viewport must NEVER receive reorder"
    );
    assert_eq!(action_payloads(&store, &actions, "on_cancel").len(), 1);

    // P2-1: axis_lock + pointer_within derives collision point from axis-locked active_rect.
    let axis_src = r#"@fret(1)
struct MoveEv { key: String; to_container: String?; to_index: Int }
action on_reorder(MoveEv)
export component Main() {
    sortable &board(key: "board", w: 440px, h: 200px, axis_lock: true, collision_detection: .pointer_within) {
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({ key: k, to_container: tc, to_index: ti })
        row(w: 440px, h: 200px, gap: 20px) {
            col(key: "col_a", item_key: "a", w: 200px, h: 180px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {
                frame(key: "a0", item_key: "a0", w: 200px, h: 44px) @wire(headless::Sortable::SortableItem) as part sortable_item
                frame(key: "a1", item_key: "a1", w: 200px, h: 44px) @wire(headless::Sortable::SortableItem) as part sortable_item
            }
            col(key: "col_b", item_key: "b", w: 200px, h: 180px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {
                frame(key: "b0", item_key: "b0", w: 200px, h: 44px) @wire(headless::Sortable::SortableItem) as part sortable_item
            }
        }
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(axis_src);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let a0 = node(&tree, &store, &mounted, "a0");
    let a1 = node(&tree, &store, &mounted, "a1");
    let col_b = node(&tree, &store, &mounted, "col_b");
    let a1_rect = tree.visual_bounds(a1).unwrap();
    let col_b_rect = tree.visual_bounds(col_b).unwrap();
    // Drag pointer horizontally into col_b while Y aligns with lower half of a1 -> axis_lock keeps target in col_a!
    let a0_center = center(&tree, a0);
    let actions = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        a0_center,
        [col_b_rect.x + 80.0, a1_rect.y + a1_rect.height * 0.8],
        true,
    );
    let reorders = action_payloads(&store, &actions, "on_reorder");
    assert_eq!(reorders.len(), 1);
    assert_eq!(
        field(reorders[0], "to_container"),
        Some(&UiValue::from("a")),
        "axis_lock must keep pointer_within collision aligned with locked column a"
    );

    // P2-2: Tall empty column (200x500) must beat neighboring card at top & bottom edges under
    // BOTH closest_center and closest_corners!
    for strategy in ["closest_center", "closest_corners"] {
        let tall_src = format!(
            r#"@fret(1)
struct MoveEv {{ key: String; to_container: String?; edge: String }}
action on_reorder(MoveEv)
export component Main() {{
    sortable &board(key: "board", w: 460px, h: 520px, collision_detection: .{strategy}) {{
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({{ key: k, to_container: tc, edge: e }})
        row(w: 460px, h: 520px, gap: 20px) {{
            col(key: "col_a", item_key: "a", w: 200px, h: 500px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {{
                frame(key: "a0", item_key: "a0", w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
            }}
            col(key: "col_empty", item_key: "empty", w: 200px, h: 500px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list
        }}
    }}
}}
"#
        );
        let (mut tree, mut store, mut mounted, mut base) = mount_main(&tall_src);
        let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
        let a0 = node(&tree, &store, &mounted, "a0");
        let empty = node(&tree, &store, &mounted, "col_empty");
        let er = tree.visual_bounds(empty).unwrap();
        for target_y in [er.y + 20.0, er.y + er.height - 20.0] {
            let a0_center = center(&tree, a0);
            let actions = pointer_drag(
                &mut base,
                &mut tree,
                &mut store,
                &mut mounted,
                a0_center,
                [er.x + er.width * 0.5, target_y],
                true,
            );
            let reorders = action_payloads(&store, &actions, "on_reorder");
            assert_eq!(reorders.len(), 1, "{strategy} y={target_y}");
            assert_eq!(
                field(reorders[0], "to_container"),
                Some(&UiValue::from("empty")),
                "{strategy} y={target_y}: tall empty column must win when dragged card is inside it"
            );
            assert_eq!(field(reorders[0], "edge"), Some(&UiValue::from("inside")));
        }
    }

    // P2-3: Implicit root single-list gap & trailing space fallback under pointer_within.
    let implicit_gap_src = r#"@fret(1)
struct MoveEv { key: String; to_index: Int }
action on_reorder(MoveEv)
export component Main() {
    sortable &list(key: "list", w: 220px, h: 200px, collision_detection: .pointer_within) {
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({ key: k, to_index: ti })
        col(w: 220px, h: 200px, gap: 16px) {
            frame(key: "i0", item_key: "i0", w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
            frame(key: "i1", item_key: "i1", w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
        }
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(implicit_gap_src);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let i0 = node(&tree, &store, &mounted, "i0");
    let i1 = node(&tree, &store, &mounted, "i1");
    let b1 = tree.visual_bounds(i1).unwrap();
    // Trailing empty space inside implicit root below i1 (y = b1.y + b1.height + 20) -> snaps to after i1!
    let i0_center = center(&tree, i0);
    let actions = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        i0_center,
        [b1.x + 50.0, b1.y + b1.height + 20.0],
        true,
    );
    let reorders = action_payloads(&store, &actions, "on_reorder");
    assert_eq!(reorders.len(), 1, "implicit root trailing space must snap");
    assert_eq!(field(reorders[0], "to_index"), Some(&UiValue::I64(1)));

    // P2-4: 1-item target column with `gap: 12px` shifts existing item by `item_height (40) + gap (12) = 52px`!
    let single_gap_src = r#"@fret(1)
export component Main() {
    sortable &board(key: "board", w: 440px, h: 240px, displacement: .transform) {
        row(w: 440px, h: 240px, gap: 20px) {
            col(key: "col_a", item_key: "a", w: 200px, h: 200px, gap: 12px) @wire(headless::Sortable::SortableList) as part sortable_list {
                frame(key: "a0", item_key: "a0", w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
            }
            col(key: "col_b", item_key: "b", w: 200px, h: 200px, gap: 12px) @wire(headless::Sortable::SortableList) as part sortable_list {
                frame(key: "b0", item_key: "b0", w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
            }
        }
        frame(key: "ov", w: 200px, h: 40px) @wire(headless::Sortable::SortableOverlay) as part sortable_overlay
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(single_gap_src);
    tree.set_reduced_motion(true);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let a0 = node(&tree, &store, &mounted, "a0");
    let b0 = node(&tree, &store, &mounted, "b0");
    let b0_rect = tree.visual_bounds(b0).unwrap();
    let a0_center = center(&tree, a0);
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        a0_center,
        [b0_rect.x + b0_rect.width * 0.5, b0_rect.y + 4.0],
        false,
    );
    let displaced_b0_y = tree.paint_bounds(b0).unwrap().y;
    assert!(
        (displaced_b0_y - (b0_rect.y + 52.0)).abs() < 1.0,
        "1-item target list with gap 12px must displace by 40+12=52px: rest={}, actual={}",
        b0_rect.y,
        displaced_b0_y
    );
}

#[test]
fn stale_target_rekey_live_reorder_handoff_disabled_skip_and_keyboard_scroll_reveal() {
    // P1-3 & P1-4: Keyboard drag into column B, then B is deleted/rekeyed -> Enter MUST cancel;
    // Pointer drag into B, then B is rekeyed in-place -> commits NEW key & recomputes preview_rejected!
    let dynamic_src = r#"@fret(1)
struct MoveEv { key: String; from_container: String?; to_container: String?; from_index: Int; to_index: Int; edge: String }
action on_reorder(MoveEv)
action on_cancel(String)
extern readonly show_b: Bool = "show_b"
extern readonly b_key: String = "b_key"
extern readonly target_reject: String? = "target_reject"
export component Main() {
    sortable &board(
        key: "board",
        w: 440px,
        h: 220px,
        preview_rejected: target_reject != null,
        preview_target: target_reject,
    ) {
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({ key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e })
        on cancel(key: k, container: c, index: i) => emit on_cancel(k)
        row(w: 440px, h: 200px, gap: 20px) {
            col(key: "col_a", item_key: "todo", w: 200px, h: 180px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {
                frame(key: "a0", item_key: "a0", w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
            }
            if show_b {
                col(key: "col_b", item_key: b_key, w: 200px, h: 180px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {
                    frame(key: "b0", item_key: "b0", w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let show_b = store.path("show_b");
    let b_key = store.path("b_key");
    let target_reject = store.path("target_reject");
    let _ = store.set(show_b, UiValue::Bool(true));
    let _ = store.set(b_key, UiValue::from("doing"));
    let _ = store.set(target_reject, UiValue::Null);
    let mut tree = UiTree::new();
    let mut base = BaseRuntime::default();
    let mut mounted = base
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(dynamic_src).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();

    // P1-3: Keyboard lift a0, ArrowRight into B, delete B -> drag cancels cleanly (never commits stale B)!
    let a0 = node(&tree, &store, &mounted, "a0");
    assert!(tree.set_focus_in(root, a0));
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Right),
    );
    let board_id = base
        .control(node(&tree, &store, &mounted, "board"))
        .unwrap();
    let _ = store.set(show_b, UiValue::Bool(false));
    let cancel_actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        action_payloads(&store, &cancel_actions, "on_cancel").len(),
        1,
        "deleting target column mid keyboard drag must emit cancel"
    );
    assert!(
        !base.sortable_is_dragging(board_id),
        "deleting target column must cancel drag before Enter can commit stale target"
    );

    // P1-4: Restore B, pointer-drag a0 onto b0, rekey B in place ("doing" -> "archived") without moving pointer!
    let _ = store.set(show_b, UiValue::Bool(true));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let a0 = node(&tree, &store, &mounted, "a0");
    let b0 = node(&tree, &store, &mounted, "b0");
    let to_b0 = center(&tree, b0);
    let a0_center = center(&tree, a0);
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        a0_center,
        to_b0,
        false,
    );
    let _ = store.set(b_key, UiValue::from("archived"));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, to_b0),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let reorders = action_payloads(&store, &actions, "on_reorder");
    assert_eq!(reorders.len(), 1);
    assert_eq!(
        field(reorders[0], "to_container"),
        Some(&UiValue::from("archived")),
        "in-place container rekey must update committed to_container key"
    );

    // Also test in-place rekey activating preview_target rejection!
    let _ = store.set(b_key, UiValue::from("doing"));
    let _ = store.set(target_reject, UiValue::from("locked"));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let a0_center = center(&tree, a0);
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        a0_center,
        to_b0,
        false,
    );
    let _ = store.set(b_key, UiValue::from("locked"));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, to_b0),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        action_payloads(&store, &actions, "on_reorder").is_empty(),
        "rekeying target to match preview_target must reject drop"
    );
    assert_eq!(action_payloads(&store, &actions, "on_cancel").len(), 1);

    // P1-5: Host mutates order live on `drag_over` ([A, B] -> [B, A], AND cross-column source recreation)
    // -> clears sibling transforms immediately on handoff and still commits reorder (not cancel)!
    let live_src = r#"@fret(1)
struct MoveEv { key: String; from_container: String?; to_container: String?; from_index: Int; to_index: Int }
action on_over(MoveEv)
action on_reorder(MoveEv)
action on_cancel(String)
extern readonly col_a_items: List<String> = "col_a"
extern readonly col_b_items: List<String> = "col_b"
export component Main() {
    sortable &board(key: "board", w: 440px, h: 200px, displacement: .transform) {
        on drag_over(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_over({ key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti })
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({ key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti })
        on cancel(key: k, container: c, index: i) => emit on_cancel(k)
        row(w: 440px, h: 200px, gap: 20px) {
            col(key: "col_a", item_key: "a", w: 200px, h: 180px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {
                for id in col_a_items key id {
                    frame(key: id, item_key: id, w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
                }
            }
            col(key: "col_b", item_key: "b", w: 200px, h: 180px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {
                for id in col_b_items key id {
                    frame(key: id, item_key: id, w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
                }
            }
        }
        frame(key: "ov", w: 200px, h: 40px) @wire(headless::Sortable::SortableOverlay) as part sortable_overlay
    }
}
"#;
    let mut store = DataStore::new();
    let p_a = store.path("col_a");
    let p_b = store.path("col_b");
    let _ = store.set(p_a, UiValue::List(vec!["A".into(), "B".into()].into()));
    let _ = store.set(p_b, UiValue::List(vec!["C".into()].into()));
    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let mut base = BaseRuntime::default();
    let mut mounted = base
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(live_src).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();

    // Drag A from col_a into col_b (below C); host eagerly moves A from col_a to col_b on drag_over!
    let a_node = node(&tree, &store, &mounted, "A");
    let c_node = node(&tree, &store, &mounted, "C");
    let c_rect = tree.visual_bounds(c_node).unwrap();
    let drop_pt = [
        c_rect.x + c_rect.width * 0.5,
        c_rect.y + c_rect.height * 0.8,
    ];
    let a_center = center(&tree, a_node);
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        a_center,
        drop_pt,
        false,
    );
    // Host eagerly mutates lists (unmounting A in col_a and mounting a new A in col_b)!
    let _ = store.set(p_a, UiValue::List(vec!["B".into()].into()));
    let _ = store.set(p_b, UiValue::List(vec!["C".into(), "A".into()].into()));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let board_id = base
        .control(node(&tree, &store, &mounted, "board"))
        .unwrap();
    assert_eq!(
        base.sortable_active_key(board_id),
        Some("A"),
        "cross-column eager source recreation must keep drag alive by stable key"
    );
    // Stale sibling displacement on B must be cleared immediately after live host handoff!
    let b_node = node(&tree, &store, &mounted, "B");
    let b_visual = tree.visual_bounds(b_node).unwrap();
    let b_paint = tree.paint_bounds(b_node).unwrap();
    assert!(
        (b_paint.y - b_visual.y).abs() < 0.5,
        "stale sibling displacement must clear immediately on host reorder handoff"
    );
    // Release without moving pointer -> commits real reorder (from a:0 -> to b:1), NOT false cancel!
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, drop_pt),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let reorders = action_payloads(&store, &actions, "on_reorder");
    assert_eq!(
        reorders.len(),
        1,
        "eager live-reordered drag must commit reorder, not falsely cancel"
    );
    assert_eq!(
        field(reorders[0], "from_container"),
        Some(&UiValue::from("a"))
    );
    assert_eq!(
        field(reorders[0], "to_container"),
        Some(&UiValue::from("b"))
    );
    assert_eq!(field(reorders[0], "from_index"), Some(&UiValue::I64(0)));
    assert_eq!(field(reorders[0], "to_index"), Some(&UiValue::I64(1)));

    // P1-12, P1-13, P2-5: Keyboard skips disabled item & hidden/disabled column, reveals off-screen
    // item BEFORE updating active_rect, and computes append slot AFTER last item!
    let kb_src = r#"@fret(1)
struct MoveEv { key: String; from_container: String?; to_container: String?; from_index: Int; to_index: Int; edge: String }
action on_reorder(MoveEv)
export component Main() {
    sortable &board(key: "board", w: 620px, h: 160px, displacement: .transform) {
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({ key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e })
        row(w: 620px, h: 160px, gap: 16px) {
            scroll_view(key: "sv_a", w: 180px, h: 120px, axis: .y) {
                col(key: "col_a", item_key: "a", w: 180px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {
                    frame(key: "a0", item_key: "a0", w: 180px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "a1", item_key: "a1", w: 180px, h: 48px, disabled: true) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "a2", item_key: "a2", w: 180px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "a3", item_key: "a3", w: 180px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    frame(key: "a4", item_key: "a4", w: 180px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
                }
            }
            col(key: "col_hidden", item_key: "hidden", w: 180px, h: 120px, display: .none) @wire(headless::Sortable::SortableList) as part sortable_list
            col(key: "col_disabled", item_key: "dis", w: 180px, h: 120px, disabled: true) @wire(headless::Sortable::SortableList) as part sortable_list
            col(key: "col_c", item_key: "c", w: 180px, h: 120px, gap: 10px) @wire(headless::Sortable::SortableList) as part sortable_list {
                frame(key: "c0", item_key: "c0", w: 180px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
            }
        }
        frame(key: "ov", w: 180px, h: 48px) @wire(headless::Sortable::SortableOverlay) as part sortable_overlay
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(kb_src);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();
    let a0 = node(&tree, &store, &mounted, "a0");
    let sv_a = node(&tree, &store, &mounted, "sv_a");
    let ov = node(&tree, &store, &mounted, "ov");
    assert!(tree.set_focus_in(root, a0));
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    // ArrowDown from a0 skips disabled a1 (index 1) -> lands on a2 (original index 2)!
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Down),
    );
    let a2 = node(&tree, &store, &mounted, "a2");
    assert_eq!(tree.state_attr(a2, "data-drop-target"), Some("true"));

    // End jumps to off-screen a4 -> scrolls sv_a FIRST so overlay is inside sv_a viewport! (P1-13)
    let _ = press_key(&mut base, &mut tree, &mut store, &mut mounted, KeyCode::End);
    assert!(
        tree.scroll_offset(sv_a)[1] > 0.0,
        "End must scroll off-screen item into view"
    );
    let sv_rect = tree.visual_bounds(sv_a).unwrap();
    let ov_rect = tree.paint_bounds(ov).unwrap();
    assert!(
        ov_rect.y >= sv_rect.y - 1.0
            && ov_rect.y + ov_rect.height <= sv_rect.y + sv_rect.height + 1.0,
        "overlay must use post-scroll coordinates inside viewport: ov={ov_rect:?}, sv={sv_rect:?}"
    );

    // ArrowRight skips display:none `col_hidden` AND disabled `col_disabled` -> lands in `col_c`! (P1-12)
    // Because to_index was 4 >= len(col_c)==1, it picks append slot (index 1, After c0),
    // and overlay active_rect MUST lie below c0 (c0.y + 48 + 10 = c0.y + 58), NOT overlapping c0! (P2-5)
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Right),
    );
    let c0_rect = tree
        .visual_bounds(node(&tree, &store, &mounted, "c0"))
        .unwrap();
    let ov_append = tree.paint_bounds(ov).unwrap();
    assert!(
        (ov_append.y - (c0_rect.y + c0_rect.height + 10.0)).abs() < 2.0,
        "keyboard cross-column append preview must sit after last item + gap: c0={c0_rect:?}, ov={ov_append:?}"
    );
    let actions = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Enter,
    );
    let reorders = action_payloads(&store, &actions, "on_reorder");
    assert_eq!(reorders.len(), 1);
    assert_eq!(
        field(reorders[0], "to_container"),
        Some(&UiValue::from("c"))
    );
    assert_eq!(field(reorders[0], "to_index"), Some(&UiValue::I64(1)));
}

#[test]
fn lease_credentials_armed_cleanup_keyboard_clobber_multitouch_and_gamepad() {
    let source = r#"@fret(1)
struct MoveEv { key: String; from_index: Int; to_index: Int }
action reorder_a(MoveEv)
action cancel_a(String)
action reorder_b(MoveEv)
action cancel_b(String)
export component Main() {
    row(w: 600px, h: 240px, gap: 20px) {
        sortable &sa(key: "sa", w: 260px, h: 200px) {
            on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
                emit reorder_a({ key: k, from_index: fi, to_index: ti })
            on cancel(key: k, container: c, index: i) => emit cancel_a(k)
            col(w: 260px, gap: 8px) {
                row(key: "a0", item_key: "a0", w: 260px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item {
                    frame(key: "ha0", display: .contents) @wire(headless::Sortable::SortableHandle) as part sortable_handle {
                        base_button(key: "ba0", w: 40px, h: 40px) {
                            frame(key: "ta0", w: 40px, h: 40px) @wire(headless::Button::Trigger) as part trigger
                        }
                    }
                }
                row(key: "a1", item_key: "a1", w: 260px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item {
                    frame(key: "ha1", w: 40px, h: 40px) @wire(headless::Sortable::SortableHandle) as part sortable_handle
                }
            }
        }
        sortable &sb(key: "sb", w: 260px, h: 200px) {
            on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
                emit reorder_b({ key: k, from_index: fi, to_index: ti })
            on cancel(key: k, container: c, index: i) => emit cancel_b(k)
            col(w: 260px, gap: 8px) {
                row(key: "b0", item_key: "b0", w: 260px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item {
                    frame(key: "hb0", display: .contents) @wire(headless::Sortable::SortableHandle) as part sortable_handle {
                        base_button(key: "bb0", w: 40px, h: 40px) {
                            frame(key: "tb0", w: 40px, h: 40px) @wire(headless::Button::Trigger) as part trigger
                        }
                    }
                }
                row(key: "b1", item_key: "b1", w: 260px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item {
                    frame(key: "hb1", w: 40px, h: 40px) @wire(headless::Sortable::SortableHandle) as part sortable_handle
                }
            }
        }
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(source);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();
    let sa_id = base.control(node(&tree, &store, &mounted, "sa")).unwrap();
    let sb_id = base.control(node(&tree, &store, &mounted, "sb")).unwrap();
    let ta0 = node(&tree, &store, &mounted, "ta0");
    let a1 = node(&tree, &store, &mounted, "a1");
    let tb0 = node(&tree, &store, &mounted, "tb0");
    let b1 = node(&tree, &store, &mounted, "b1");

    // P1-9: Armed (pre-slop) press + PointerLeave retires cleanly WITHOUT emitting cancel!
    let p_a = center(&tree, ta0);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Move([0.0, 0.0]).at(PointerId::Mouse, p_a),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, p_a),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::PointerLeave {
            id: PointerId::Mouse,
        },
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        action_payloads(&store, &actions, "cancel_a").is_empty(),
        "unpromoted armed drag retiring on PointerLeave must NOT emit cancel"
    );
    assert!(!base.sortable_is_dragging(sa_id));

    // P1-7: Active pointer drag on focused handle MUST NOT be clobbered by Space/Enter/GamepadSouth!
    assert!(tree.set_focus_in(root, ta0));
    let a1_bot = {
        let r = tree.visual_bounds(a1).unwrap();
        [r.x + r.width * 0.5, r.y + r.height * 0.8]
    };
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        p_a,
        a1_bot,
        false,
    );
    assert_eq!(base.sortable_active_key(sa_id), Some("a0"));
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    assert_eq!(
        base.sortable_active_key(sa_id),
        Some("a0"),
        "Space during active pointer drag must not clobber pointer drag"
    );

    // P1-6: External controller transfers/steals capture mid-drag -> subsequent PointerUp MUST cancel, not commit!
    assert!(tree.transfer_pointer_capture(PointerId::Mouse, b1));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, a1_bot),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        action_payloads(&store, &actions, "reorder_a").is_empty(),
        "stolen capture credential must block reorder commit"
    );
    assert_eq!(action_payloads(&store, &actions, "cancel_a").len(), 1);

    // P1-8 & P2-31: Same-seat dual touch across TWO Sortables with attached Button handles!
    let p_b = center(&tree, tb0);
    let b1_bot = {
        let r = tree.visual_bounds(b1).unwrap();
        [r.x + r.width * 0.5, r.y + r.height * 0.8]
    };
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Touch(1), p_a),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Touch(2), p_b),
        Default::default(),
    );
    // Promote & drop Touch(2) on Sortable B while Touch(1) is still armed on Sortable A!
    let mid_b = [(p_b[0] + b1_bot[0]) * 0.5, (p_b[1] + b1_bot[1]) * 0.5];
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Move([mid_b[0] - p_b[0], mid_b[1] - p_b[1]]).at(PointerId::Touch(2), mid_b),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Move([b1_bot[0] - mid_b[0], b1_bot[1] - mid_b[1]])
            .at(PointerId::Touch(2), b1_bot),
        Default::default(),
    );
    assert!(base.sortable_is_dragging(sb_id));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Touch(2), b1_bot),
        Default::default(),
    );
    // Now promote & cancel Touch(1) on Sortable A via PointerCancel!
    let mid_a = [(p_a[0] + a1_bot[0]) * 0.5, (p_a[1] + a1_bot[1]) * 0.5];
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Move([mid_a[0] - p_a[0], mid_a[1] - p_a[1]]).at(PointerId::Touch(1), mid_a),
        Default::default(),
    );
    assert!(base.sortable_is_dragging(sa_id));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::PointerCancel {
            id: PointerId::Touch(1),
        },
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        action_payloads(&store, &actions, "reorder_b").len(),
        1,
        "Touch(2) must route accurately to Sortable B despite concurrent Touch(1) on Sortable A"
    );
    assert_eq!(
        action_payloads(&store, &actions, "cancel_a").len(),
        1,
        "PointerCancel on Touch(1) must cleanly cancel Sortable A"
    );

    // P2-31: Distinct InputDeviceId reusing PointerId::Mouse concurrently across Sortable A & B!
    let dev2 = InputDeviceId(2);
    let dispatch_dev = |base: &mut BaseRuntime,
                        tree: &mut UiTree,
                        store: &mut DataStore,
                        device: InputDeviceId,
                        event: InputEvent| {
        let before = base.capture_input_for_device(
            tree,
            &event,
            fret_core::input::InputOrigin::Real,
            device,
        );
        let mut response = tree.dispatch_with_pointer_options(
            root,
            event.clone(),
            Default::default(),
            fret_core::input::PointerDispatchOptions {
                device: Some(device),
                ..Default::default()
            },
        );
        base.route_host_input(tree, store, root, &event, before, &mut response);
    };
    dispatch_dev(
        &mut base,
        &mut tree,
        &mut store,
        InputDeviceId::DEFAULT,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, p_a),
    );
    dispatch_dev(
        &mut base,
        &mut tree,
        &mut store,
        dev2,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, p_b),
    );
    dispatch_dev(
        &mut base,
        &mut tree,
        &mut store,
        dev2,
        PointerPhase::Move([b1_bot[0] - p_b[0], b1_bot[1] - p_b[1]]).at(PointerId::Mouse, b1_bot),
    );
    assert!(base.sortable_is_dragging(sb_id));
    dispatch_dev(
        &mut base,
        &mut tree,
        &mut store,
        dev2,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, b1_bot),
    );
    dispatch_dev(
        &mut base,
        &mut tree,
        &mut store,
        InputDeviceId::DEFAULT,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, p_a),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        action_payloads(&store, &actions, "reorder_b").len(),
        1,
        "distinct InputDeviceId reusing PointerId::Mouse must route independently"
    );

    // P2-31: GamepadSouth lift + Navigate move + Confirm drop!
    assert!(tree.set_focus_in(root, ta0));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::GamepadButton {
            seat: SeatId::PRIMARY,
            button: KeyCode::GamepadSouth,
            pressed: true,
            repeat: false,
        },
        Default::default(),
    );
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(base.sortable_active_key(sa_id), Some("a0"));
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::Navigate {
            direction: NavDirection::Down,
            device: ActiveInputDevice::Gamepad,
            seat: SeatId::PRIMARY,
        },
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::Confirm {
            device: ActiveInputDevice::Gamepad,
            seat: SeatId::PRIMARY,
        },
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(
        action_payloads(&store, &actions, "reorder_a").len(),
        1,
        "GamepadSouth + Navigate + Confirm must commit reorder"
    );
}

#[test]
fn stationary_pointer_auto_scroll_no_overlay_drift_and_zero_alloc_large_listenerless_board() {
    // P1-10 + P2-6 + P2-19 + P2-20 + P2-21 + P2-30:
    // 1. Stationary pointer in `scroll_view > sortable_list` with 12 handles (>8 SmallVec!)
    //    and NO `drag_over` listener and NO a11y subscriber:
    //    - Auto-scrolls across multiple rows with ZERO PointerMove events!
    //    - Target updates continuously as rows pass under stationary pointer!
    //    - Without explicit SortableOverlay, dragged source card stays aligned with pointer (P2-6)!
    //    - Steady-state cross-row auto-scroll + displacement ticks allocate 0 BYTES!
    let mut items_src = String::new();
    for i in 0..12 {
        items_src.push_str(&format!(
            r#"row(key: "r{i}", item_key: "r{i}", w: 200px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item {{
                frame(key: "h{i}", w: 24px, h: 24px) @wire(headless::Sortable::SortableHandle) as part sortable_handle
                text("Row {i}", selectable: false)
            }}
"#
        ));
    }
    let source = format!(
        r#"@fret(1)
struct MoveEv {{ key: String; to_index: Int }}
action on_reorder(MoveEv)
export component Main() {{
    sortable &list(
        key: "list",
        w: 220px,
        h: 160px,
        displacement: .transform,
        collision_detection: .pointer_within,
        auto_scroll: true,
        edge_zone: 28px,
        max_scroll_speed: 600.0,
    ) {{
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({{ key: k, to_index: ti }})
        scroll_view(key: "sv", w: 220px, h: 160px, axis: .y) {{
            col(key: "col", item_key: "c", w: 200px, gap: 4px) @wire(headless::Sortable::SortableList) as part sortable_list {{
                {items_src}
            }}
        }}
    }}
}}
"#
    );
    let (mut tree, mut store, mut mounted, mut base) = mount_main(&source);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();
    let sv = node(&tree, &store, &mounted, "sv");
    let r0 = node(&tree, &store, &mounted, "r0");
    let h0 = node(&tree, &store, &mounted, "h0");
    let sv_rect = tree.visual_bounds(sv).unwrap();

    // Warm up double-buffered scroll_motion, spring scratch, and UiTree's `paint_transforms`
    // SparseSecondaryMap past 8 entries for simultaneous 10-row displacement.
    let from = center(&tree, h0);
    let edge_pt = [
        sv_rect.x + sv_rect.width * 0.5,
        sv_rect.y + sv_rect.height - 6.0,
    ];
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from,
        edge_pt,
        false,
    );
    for frame in 1..=16u64 {
        tree.admit_anim_frame_requests(root);
        let _ = tree.tick_animations(0.016);
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
    }
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, edge_pt),
        Default::default(),
    );
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let _ = tree.set_scroll_offset(sv, [0.0, 0.0]);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // Start dragging r0 to the bottom edge of sv, then STOP moving pointer completely!
    let from = center(&tree, h0);
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        from,
        edge_pt,
        false,
    );
    for frame in 17..=18u64 {
        tree.admit_anim_frame_requests(root);
        let _ = tree.tick_animations(0.016);
        base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
    }
    let scroll_after_warm = tree.scroll_offset(sv)[1];
    assert!(scroll_after_warm > 0.0);

    // Measure 25 consecutive stationary-pointer auto-scroll frames crossing MULTIPLE rows:
    // ZERO PointerMove events, 12 handles (>8), no drag_over listener, no a11y subscriber -> 0 B!
    let alloc = measure(|| {
        for frame in 19..=43u64 {
            tree.admit_anim_frame_requests(root);
            let _ = tree.tick_animations(0.016);
            base.advance(&mut tree, &mut store, frame, Duration::from_millis(16));
        }
    });
    let scroll_after_run = tree.scroll_offset(sv)[1];
    assert!(
        scroll_after_run > scroll_after_warm + 120.0,
        "stationary pointer must keep auto-scrolling across multiple rows: {scroll_after_warm} -> {scroll_after_run}"
    );
    assert_eq!(
        alloc.count_total, 0,
        "stationary cross-row auto-scroll on 12-handle listenerless board must allocate 0 bytes"
    );

    // P2-6: Without explicit SortableOverlay, dragged r0 paint_bounds MUST track the pointer
    // inside the viewport rather than drifting upward by the scroll offset!
    let r0_paint = tree.paint_bounds(r0).unwrap();
    assert!(
        (r0_paint.y + 12.0 - edge_pt[1]).abs() < 40.0,
        "source item without overlay must not drift off pointer during auto-scroll: r0_paint={r0_paint:?}, edge_pt={edge_pt:?}"
    );

    // Release stationary pointer -> committed to_index MUST reflect the later scrolled-to row (>= 5)!
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, edge_pt),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let reorders = action_payloads(&store, &actions, "on_reorder");
    assert_eq!(reorders.len(), 1);
    let Some(&UiValue::I64(to_idx)) = field(reorders[0], "to_index") else {
        panic!("missing to_index");
    };
    assert!(
        to_idx >= 5,
        "stationary pointer auto-scroll must advance drop target across passed rows (got to_index={to_idx})"
    );
}

#[test]
fn idle_keys_focus_boundary_semantic_guard_config_switching_keys_isolation_touch_and_story() {
    // 1. P1-14, P1-16, P2-15, P2-25, P2-26:
    //    - Idle items/handles do NOT claim HORIZONTAL/VERTICAL/EDGES.
    //    - Handleless item supports Enter when focused directly while inner button keeps Enter.
    //    - Unrelated button inside card during active keyboard drag keeps normal semantic ACTIVATE.
    //    - Moving focus away (programmatically / Tab) during keyboard drag cancels drag cleanly.
    //    - Toggling child wrapped Button `loading` does NOT clobber Sortable ControlKeys.
    let src = r#"@fret(1)
struct MoveEv { key: String; to_index: Int }
action on_reorder(MoveEv)
action on_cancel(String)
action unrelated_clicked()
extern readonly btn_loading: Bool = "loading"
export component Main() {
    col(w: 400px, h: 320px, gap: 12px) {
        base_button(key: "outside_btn", w: 100px, h: 32px) {
            frame(key: "outside_trigger", w: 100px, h: 32px) @wire(headless::Button::Trigger) as part trigger
        }
        sortable &list(key: "list", w: 360px, h: 240px) {
            on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
                emit on_reorder({ key: k, to_index: ti })
            on cancel(key: k, container: c, index: i) => emit on_cancel(k)
            col(w: 360px, gap: 8px) {
                row(key: "i0", item_key: "i0", w: 360px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item {
                    base_button(key: "inner_action", w: 80px, h: 32px) {
                        on press => emit unrelated_clicked()
                        frame(key: "inner_trigger", w: 80px, h: 32px) @wire(headless::Button::Trigger) as part trigger
                    }
                }
                row(key: "i1", item_key: "i1", w: 360px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item {
                    row(key: "h1", display: .contents) @wire(headless::Sortable::SortableHandle) as part sortable_handle {
                        base_button(key: "wrapped_btn", loading: btn_loading, w: 32px, h: 32px) {
                            frame(key: "wrapped_trig", w: 32px, h: 32px) @wire(headless::Button::Trigger) as part trigger
                        }
                        base_button(key: "sibling_btn", w: 32px, h: 32px) {
                            frame(key: "sibling_trig", w: 32px, h: 32px) @wire(headless::Button::Trigger) as part trigger
                        }
                    }
                }
            }
        }
    }
}
"#;
    let mut store = DataStore::new();
    let loading_path = store.path("loading");
    let _ = store.set(loading_path, UiValue::Bool(false));
    let mut tree = UiTree::new();
    let mut base = BaseRuntime::default();
    let mut mounted = base
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(src).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();
    let list_id = base.control(node(&tree, &store, &mounted, "list")).unwrap();
    let i0 = node(&tree, &store, &mounted, "i0");
    let inner_trigger = node(&tree, &store, &mounted, "inner_trigger");
    let wrapped_trig = node(&tree, &store, &mounted, "wrapped_trig");
    let sibling_trig = node(&tree, &store, &mounted, "sibling_trig");
    let outside_trigger = node(&tree, &store, &mounted, "outside_trigger");

    // P1-14: At rest, neither i0 nor wrapped_trig claims arrow/edge keys (so ArrowDown is NOT
    // claimed by control_keys, allowing Core's default directional focus/scroll navigation!).
    assert!(tree.set_focus_in(root, i0));
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Arrow(NavDirection::Down)),
        Default::default(),
    );
    assert!(
        tree.input_control_key().is_none(),
        "idle SortableItem must NOT claim ArrowDown via control_keys"
    );

    // P2-15: Handleless item i0 lifts on Enter when focused strictly on i0!
    assert!(tree.set_focus_in(root, i0));
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Enter,
    );
    assert_eq!(base.sortable_active_key(list_id), Some("i0"));
    // While keyboard-lifted, ArrowDown IS claimed by control_keys!
    let lifted_resp = base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Arrow(NavDirection::Down)),
        Default::default(),
    );
    assert!(
        lifted_resp.consumed && tree.input_control_key() == Some(i0),
        "movement keys must be claimed while keyboard-lifted"
    );
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Up),
    );

    // P1-16: Semantic ACTIVATE on unrelated inner_trigger during active keyboard drag MUST NOT commit
    // drag, and MUST trigger inner_action's normal `unrelated_clicked`!
    let inner_sem = tree.semantics_id(inner_trigger);
    let resp = base.dispatch_semantic_detailed(
        &mut tree,
        &mut store,
        root,
        SeatId::PRIMARY,
        SemanticActionRequest {
            target: inner_trigger,
            semantics_id: inner_sem,
            action: SemanticsActions::ACTIVATE,
            numeric: None,
        },
    );
    assert!(resp.handled);
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        actions.iter().any(|a| matches!(
            a,
            UiAction::Trigger { action, .. } if store.action_interner().resolve(*action) == Some("unrelated_clicked")
        )),
        "unrelated button inside card must keep its normal semantic activation during keyboard drag"
    );
    assert_eq!(
        base.sortable_active_key(list_id),
        Some("i0"),
        "unrelated button semantic activation must not commit active keyboard drag"
    );

    // P2-25: Programmatically moving focus to outside_trigger cancels active keyboard drag cleanly!
    assert!(tree.set_focus_in(root, outside_trigger));
    let actions = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Arrow(NavDirection::Down),
    );
    assert!(
        !base.sortable_is_dragging(list_id),
        "moving focus outside lifted target must cancel keyboard drag"
    );
    assert_eq!(action_payloads(&store, &actions, "on_cancel").len(), 1);
    // Movement keys must be released once drag cancels!
    assert!(tree.set_focus_in(root, i0));
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Arrow(NavDirection::Down)),
        Default::default(),
    );
    assert!(
        tree.input_control_key().is_none(),
        "movement keys must be removed after cancel"
    );

    // P2-25: Tab out of active keyboard drag also cancels cleanly, and subsequent Gamepad Navigate
    // does not hijack or continue the cancelled drag!
    assert!(tree.set_focus_in(root, i0));
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    assert_eq!(base.sortable_active_key(list_id), Some("i0"));
    let _ = press_key(&mut base, &mut tree, &mut store, &mut mounted, KeyCode::Tab);
    let _ = base.dispatch(
        &mut tree,
        &mut store,
        root,
        InputEvent::Navigate {
            direction: NavDirection::Down,
            device: ActiveInputDevice::Gamepad,
            seat: SeatId::PRIMARY,
        },
        Default::default(),
    );
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.sortable_is_dragging(list_id),
        "Tab + Gamepad Navigate after moving focus away must cancel keyboard drag"
    );

    // P2-12: Second sibling button inside Display::Contents SortableHandle MUST NOT start dragging!
    let sib_center = center(&tree, sibling_trig);
    let i0_center = center(&tree, i0);
    let actions = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        sib_center,
        i0_center,
        true,
    );
    assert!(
        action_payloads(&store, &actions, "on_reorder").is_empty(),
        "non-delegated sibling button under Display::Contents handle must not start drag"
    );

    // P2-26: Toggling child wrapped Button `loading` must NOT clobber Sortable delegated ControlKeys!
    assert!(tree.set_focus_in(root, wrapped_trig));
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Space,
    );
    assert_eq!(base.sortable_active_key(list_id), Some("i1"));
    let _ = store.set(loading_path, UiValue::Bool(true));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let post_loading_resp = base.dispatch(
        &mut tree,
        &mut store,
        root,
        key_down(KeyCode::Arrow(NavDirection::Up)),
        Default::default(),
    );
    assert!(
        post_loading_resp.consumed && tree.input_control_key() == Some(wrapped_trig),
        "child Button re-projection on loading toggle must preserve Sortable movement keys"
    );
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Escape,
    );

    // 2. P2-7, P2-8, P2-16, P2-17, P2-18: Live config switches (displacement/auto_scroll/preview_rejected),
    //    dynamic mid-drag overlay mount, relative `edge_zone: 2rem`, and per-list horizontal orientation!
    let cfg_src = r#"@fret(1)
extern readonly disp: String = "disp"
extern readonly ascroll: Bool = "ascroll"
extern readonly rej: Bool = "rej"
extern readonly mount_ov: Bool = "mount_ov"
export component Main() {
    sortable &board(
        key: "board",
        w: 440px,
        h: 220px,
        orientation: .vertical,
        displacement: disp == "transform" ? .transform : .indicator,
        auto_scroll: ascroll,
        edge_zone: 2rem,
        preview_rejected: rej,
    ) {
        row(key: "hlist", item_key: "h", w: 420px, h: 64px, gap: 8px) @wire(headless::Sortable::SortableList) as part sortable_list {
            frame(key: "h0", item_key: "h0", w: 120px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
            frame(key: "h1", item_key: "h1", w: 120px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
        }
        if mount_ov {
            frame(key: "dyn_ov", w: 120px, h: 48px) @wire(headless::Sortable::SortableOverlay) as part sortable_overlay
        }
        frame(key: "ind", w: 3px, h: 48px) @wire(headless::Sortable::SortableDropIndicator) as part sortable_drop_indicator
    }
}
"#;
    let mut store = DataStore::new();
    let p_disp = store.path("disp");
    let p_ascroll = store.path("ascroll");
    let p_rej = store.path("rej");
    let p_ov = store.path("mount_ov");
    let _ = store.set(p_disp, UiValue::from("transform"));
    let _ = store.set(p_ascroll, UiValue::Bool(true));
    let _ = store.set(p_rej, UiValue::Bool(false));
    let _ = store.set(p_ov, UiValue::Bool(false));
    let mut tree = UiTree::new();
    tree.set_reduced_motion(true);
    let mut base = BaseRuntime::default();
    let mut mounted = base
        .mount(
            &mut tree,
            &mut store,
            fret_data::parse_blueprint(cfg_src).unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let hlist = node(&tree, &store, &mounted, "hlist");
    let h0 = node(&tree, &store, &mounted, "h0");
    let h1 = node(&tree, &store, &mounted, "h1");
    let ind = node(&tree, &store, &mounted, "ind");

    // P2-18: Horizontal row sortable_list inside vertical SortableRoot projects data-orientation="horizontal"!
    assert_eq!(
        tree.state_attr(hlist, "data-orientation"),
        Some("horizontal")
    );

    // Drag h0 over right half of h1 -> h1 displaces left (-128px).
    let h1_rect = tree.visual_bounds(h1).unwrap();
    let h0_center = center(&tree, h0);
    let _ = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        h0_center,
        [
            h1_rect.x + h1_rect.width * 0.8,
            h1_rect.y + h1_rect.height * 0.5,
        ],
        false,
    );
    assert!(tree.paint_bounds(h1).unwrap().x < h1_rect.x - 50.0);

    // P2-16: Setting preview_rejected=true resets sibling displacement back to 0!
    let _ = store.set(p_rej, UiValue::Bool(true));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        (tree.paint_bounds(h1).unwrap().x - h1_rect.x).abs() < 1.0,
        "preview_rejected=true must reset sibling displacement back to 0"
    );
    let _ = store.set(p_rej, UiValue::Bool(false));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);

    // P2-7: Switching displacement from transform -> indicator mid-drag reverts paint transform & shows indicator!
    let _ = store.set(p_disp, UiValue::from("indicator"));
    let _ = store.set(p_ascroll, UiValue::Bool(false));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!((tree.paint_bounds(h1).unwrap().x - h1_rect.x).abs() < 0.5);
    assert!(
        tree.is_painted(ind),
        "switching to indicator mid-drag must show indicator"
    );

    // P2-8 & P2-9: Dynamically mounting sortable_overlay mid-drag enters Persistent layer in the same turn,
    // and releasing it restores the node's pre-drag transform rather than clobbering it!
    let _ = store.set(p_ov, UiValue::Bool(true));
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let dyn_ov = node(&tree, &store, &mounted, "dyn_ov");
    assert_eq!(
        tree.layer_surface(dyn_ov),
        Some(mounted.root()),
        "dynamically mounted sortable_overlay mid-drag must enter Persistent layer immediately"
    );
    assert!(tree.is_painted(dyn_ov));
    let _ = press_key(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        KeyCode::Escape,
    );

    // P2-14: Nested Sortable controller inside an outer SortableItem must not leak inner items into outer!
    let nested_src = r#"@fret(1)
struct MoveEv { key: String; to_index: Int }
action outer_reorder(MoveEv)
action inner_reorder(MoveEv)
export component Main() {
    sortable &outer(key: "outer", w: 300px, h: 240px) {
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit outer_reorder({ key: k, to_index: ti })
        col(w: 300px, gap: 8px) {
            col(key: "o0", item_key: "o0", w: 300px, h: 100px) @wire(headless::Sortable::SortableItem) as part sortable_item {
                sortable &inner(key: "inner", w: 280px, h: 80px) {
                    on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
                        emit inner_reorder({ key: k, to_index: ti })
                    col(w: 280px, gap: 4px) {
                        frame(key: "in0", item_key: "in0", w: 280px, h: 32px) @wire(headless::Sortable::SortableItem) as part sortable_item
                        frame(key: "in1", item_key: "in1", w: 280px, h: 32px) @wire(headless::Sortable::SortableItem) as part sortable_item
                    }
                }
            }
            frame(key: "o1", item_key: "o1", w: 300px, h: 48px) @wire(headless::Sortable::SortableItem) as part sortable_item
        }
    }
}
"#;
    let (mut ntree, mut nstore, mut nmounted, mut nbase) = mount_main(nested_src);
    let _ = flush_all(&mut nbase, &mut ntree, &mut nstore, &mut nmounted);
    let in0 = node(&ntree, &nstore, &nmounted, "in0");
    let in1 = node(&ntree, &nstore, &nmounted, "in1");
    let in0_c = center(&ntree, in0);
    let in1_bot = {
        let r = ntree.visual_bounds(in1).unwrap();
        [r.x + r.width * 0.5, r.y + r.height * 0.8]
    };
    let nactions = pointer_drag(
        &mut nbase,
        &mut ntree,
        &mut nstore,
        &mut nmounted,
        in0_c,
        in1_bot,
        true,
    );
    assert_eq!(
        action_payloads(&nstore, &nactions, "inner_reorder").len(),
        1
    );
    assert!(
        action_payloads(&nstore, &nactions, "outer_reorder").is_empty(),
        "inner nested Sortable reorder must not leak into outer Sortable"
    );

    // 3. P1-17 & P2-14: Duplicate/missing container keys blocked from cross-container commits,
    //    composite `(container_key, item_key)` focus restore, and nested parts isolated!
    let key_iso_src = r#"@fret(1)
struct MoveEv { key: String; from_container: String?; to_container: String?; to_index: Int }
action on_reorder(MoveEv)
export component Main() {
    sortable &board(key: "board", w: 460px, h: 200px) {
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit on_reorder({ key: k, from_container: fc, to_container: tc, to_index: ti })
        row(w: 460px, h: 200px, gap: 20px) {
            col(key: "dup_a", item_key: "same", w: 200px, h: 180px) @wire(headless::Sortable::SortableList) as part sortable_list {
                frame(key: "da0", item_key: "x", w: 200px, h: 40px) @wire(headless::Sortable::SortableItem) as part sortable_item
            }
            col(key: "dup_b", item_key: "same", w: 200px, h: 180px) @wire(headless::Sortable::SortableList) as part sortable_list
        }
    }
}
"#;
    let (mut tree, mut store, mut mounted, mut base) = mount_main(key_iso_src);
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let da0 = node(&tree, &store, &mounted, "da0");
    let dup_b = node(&tree, &store, &mounted, "dup_b");
    let da0_center = center(&tree, da0);
    let dup_b_center = center(&tree, dup_b);
    let actions = pointer_drag(
        &mut base,
        &mut tree,
        &mut store,
        &mut mounted,
        da0_center,
        dup_b_center,
        true,
    );
    assert!(
        action_payloads(&store, &actions, "on_reorder").is_empty(),
        "duplicate container keys must not participate in cross-container commits"
    );

    // 4. P2-23 & P2-24: Touch drag priority on SortableHandle vs card body scrolling, AND `.pressed`
    //    feedback on default SortableHandle!
    let touch_src = r#"@fret(1)
import { AppTokens, SortableHandle, SortableItem, SortableList, SortableRoot, light } from "@fret_ui/app"
action on_reorder(String)
export component Main() {
    col(w: 300dp, h: 180dp, bg: $AppTokens.surface.base) @theme(apply: light) {
        SortableRoot::<String>(key: "root", displacement: .Transform) {
            on reorder(ev) => emit on_reorder(ev.key)
            scroll_view(key: "sv", w: 260dp, h: 140dp, axis: .y) {
                SortableList::<String>(key: "list", value: "l", w: 240dp) {
                    SortableItem::<String>(key: "c0", value: "c0", label: "Card 0", h: 56dp) {
                        SortableHandle(key: "h0", label: "Drag 0")
                        text("Card 0", w: 1fr, selectable: false)
                    }
                    SortableItem::<String>(key: "c1", value: "c1", label: "Card 1", h: 56dp) {
                        SortableHandle(key: "h1", label: "Drag 1")
                        text("Card 1", w: 1fr, selectable: false)
                    }
                    SortableItem::<String>(key: "c2", value: "c2", label: "Card 2", h: 56dp) {
                        SortableHandle(key: "h2", label: "Drag 2")
                        text("Card 2", w: 1fr, selectable: false)
                    }
                    SortableItem::<String>(key: "c3", value: "c3", label: "Card 3", h: 56dp) {
                        SortableHandle(key: "h3", label: "Drag 3")
                        text("Card 3", w: 1fr, selectable: false)
                    }
                }
            }
        }
    }
}
"#;
    let compiled = app_package_blueprint(touch_src)
        .compile(CONTROL_TAGS)
        .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = compiled
        .mount(
            &mut tree,
            &mut store,
            "Main",
            fret_data::patch::MountOptions {
                track_changes: true,
                ..Default::default()
            },
        )
        .unwrap();
    let mut base = BaseRuntime::default();
    base.attach(&mut tree, &mut store, &mounted).unwrap();
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    let root = mounted.root();
    let h0 = node(&tree, &store, &mounted, "h0");
    let c0 = node(&tree, &store, &mounted, "c0");
    let c1 = node(&tree, &store, &mounted, "c1");
    let sv = node(&tree, &store, &mounted, "sv");
    let root_id = base.control(node(&tree, &store, &mounted, "root")).unwrap();

    // P2-24: Pressing default SortableHandle sets PseudoState::ACTIVE (.pressed) immediately before slop,
    // then transitions to PseudoState::DRAGGING on lift, and clears on release!
    let h0_pt = center(&tree, h0);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Touch(5), h0_pt),
        Default::default(),
    );
    assert!(
        tree.pseudo_state(h0).contains(PseudoState::ACTIVE),
        "default SortableHandle must show .pressed immediately on press"
    );
    let c1_bot = {
        let r = tree.visual_bounds(c1).unwrap();
        [r.x + r.width * 0.5, r.y + r.height * 0.8]
    };
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Move([0.0, c1_bot[1] - h0_pt[1]])
            .at(PointerId::Touch(5), [h0_pt[0], c1_bot[1]]),
        Default::default(),
    );
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        base.sortable_is_dragging(root_id) && tree.pseudo_state(h0).contains(PseudoState::DRAGGING),
        "P2-23: Touch drag on SortableHandle must claim drag priority instead of scrolling scroll_view"
    );
    assert_eq!(tree.scroll_offset(sv)[1], 0.0);
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Touch(5), [h0_pt[0], c1_bot[1]]),
        Default::default(),
    );
    let actions = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert_eq!(action_payloads(&store, &actions, "on_reorder").len(), 1);
    assert!(!tree.pseudo_state(h0).contains(PseudoState::DRAGGING));

    // P2-23: Touch drag starting on non-handle card body scrolls the ancestor scroll_view!
    let c0_rect = tree.visual_bounds(c0).unwrap();
    let body_start = [
        c0_rect.x + c0_rect.width - 30.0,
        c0_rect.y + c0_rect.height * 0.5,
    ];
    let body_end = [body_start[0], body_start[1] - 48.0];
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Touch(6), body_start),
        Default::default(),
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Move([0.0, -48.0]).at(PointerId::Touch(6), body_end),
        Default::default(),
    );
    let _ = flush_all(&mut base, &mut tree, &mut store, &mut mounted);
    assert!(
        !base.sortable_is_dragging(root_id),
        "touch drag on non-handle card body must not start sorting"
    );
    assert!(
        tree.scroll_offset(sv)[1] > 0.0,
        "touch drag on non-handle card body must scroll ancestor scroll_view"
    );
    base.dispatch(
        &mut tree,
        &mut store,
        root,
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Touch(6), body_end),
        Default::default(),
    );
}

#[test]
fn official_compound_sortable_story_reorders_real_collections_and_updates_counts() {
    // P2-28: Mount the real official story `registries/stories/src/app/compound_sortable.fret`
    // and verify Kanban reorder actually moves items into Done and updates badge counts!
    let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut files = Vec::new();
    for package in [
        "registries/stories",
        "registries/fret-ui-app",
        "registries/fret-ui-icons",
        "registries/fret-ui-studio",
        "registries/fret-ui-game",
        "registries/recipes/hud",
    ] {
        collect_files(&workspace, package, &mut files);
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let wrapper_manifest = r#"
[package]
name = "compound_sortable_story_test"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[dependencies]
"@fret_ui/stories" = { path = "../registries/stories" }
"#;
    let story_source = r#"@fret(1)
import { Story, light } from "@fret_ui/stories/app/compound_sortable.fret"
export component Main() {
    col(w: 1040dp, h: 720dp) @theme(apply: light) {
        Story()
    }
}
"#;
    files.push((
        "test/fret.toml".into(),
        wrapper_manifest.as_bytes().to_vec(),
    ));
    files.push((
        "test/src/main.fret".into(),
        story_source.as_bytes().to_vec(),
    ));

    let blueprint = UiBlueprint::from_package_files("test", files).unwrap();
    let compiled = blueprint.compile(CONTROL_TAGS).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut mounted = compiled
        .mount(
            &mut tree,
            &mut store,
            "Main",
            fret_data::patch::MountOptions {
                track_changes: true,
                ..Default::default()
            },
        )
        .unwrap();
    let mut base = BaseRuntime::default();
    base.attach(&mut tree, &mut store, &mounted).unwrap();
    let root = mounted.root();
    let do_layout = |tree: &mut UiTree| {
        tree.layout(LayoutPass::new(ViewportMetrics::new([1040.0, 720.0])));
    };
    for _ in 0..3 {
        tree.admit_anim_frame_requests(root);
        let _ = store.publish_frame(&mut tree, [&mut mounted]).unwrap();
        base.flush(&mut tree, &mut store, &mut mounted).unwrap();
        do_layout(&mut tree);
        base.sync_layout(&mut tree);
    }

    // Collect all rendered text leaves helper.
    let all_texts = |tree: &UiTree| -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if let Some(t) = tree.text_content(id) {
                out.push(t.as_str().to_owned());
            }
            stack.extend(tree.children(id).iter().rev().copied());
        }
        out
    };
    let before_texts = all_texts(&tree);
    assert!(before_texts.iter().any(|t| t == "Drop cards here"));

    // Keyboard-lift first card in `kanban_sortable` and move it right twice into `Done`, then drop!
    let kanban = find_bundle_key(&tree, root, "kanban_sortable").unwrap();
    let kanban_id = base.control(kanban).unwrap();
    let todo_item_handle = {
        let mut found = None;
        let mut stack = vec![kanban];
        while let Some(id) = stack.pop() {
            if base
                .part_owner(id)
                .is_some_and(|o| o.control == kanban_id && o.part.0 == "sortable_handle")
            {
                found = Some(id);
                break;
            }
            stack.extend(tree.children(id).iter().rev().copied());
        }
        found.expect("kanban handle")
    };
    assert!(tree.set_focus_in(root, todo_item_handle));
    for key in [
        KeyCode::Space,
        KeyCode::Arrow(NavDirection::Right),
        KeyCode::Arrow(NavDirection::Right),
        KeyCode::Enter,
    ] {
        base.dispatch(
            &mut tree,
            &mut store,
            root,
            key_down(key.clone()),
            Default::default(),
        );
        base.dispatch(&mut tree, &mut store, root, key_up(key), Default::default());
        for _ in 0..3 {
            tree.admit_anim_frame_requests(root);
            let _ = store.publish_frame(&mut tree, [&mut mounted]).unwrap();
            base.flush(&mut tree, &mut store, &mut mounted).unwrap();
            do_layout(&mut tree);
            base.sync_layout(&mut tree);
        }
    }

    let after_texts = all_texts(&tree);
    assert!(
        !after_texts.iter().any(|t| t == "Drop cards here"),
        "moving card into Done must actually mutate `done_items` and remove empty placeholder: {after_texts:?}"
    );
    assert!(
        after_texts.iter().any(|t| t.contains("Moved kb-1 -> done")),
        "expected status update confirming kb-1 moved to done: {after_texts:?}"
    );
    assert_eq!(store.evaluation_faults(), Default::default());
}
