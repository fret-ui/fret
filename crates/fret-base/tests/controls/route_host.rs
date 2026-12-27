use fret_base::{
    BackDisposition, BackPolicy, RestorePolicy, RouteBranches, RouteHost, RouteLimitError,
    RouteLimits, RouteOutlet,
};
use fret_core::{
    AttrChannel, DraftRevision, LeaveGuard, NavigationBudget, NavigationError,
    NavigationIntent::*,
    NavigationOutcome, NavigationPreparation, NodeId, NodeKind, NodeStyle, SeatId, UiTree,
    behaviors::{Layer, LayerKind, OpenPresentation},
    layout::{LayoutPass, Length, Overflow, ViewportMetrics},
};
use fret_data::{DataStore, UiValue, parse_blueprint, patch::MountOptions};

fn child(tree: &mut UiTree, root: NodeId, key: &str) -> NodeId {
    let node = tree
        .spawn_child(
            root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.focus_mode = true.into()),
        )
        .unwrap();
    tree.node_mut(node).unwrap().set_key(key).unwrap();
    node
}
fn page() -> (UiTree, NodeId, NodeId) {
    let mut tree = UiTree::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let editor = child(&mut tree, root, "edit");
    (tree, root, editor)
}
fn guarded(tree: &mut UiTree, root: NodeId, seat: SeatId) -> RouteHost<i32> {
    let mut host = RouteHost::new(1)
        .with_seat(seat)
        .with_restore(RestorePolicy::default().focus_by_key());
    host.update_guard(LeaveGuard::dirty("edit"), DraftRevision::new(1));
    let result = host
        .request_and_publish(
            RouteOutlet::new(
                tree,
                &mut DataStore::new(),
                &mut fret_base::BaseRuntime::default(),
                [],
                root,
                root,
            ),
            Replace(2),
            4,
            |_, _, _| panic!(),
        )
        .unwrap();
    assert!(matches!(
        result,
        NavigationOutcome::AwaitingConfirmation { .. }
    ));
    assert_eq!(host.view().pending_reason(), Some("edit"));
    host
}

#[test]
fn surviving_node_with_reset_event_route_rejects_old_confirmation() {
    use fret_core::EventKind;
    use fret_data::patch::patch_blueprint;

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let source = r#"@fret(1)
action discard()
export component Main() { button &confirm(key: "confirm") { on click => emit discard() } }
"#;
    let mut mount = parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", MountOptions::default())
        .unwrap();
    let root = mount.root();
    let button = mount.named_node("confirm").unwrap();
    let route = mount.event_route(&tree, button, &EventKind::Click).unwrap();
    let mut host = guarded(&mut tree, root, SeatId::PRIMARY);
    let occupant = tree.occupant_id(button).unwrap();
    let receipt = *host
        .pending_receipt_mut()
        .unwrap()
        .bind_confirm_occupant(occupant);
    assert!(host.validate_confirmation(&tree, true, true));
    assert!(!host.validate_confirmation(&tree, false, true));
    let updated = parse_blueprint(
        r#"@fret(1)
export component Main() { button &confirm(key: "confirm") }
"#,
    )
    .unwrap();
    patch_blueprint(&mut tree, &mut store, &mut mount, updated).unwrap();
    assert_eq!(mount.named_node("confirm"), Some(button));
    let preserved = mount.event_route(&tree, button, &EventKind::Click) == Some(route);
    assert!(!preserved);
    assert!(matches!(
        host.confirm_with_receipt(&tree, receipt, true, preserved),
        NavigationPreparation::Rejected(NavigationError::StaleConfirmation)
    ));
    tree.retire_reset_occupant(button).unwrap();
    assert!(tree.kind(button).is_some());
    assert_ne!(tree.occupant_id(button), Some(occupant));
    assert!(!host.validate_confirmation(&tree, true, true));
    assert!(matches!(
        host.confirm_with_receipt(&tree, receipt, true, true),
        NavigationPreparation::Rejected(_)
    ));
    assert_eq!(*host.view().route(), 1);
    assert!(host.cancel_pending());
    assert!(!host.cancel_pending());
}

#[test]
fn reopened_modal_cannot_reuse_confirmation_or_capture_dialog_focus() {
    let (mut tree, root, editor) = page();
    assert!(tree.set_focus_in(root, editor));
    let mut host = guarded(&mut tree, root, SeatId::PRIMARY);
    let modal = tree.spawn(NodeKind::Box, NodeStyle::default());
    let confirm = child(&mut tree, modal, "confirm");
    let opening = tree
        .open_presentation(OpenPresentation::surface(
            root,
            Layer::new(modal, LayerKind::Modal),
        ))
        .unwrap();
    host.pending_receipt_mut()
        .unwrap()
        .bind_modal_opening(modal, opening.generation())
        .bind_confirm_occupant(tree.occupant_id(confirm).unwrap());
    assert!(host.validate_confirmation(&tree, true, true));
    host.capture_outgoing(&tree, modal);
    assert_eq!(
        host.stack().current().restorable().focused_key(),
        Some("edit")
    );
    let next = tree
        .replace_presentation(
            opening,
            OpenPresentation::surface(root, Layer::new(modal, LayerKind::Modal)),
        )
        .unwrap();
    assert_ne!(opening.generation(), next.generation());
    assert!(!host.validate_confirmation(&tree, true, true));
}

#[test]
fn retired_seat_cannot_restore_or_confirm_for_reused_seat() {
    let (mut tree, root, editor) = page();
    let seat = SeatId(9);
    let mut host = RouteHost::new(1)
        .with_seat(seat)
        .with_restore(RestorePolicy::default().focus_by_key());
    assert!(tree.set_focus_for_seat(root, seat, editor));
    host.capture_outgoing(&tree, root);
    tree.clear_focus_for_seat(seat);
    host.queue_restore(&tree, root, root);
    let mut prompt = guarded(&mut tree, root, seat);
    let receipt = *prompt.pending_receipt().unwrap();
    tree.retire_input_seat(seat);
    assert!(tree.set_focus_for_seat(root, seat, editor));
    tree.clear_focus_for_seat(seat);
    assert!(!host.restore_after_layout(&mut tree, root, root));
    host.queue_restore(&tree, root, root);
    assert!(!host.restore_after_layout(&mut tree, root, root));
    assert_eq!(tree.focused_for_seat(seat), None);
    assert!(matches!(
        prompt.confirm_with_receipt(&tree, receipt, true, true),
        NavigationPreparation::Rejected(_)
    ));
}

#[test]
fn duplicate_focus_keys_never_restore_to_the_wrong_occupant() {
    let (mut tree, root, editor) = page();
    let mut host =
        RouteHost::new(1).with_restore(RestorePolicy::default().focus_by_key().focus_by_id());
    tree.set_state_attr(editor, AttrChannel::DEFAULT, "id", Some("unique"));
    assert!(tree.set_focus_in(root, editor));
    host.capture_outgoing(&tree, root);
    tree.clear_focus_for_seat(SeatId::PRIMARY);
    let other = child(&mut tree, root, "edit");
    assert_eq!(tree.find_unique_by_key(root, "edit"), None);
    host.queue_restore(&tree, root, root);
    assert!(!host.restore_after_layout(&mut tree, root, root));
    assert_eq!(tree.focused(), None);
    assert!(tree.set_focus_in(root, other));
    host.capture_outgoing(&tree, root);
    assert_eq!(host.stack().current().restorable().focused_key(), None);
    assert!(tree.remove_subtree(other));
    assert!(tree.set_focus_in(root, editor));
    host.capture_outgoing(&tree, root);
    tree.clear_focus_for_seat(SeatId::PRIMARY);
    let sibling = tree.spawn(NodeKind::Box, NodeStyle::default());
    child(&mut tree, sibling, "edit");
    host.queue_restore(&tree, root, root);
    assert!(host.restore_after_layout(&mut tree, root, root));
    assert_eq!(tree.focused(), Some(editor));
}

#[test]
fn deferred_scroll_waits_for_range_and_yields_to_input() {
    let (mut tree, root, editor) = page();
    tree.node_mut(root)
        .unwrap()
        .edit_style(|s| {
            s.width = Length::Px(100.);
            s.height = Length::Px(100.);
            s.overflow_y = Overflow::Scroll;
        })
        .unwrap();
    tree.node_mut(root).unwrap().set_key("list").unwrap();
    let extent = |tree: &mut UiTree, y| {
        tree.node_mut(root)
            .unwrap()
            .set_scroll_content_extent([100., y])
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([100.; 2])));
    };
    extent(&mut tree, 300.);
    let mut host = RouteHost::new(0)
        .with_restore(
            RestorePolicy::default()
                .scroll("list")
                .scroll("edit")
                .focus_by_key(),
        )
        .with_budget(NavigationBudget::default().with_max_scroll_snapshots_per_entry(1));
    assert!(tree.set_scroll_offset(root, [0., 60.]));
    host.capture_outgoing(&tree, root);
    assert_eq!(
        host.stack().current().restorable().scroll_offsets().len(),
        1
    );
    assert!(tree.set_scroll_offset(root, [0., 0.]));
    extent(&mut tree, 0.);
    host.queue_restore(&tree, root, root);
    assert!(!host.restore_after_layout(&mut tree, root, root));
    extent(&mut tree, 300.);
    assert!(host.restore_after_layout(&mut tree, root, root));
    assert_eq!(tree.scroll_offset(root), [0., 60.]);
    host.queue_restore(&tree, root, root);
    assert!(tree.set_scroll_offset(root, [0., 15.]));
    assert!(!host.restore_after_layout(&mut tree, root, root));
    assert_eq!(tree.scroll_offset(root), [0., 15.]);
    host.queue_restore(&tree, root, root);
    assert!(tree.set_focus_in(root, editor));
    assert!(!host.restore_after_layout(&mut tree, root, root));
    assert_eq!(tree.focused(), Some(editor));
    // Focusing the first child reveals it. Scroll again before leaving the page.
    assert!(tree.set_scroll_offset(root, [0., 45.]));
    host.capture_outgoing(&tree, root);
    assert_eq!(
        host.stack().current().restorable().scroll_offset("list"),
        Some([0., 45.])
    );
    tree.clear_focus_for_seat(SeatId::PRIMARY);
    extent(&mut tree, 0.);
    host.queue_restore(&tree, root, root);
    assert!(!host.restore_after_layout(&mut tree, root, root));
    assert!(host.restore_after_settled_layout(&mut tree, root, root));
    assert_eq!(tree.focused(), Some(editor));
}

#[test]
fn idle_route_view_and_restore_allocate_nothing() {
    let (mut tree, root, _) = page();
    let mut host = RouteHost::new(42);
    let count = allocation_counter::measure(|| {
        for _ in 0..1024 {
            let view = host.view();
            std::hint::black_box((
                view.entry(),
                view.route(),
                view.cursor(),
                view.len(),
                view.pending(),
                view.pending_reason(),
                view.can_back(),
                view.can_forward(),
            ));
            assert!(!host.restore_after_layout(&mut tree, root, root));
        }
    });
    assert_eq!(count.count_total, 0);
}

#[test]
fn limits_tighten_monotonically_and_idempotently() {
    let defaults = RouteLimits::default();
    let fields = |l: RouteLimits| {
        [
            l.max_stacks(),
            l.max_total_entries(),
            l.max_route_payload_bytes(),
            l.max_snapshot_key_bytes(),
            l.max_reset_entries(),
            l.max_requests_per_frame(),
        ]
    };
    assert_eq!(fields(defaults), [16, 256, 4096, 128, 64, 8]);
    for a in [0, 1, 3, 30, 300, usize::MAX] {
        for b in [0, 1, 15, 4097, usize::MAX] {
            let limits = defaults
                .with_max_stacks(a)
                .with_max_total_entries(b)
                .with_max_route_payload_bytes(a)
                .with_max_snapshot_key_bytes(b)
                .with_max_reset_entries(a)
                .with_max_requests_per_frame(b);
            assert_eq!(
                fields(limits),
                [a.max(1), b.max(1), a, b, a.max(1), b.max(1)]
            );
            let tight = defaults.tighten(limits);
            assert_eq!(tight.tighten(limits), tight);
            assert_eq!(tight.tighten(defaults), tight);
            assert_eq!(limits.tighten(defaults), tight);
            for (index, value) in fields(tight).into_iter().enumerate() {
                assert_eq!(value, fields(defaults)[index].min(fields(limits)[index]));
            }
        }
    }
}

#[test]
fn branch_limits_cover_mutable_inactive_hosts() {
    let mut branches = RouteBranches::new("one", 1).with_limits(
        RouteLimits::default()
            .with_max_stacks(3)
            .with_max_total_entries(3),
    );
    branches.register_branch("two", 2).unwrap();
    assert_eq!(
        branches.register_branch("two", 9),
        Err(RouteLimitError::DuplicateBranch)
    );
    assert!(matches!(
        branches.active_mut().prepare_request(Push(3), 4).finish(),
        NavigationOutcome::Committed { .. }
    ));
    assert_eq!(
        branches.register_branch("three", 3),
        Err(RouteLimitError::MaxTotalEntries)
    );
    assert!(matches!(
        branches
            .branch_mut(&"two")
            .unwrap()
            .prepare_request(Push(4), 4),
        NavigationPreparation::Rejected(_)
    ));
    assert_eq!(branches.total_entries(), 3);
    assert_eq!(
        branches.active_mut().try_back_disposition(),
        BackDisposition::Handled
    );
    assert!(branches.select_branch(&"two"));
    assert_eq!(branches.active_key(), &"two");
    assert_eq!(branches.active().view().route(), &2);
    assert_eq!(branches.branch(&"one").unwrap().view().route(), &1);
    branches.register_branch("three", 3).unwrap();
    assert_eq!(
        branches.register_branch("four", 4),
        Err(RouteLimitError::MaxStacks)
    );
    branches.tighten_limits(
        RouteLimits::default()
            .with_max_total_entries(1)
            .with_max_stacks(1),
    );
    assert_eq!(branches.total_entries(), 1);
    assert_eq!(branches.active_key(), &"two");
}

#[test]
fn tightening_does_not_evict_blocked_dirty_history() {
    let mut host = RouteHost::new(1);
    let parent = host.view().entry();
    host.update_guard(LeaveGuard::dirty("parent"), DraftRevision::new(1));
    host.prepare_request(Push(2), 1).finish();
    host.update_guard(LeaveGuard::dirty("current"), DraftRevision::new(2));
    host.prepare_request(Reset(vec![3]), 1).finish();
    assert_eq!(host.stack().pending().unwrap().blocked_entries().len(), 2);
    host.tighten_limits(RouteLimits::default().with_max_total_entries(1));
    assert!(!host.view().pending());
    assert_eq!(host.view().len(), 2);
    assert!(host.stack().entry(parent).unwrap().is_dirty());
    assert!(matches!(
        host.prepare_request(Push(9), 1),
        NavigationPreparation::Rejected(_)
    ));
    assert!(host.update_guard_for(parent, LeaveGuard::clean(), DraftRevision::new(3)));
    assert_eq!(host.stack().budget().max_entries(), 1);
    assert_eq!(host.view().route(), &2);
    assert!(matches!(
        host.prepare_request(Push(9), 1),
        NavigationPreparation::AwaitingConfirmation { .. }
    ));
}

#[test]
fn admission_charges_rejections_and_resets_per_frame() {
    let limits = RouteLimits::default()
        .with_max_route_payload_bytes(2)
        .with_max_reset_entries(1)
        .with_max_requests_per_frame(2);
    let mut host = RouteHost::new(1)
        .with_limits(limits)
        .with_back_policy(BackPolicy::History);
    assert!(matches!(
        host.prepare_request(Push(2), 3),
        NavigationPreparation::Rejected(_)
    ));
    assert!(matches!(
        host.prepare_request(Reset(vec![1, 2]), 1),
        NavigationPreparation::Rejected(_)
    ));
    assert!(matches!(
        host.prepare_request(Push(2), 2),
        NavigationPreparation::Rejected(_)
    ));
    host.begin_frame();
    host.prepare_request(Push(2), 2).finish();
    assert_eq!(host.try_back_disposition(), BackDisposition::Handled);
    assert!(host.view().can_forward());
    host.begin_frame();
    host.prepare_forward().finish();
    host.update_guard(LeaveGuard::dirty("edit"), DraftRevision::new(1));
    assert_eq!(
        host.try_back_disposition(),
        BackDisposition::AwaitingConfirmation
    );
    assert!(host.cancel_pending());
}

#[test]
fn confirmed_projection_rechecks_edits_and_rolls_back_before_retry() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let rows = store.path("rows");
    let initial = UiValue::from(vec![1_i64.into()]);
    assert!(store.set(rows, initial.clone()));
    let mut mount = parse_blueprint(
        r#"@fret(1)
extern readonly rows: List<Int>
export component Main() {
    col { for group in [0] key group {
        for item, _ in rows key item @bounded(max: 1) { text("row") }
    } }
}"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap()
    .mount(&mut tree, &mut store, "Main", MountOptions::default())
    .unwrap();
    let root = mount.root();
    let mut host = guarded(&mut tree, root, SeatId::PRIMARY);
    let old = *host.pending_receipt().unwrap();
    host.update_guard(LeaveGuard::dirty("edit"), DraftRevision::new(2));
    let result = host
        .confirm_pending_and_publish(
            RouteOutlet::new(
                &mut tree,
                &mut store,
                &mut fret_base::BaseRuntime::default(),
                [&mut mount],
                root,
                root,
            ),
            old,
            true,
            true,
            |_, _, _| panic!(),
        )
        .unwrap();
    assert!(matches!(
        result,
        NavigationOutcome::AwaitingConfirmation { .. }
    ));
    let fresh = *host.pending_receipt().unwrap();
    assert!(fresh != old);
    assert!(matches!(
        host.confirm_with_receipt(&tree, old, true, true),
        NavigationPreparation::Rejected(_)
    ));
    let error = host
        .confirm_pending_and_publish(
            RouteOutlet::new(
                &mut tree,
                &mut store,
                &mut fret_base::BaseRuntime::default(),
                [&mut mount],
                root,
                root,
            ),
            fresh,
            true,
            true,
            |store, _, _| {
                assert!(store.set(rows, UiValue::from(vec![1_i64.into(), 2_i64.into()])));
                Ok(())
            },
        )
        .unwrap_err();
    assert!(error.message.contains("@bounded"), "{error}");
    assert_eq!(host.view().route(), &1);
    assert!(host.pending_receipt() == Some(&fresh));
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    assert_eq!(store.get(rows), Some(&initial));
    let mut projected = None;
    host.confirm_pending_and_publish(
        RouteOutlet::new(
            &mut tree,
            &mut store,
            &mut fret_base::BaseRuntime::default(),
            [&mut mount],
            root,
            root,
        ),
        fresh,
        true,
        true,
        |store, id, route| {
            projected = Some(id);
            assert!(store.set(rows, UiValue::from(vec![i64::from(*route).into()])));
            Ok(())
        },
    )
    .unwrap();
    assert!(!host.view().pending());
    assert_eq!(Some(host.view().entry()), projected);
    assert_eq!(host.view().route(), &2);
    assert!(matches!(
        host.confirm_with_receipt(&tree, fresh, true, true),
        NavigationPreparation::Rejected(_)
    ));
}

#[test]
fn branch_confirmation_rechecks_headroom_consumed_by_a_peer() {
    let (tree, root, _) = page();
    let mut tabs =
        RouteBranches::new(1, 10).with_limits(RouteLimits::default().with_max_total_entries(3));
    tabs.register_branch(2, 20).unwrap();
    let mut first = tabs.active_mut();
    first.update_guard(LeaveGuard::dirty("unsaved"), DraftRevision::new(1));
    assert!(matches!(
        first.prepare_request_on(&tree, Reset(vec![11, 12]), 0),
        NavigationPreparation::AwaitingConfirmation { .. }
    ));
    let receipt = *first.bind_pending(&tree, root).unwrap();
    tabs.branch_mut(&2)
        .unwrap()
        .prepare_request(Push(21), 0)
        .finish();
    assert!(matches!(
        tabs.active_mut()
            .confirm_with_receipt(&tree, receipt, true, true),
        NavigationPreparation::Rejected(NavigationError::LimitExceeded(_))
    ));
    assert_eq!(tabs.total_entries(), 3);
    tabs.branch_mut(&2).unwrap().prepare_back().finish();
    let outcome = tabs
        .active_mut()
        .confirm_with_receipt(&tree, receipt, true, true)
        .finish();
    assert!(matches!(outcome, NavigationOutcome::Committed { .. }));
    assert_eq!(tabs.total_entries(), 3);
    assert_eq!(tabs.active().view().route(), &12);
}

#[test]
fn atomic_history_restores_only_the_bound_seat_and_bounded_names() {
    let (mut tree, root, editor) = page();
    let mut store = DataStore::new();
    let seat = SeatId(7);
    let other = child(&mut tree, root, "other");
    assert!(tree.set_focus_in(root, other));
    assert!(tree.set_focus_for_seat(root, seat, editor));
    tree.node_mut(editor)
        .unwrap()
        .set_semantics(Some(
            fret_core::semantics::SemanticsNode::default()
                .with(|sem| sem.test_id = Some("abc".into())),
        ))
        .unwrap();
    let mut host = RouteHost::new(0)
        .with_seat(seat)
        .with_back_policy(BackPolicy::History)
        .with_limits(RouteLimits::default().with_max_snapshot_key_bytes(3))
        .with_restore(
            RestorePolicy::default()
                .focus_by_key()
                .focus_by_id()
                .scroll("edit"),
        );
    let from = host.view().entry();
    host.request_and_publish(
        RouteOutlet::new(
            &mut tree,
            &mut store,
            &mut fret_base::BaseRuntime::default(),
            [],
            root,
            root,
        ),
        Push(1),
        0,
        |_, _, _| Ok(()),
    )
    .unwrap();
    let snapshot = host.stack().entry(from).unwrap().restorable();
    assert_eq!(snapshot.focused_id(), Some("abc"));
    assert_eq!(snapshot.focused_key(), None);
    assert!(snapshot.scroll_offsets().is_empty());
    tree.clear_focus_for_seat(seat);
    host.request_and_publish(
        RouteOutlet::new(
            &mut tree,
            &mut store,
            &mut fret_base::BaseRuntime::default(),
            [],
            root,
            root,
        ),
        GoBack,
        0,
        |_, _, _| Ok(()),
    )
    .unwrap();
    assert!(host.restore_after_layout(&mut tree, root, root));
    assert_eq!(tree.focused_for_seat(seat), Some(editor));
    assert_eq!(tree.focused(), Some(other));
    assert!(!host.restore_after_layout(&mut tree, root, root));
}

mod inspector {
    use super::*;
    use Page::*;
    use fret_core::{InvalidRoutePolicy, RouteValidity::*};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Page {
        WorkspaceHome,
        Scene,
        Entity(u64, u32),
        Material(u64),
        Texture(u64),
        LoadingDocument(u64),
    }

    fn document_a() -> (UiTree, NodeId, RouteHost<Page>) {
        let (mut tree, root, _) = page();
        tree.node_mut(root).unwrap().set_key("inspector").unwrap();
        tree.node_mut(root)
            .unwrap()
            .edit_style(|s| {
                s.width = Length::Px(100.);
                s.height = Length::Px(100.);
                s.overflow_y = Overflow::Scroll;
            })
            .unwrap();
        tree.node_mut(root)
            .unwrap()
            .set_scroll_content_extent([100., 800.])
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([100.; 2])));
        let mut host = RouteHost::new(Scene)
            .with_back_policy(BackPolicy::History)
            .with_restore(RestorePolicy::default().scroll("inspector"));
        for (offset, target) in [
            (16., Entity(42, 7)),
            (125., Material(18)),
            (60., Texture(3)),
        ] {
            assert!(tree.set_scroll_offset(root, [0., offset]));
            host.capture_outgoing(&tree, root);
            assert!(matches!(
                host.prepare_request(Push(target), size_of::<Page>())
                    .finish(),
                NavigationOutcome::Committed { .. }
            ));
            if target == Entity(42, 7) {
                host.update_guard(
                    LeaveGuard::dirty("Unsaved transform"),
                    DraftRevision::new(9),
                );
            }
        }
        (tree, root, host)
    }

    #[test]
    fn undo_deleting_material_keeps_dirty_ancestor_and_loading_peer() {
        let (tree, root, mut host) = document_a();
        let ids = host
            .stack()
            .entries()
            .iter()
            .map(|e| e.id())
            .collect::<Vec<_>>();
        // A second document is loading in forward history. Return to A's texture.
        host.prepare_request(Push(LoadingDocument(2)), size_of::<Page>())
            .finish();
        let peer = host.view().entry();
        host.prepare_back().finish();
        assert_eq!(host.view().entry(), ids[3]);
        host.update_guard(LeaveGuard::dirty("Texture import"), DraftRevision::new(2));
        assert!(matches!(
            host.prepare_request_on(&tree, GoBack, 0),
            NavigationPreparation::AwaitingConfirmation { .. }
        ));
        let stale = *host.bind_pending(&tree, root).unwrap();
        let result = host.reconcile_routes(
            |page| match page {
                Material(18) | Texture(3) => Invalid,
                LoadingDocument(2) => TemporarilyUnavailable,
                _ => Valid,
            },
            InvalidRoutePolicy::default(),
            || panic!("live ancestor"),
        );
        assert!(result.cancelled_pending() && !result.used_fallback());
        assert_eq!(result.removed_entries(), 2);
        assert_eq!(result.previous_entry(), ids[3]);
        assert_eq!(result.current_entry(), ids[1]);
        assert_eq!(host.view().cursor(), 1);
        let entity = host.stack().current();
        assert_eq!(entity.route(), &Entity(42, 7));
        assert_eq!(entity.guard(), &LeaveGuard::dirty("Unsaved transform"));
        assert_eq!(entity.draft_revision(), DraftRevision::new(9));
        assert_eq!(
            entity.restorable().scroll_offset("inspector"),
            Some([0., 125.])
        );
        assert_eq!(
            host.stack().entry(peer).unwrap().route(),
            &LoadingDocument(2)
        );
        assert!(host.pending_receipt().is_none());
        assert!(matches!(
            host.confirm_with_receipt(&tree, stale, true, true),
            NavigationPreparation::Rejected(NavigationError::StaleConfirmation)
        ));
        host.begin_frame();
        for id in &ids[2..] {
            assert!(host.stack().entry(*id).is_none());
            assert!(matches!(
                host.prepare_request(JumpTo(*id), 0),
                NavigationPreparation::Rejected(_)
            ));
        }
        host.update_guard(LeaveGuard::clean(), DraftRevision::new(10));
        host.prepare_forward().finish();
        assert_eq!(host.view().entry(), peer);
        host.prepare_back().finish();
        assert_eq!(host.view().entry(), ids[1]);
    }

    #[test]
    fn closing_last_document_allocates_clean_workspace_home() {
        let (_, _, mut host) = document_a();
        let ids: Vec<_> = host.stack().entries().iter().map(|e| e.id()).collect();
        let result =
            host.reconcile_routes(|_| Invalid, InvalidRoutePolicy::default(), || WorkspaceHome);
        assert!(result.used_fallback());
        assert_eq!(result.removed_entries(), ids.len());
        assert!(!ids.contains(&result.current_entry()));
        assert_eq!(host.view().route(), &WorkspaceHome);
        assert_eq!(host.view().len(), 1);
        assert!(!host.view().can_back() && !host.view().can_forward());
        assert!(!host.stack().current().is_dirty());
        assert!(
            host.stack()
                .current()
                .restorable()
                .scroll_offsets()
                .is_empty()
        );
    }
}

#[test]
fn leave_dialog_receipt_survives_paint_and_sibling_reload_exactly_once() {
    use fret_base::BaseRuntime;
    use fret_core::{ChangeSource, EventKind};
    const SOURCE: &str = r#"@fret(1)
action discard()
export component Main() {
    col {
        dialog &leave(default_open: true) {
            col &panel(w: 240px, h: 120px, bg: #223344) @wire(headless::Dialog::Content) as export part content {
                // sibling
                button &confirm(key: "confirm", w: 90px, h: 32px) { on click => emit discard() }
            }
        }
    }
}"#;
    for replacement in [
        SOURCE.replace("#223344", "#446688"),
        SOURCE.replace("// sibling", r#"text("Unsaved")"#),
    ] {
        let (mut tree, mut store, mut base) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let mut mount = base
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(SOURCE).unwrap(),
                "Main",
                Default::default(),
            )
            .unwrap();
        let root = mount.root();
        let mut host = guarded(&mut tree, root, SeatId::PRIMARY);
        let button = mount.named_node("confirm").unwrap();
        let occupant = tree.occupant_id(button).unwrap();
        let opening = tree.containing_opening(root, button).unwrap();
        let route = mount.event_route(&tree, button, &EventKind::Click).unwrap();
        let receipt = *host
            .pending_receipt_mut()
            .unwrap()
            .bind_confirm_occupant(occupant)
            .bind_modal_opening(opening.root().node, opening.generation());
        base.reload(
            &mut tree,
            &mut store,
            &mut mount,
            parse_blueprint(&replacement).unwrap(),
        )
        .unwrap();
        assert_eq!(mount.named_node("confirm"), Some(button));
        assert_eq!(tree.occupant_id(button), Some(occupant));
        assert_eq!(tree.containing_opening(root, button), Some(opening));
        let preserved = mount.event_route(&tree, button, &EventKind::Click) == Some(route);
        assert!(preserved);
        assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Keyboard));
        let batch = store.publish_frame(&mut tree, [&mut mount]).unwrap();
        let [action] = batch.actions.as_slice() else {
            panic!("expected one confirmation")
        };
        let live = action.is_deliverable_in(&tree);
        assert!(matches!(
            host.confirm_with_receipt(&tree, receipt, live, preserved)
                .finish(),
            NavigationOutcome::Committed { .. }
        ));
        assert!(matches!(
            host.confirm_with_receipt(&tree, receipt, live, preserved),
            NavigationPreparation::Rejected(NavigationError::StaleConfirmation)
        ));
        assert_eq!(host.view().route(), &2);
    }
}

#[test]
fn streaming_rejection_keeps_receipt_but_a_surviving_button_without_its_handler_cannot_confirm() {
    use fret_base::{BaseRuntime, CONTROL_TAGS};
    use fret_core::{ChangeSource, EventKind};
    use fret_data::runtime::{BundleMountOptions, FretBundle};
    const SOURCE: &str = r#"@fret(1)
action discard()
export component Main() {
    button &confirm(key: "confirm", w: 90px, h: 32px) { on click => emit discard() }
}"#;
    let compile = |src| FretBundle::compile_single_module_with_tags(src, CONTROL_TAGS).unwrap();
    let options = BundleMountOptions::default()
        .with_tags(CONTROL_TAGS)
        .with_actions(&["discard"]);
    let (mut tree, mut store, mut base) = (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let mut mount = compile(SOURCE)
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
    let root = mount.root();
    let button = mount.named_node("confirm").unwrap();
    let handler = tree.authored_handler(button, &EventKind::Click).unwrap();
    let mut host = guarded(&mut tree, root, SeatId::PRIMARY);
    let receipt = *host
        .pending_receipt_mut()
        .unwrap()
        .bind_confirm_occupant(tree.occupant_id(button).unwrap());
    assert!(tree.trigger(button, &EventKind::Click, ChangeSource::Keyboard));
    let batch = store
        .publish_frame_with_bundles(&mut tree, [], [&mut mount])
        .unwrap();
    let [reply] = batch.actions.as_slice() else {
        panic!("expected one reply")
    };
    let candidate = compile(&SOURCE.replace("on click => emit discard()", ""));
    let args = [("unregistered", UiValue::Bool(true))];
    assert!(
        base.reload_bundle_streaming(
            &mut tree,
            &mut store,
            &mut mount,
            &candidate,
            "Main",
            options.with_parameters(&args)
        )
        .is_err()
    );
    assert_eq!(host.pending_receipt(), Some(&receipt));
    assert_eq!(
        host.stack().current().draft_revision(),
        DraftRevision::new(1)
    );
    assert!(host.validate_confirmation(
        &tree,
        reply.is_deliverable_in(&tree),
        tree.authored_handler(button, &EventKind::Click) == Some(handler)
    ));
    base.reload_bundle_streaming(
        &mut tree, &mut store, &mut mount, &candidate, "Main", options,
    )
    .unwrap();
    assert_eq!(mount.named_node("confirm"), Some(button));
    let preserved = tree.authored_handler(button, &EventKind::Click) == Some(handler);
    assert!(!preserved);
    assert!(matches!(
        host.confirm_with_receipt(&tree, receipt, reply.is_deliverable_in(&tree), preserved),
        NavigationPreparation::Rejected(NavigationError::StaleConfirmation)
    ));
    assert_eq!(host.view().route(), &1);
    assert!(host.view().pending());
}

#[test]
fn delayed_binding_cannot_adopt_a_reused_seat() {
    let (mut tree, root, editor) = page();
    let seat = SeatId(1);
    assert!(tree.set_focus_for_seat(root, seat, editor));
    let mut host = RouteHost::new(0).with_seat(seat);
    host.prepare_request(Push(1), 0).finish();
    host.update_guard(LeaveGuard::dirty("draft"), DraftRevision::new(1));
    assert_eq!(
        host.try_back_disposition_on(&tree),
        BackDisposition::AwaitingConfirmation
    );
    let stamp = tree.seat_stamp(seat);
    tree.retire_input_seat(seat);
    assert!(tree.set_focus_for_seat(root, seat, editor));
    assert_ne!(tree.seat_stamp(seat), stamp);
    assert!(host.bind_pending(&tree, root).is_none());
    assert!(!host.view().pending());
    assert_eq!(
        host.try_back_disposition(),
        BackDisposition::AwaitingConfirmation
    );
    assert!(host.bind_pending(&tree, root).is_none());
}

#[test]
fn configuring_branch_preserves_tightened_limits_and_peer_headroom() {
    let mut tabs = RouteBranches::new(1, 10);
    tabs.register_branch(2, 20).unwrap();
    let limits = RouteLimits::default()
        .with_max_total_entries(2)
        .with_max_route_payload_bytes(1);
    tabs.tighten_limits(limits);
    let mut host = tabs.branch_mut(&2).unwrap();
    host.set_seat(SeatId(2));
    host.set_restore(RestorePolicy::default().focus_by_key());
    for bytes in [2, 1] {
        assert!(matches!(
            host.prepare_request(Push(21), bytes),
            NavigationPreparation::Rejected(NavigationError::LimitExceeded(_))
        ));
    }
    assert_eq!(tabs.branch(&2).unwrap().limits(), limits);
    assert_eq!(tabs.total_entries(), 2);
}

#[test]
fn deferred_focus_rejects_a_replacement_with_the_same_key() {
    let (mut tree, root, editor) = page();
    let mut host = RouteHost::new(0).with_restore(RestorePolicy::default().focus_by_key());
    assert!(tree.set_focus_in(root, editor));
    host.capture_outgoing(&tree, root);
    tree.clear_focus_for_seat(SeatId::PRIMARY);
    host.queue_restore(&tree, root, root);
    assert!(tree.remove_subtree(editor));
    let replacement = child(&mut tree, root, "edit");
    assert!(!host.restore_after_layout(&mut tree, root, root));
    assert_ne!(tree.focused(), Some(replacement));
}

#[test]
fn checked_projection_rolls_back_earlier_paths_on_rejection() {
    let (mut tree, root, _) = page();
    let mut store = DataStore::new();
    let entry = store.path("nav.entry");
    let route = store.path("nav.route");
    assert!(store.try_set(entry, 1_i64.into()).unwrap());
    assert!(!store.try_set(entry, 1_i64.into()).unwrap());
    let rev = store.value_revision();
    let mut host = RouteHost::new(1);
    host.request_and_publish(
        RouteOutlet::new(
            &mut tree,
            &mut store,
            &mut fret_base::BaseRuntime::default(),
            [],
            root,
            root,
        ),
        Push(2),
        0,
        |store, _, _| {
            assert!(store.try_set(entry, 2_i64.into())?);
            store.try_set(route, f64::NAN.into())?;
            Ok(())
        },
    )
    .unwrap_err();
    assert_eq!(store.get(entry), Some(&1_i64.into()));
    assert_eq!(store.value_revision(), rev);
    assert_eq!(host.view().route(), &1);
    assert_eq!(host.view().len(), 1);
}

fn observer_panics_after_commit(confirm: bool) {
    use fret_core::observe::{CoreFrameStats, UiObserver};
    struct Panic;
    impl UiObserver for Panic {
        fn on_frame(&self, _: CoreFrameStats) {}
        fn on_occupant_retired(&self, _: fret_core::OccupantId) {
            panic!("observer");
        }
    }
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut controls = fret_base::BaseRuntime::default();
    let path = store.path("rows");
    let rows = |i: i64| UiValue::from(vec![i.into()]);
    assert!(store.set(path, rows(1)));
    let mut mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(
                r#"@fret(1)
extern readonly rows: List<Int>
export component Main() { col { for item in rows key item { text("row") } } }"#,
            )
            .unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let mut host = if confirm {
        guarded(&mut tree, root, SeatId::PRIMARY)
    } else {
        RouteHost::new(1)
    };
    tree.set_observer(Some(std::sync::Arc::new(Panic)));
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let outlet = RouteOutlet::new(
            &mut tree,
            &mut store,
            &mut controls,
            [&mut mount],
            root,
            root,
        );
        let project = |store: &mut DataStore, _, _: &i32| store.try_set(path, rows(2)).map(|_| ());
        if let Some(receipt) = host.pending_receipt().copied() {
            host.confirm_pending_and_publish(outlet, receipt, true, true, project)
        } else {
            host.request_and_publish(outlet, Push(2), 0, project)
        }
    }));
    assert!(result.is_err());
    assert_eq!(store.get(path), Some(&rows(2)));
    assert_eq!(host.view().route(), &2);
    assert_eq!(host.view().len(), if confirm { 1 } else { 2 });
    assert!(!host.view().pending());
}
#[test]
fn push_is_complete_before_observer_panic() {
    observer_panics_after_commit(false);
}
#[test]
fn confirmation_is_complete_before_observer_panic() {
    observer_panics_after_commit(true);
}

#[test]
fn route_admission_rejects_tree_row_missing_item_export() {
    const SCENE: &str = r#"
@fret(1)
tokens RowTokens as row_tokens { opacity: Number = 1.0 }
action inscribe(key: String, label: String) = "inscribe"
component Ledger() wraps headless::TreeView {
    event rename(key: String, label: String)
    event drop(sources: List<String>, target: String, zone: String)
    event delete(List<String>)
    event activate(String)
    event expand(key: String, expanded: Bool)
    event select(List<String>)
    tree_view(key: "ledger", row_height: 20, w: 184px, h: 80px) { slot }
}
export component SeedLedger() {
    Ledger &ledger {
        on rename(key: row, label: label) => emit inscribe(key: row, label: label)
        scroll_view &cabinet(key: "cabinet", w: 184px, h: 80px, axis: .y) {
            host_slot &drawers(key: "drawers", w: .fill, h: .fit) @wire(headless::TreeView::Content) as export part content
        }
    }
}
"#;

    const ROW_TEMPLATE: &str = r#"
@fret(1)
tokens RowTokens as row_tokens { opacity: Number = 1.0 }
export component HerbariumSlip() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    row &leaf_mat(key: "leaf_mat", w: 184px, h: 20px, opacity: $row_tokens.opacity) as export part item {
        row &hinge(key: "hinge", w: 16px, h: 20px) @wire(headless::TreeView::Trigger) as export part trigger
        row &paper(key: "paper", w: 140px, h: 20px) {
            text &species(label, key: "species", w: 70px)
            text &inscription("", key: "inscription", w: 70px, h: 20px) @wire(headless::TreeView::Input) as export part input
        }
    }
}
"#;

    let row = &ROW_TEMPLATE[ROW_TEMPLATE.find("export component").unwrap()..];
    let source = SCENE
        .replace("@fret(1)", "@fret(1)\nextern readonly skin: String")
        .replace("row_height: 20", "row_height: 20, row_template: skin")
        + row
        + &row
            .replace("HerbariumSlip", "BrokenSlip")
            .replace(" wraps headless::TreeView::Item", "")
            .replace("@wire(headless::TreeView::Trigger) ", "")
            .replace("@wire(headless::TreeView::Input) ", "")
            .replace("as export part item", "as export part other");
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let skin = store.path("skin");
    assert!(store.set(skin, "HerbariumSlip".into()));
    let mut controls = fret_base::BaseRuntime::default();
    let mut mount = controls
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(&source).unwrap(),
            "SeedLedger",
            Default::default(),
        )
        .unwrap();
    let root = mount.root();
    let ledger = crate::fixture::find_by_key(&tree, &store, &mount, root, "ledger").unwrap();
    let id = controls.control(ledger).unwrap();
    let key = fret_core::behaviors::RowKey::from("row");
    controls
        .set_tree_view_rows(
            &mut tree,
            &mut store,
            id,
            [fret_base::TreeRow::new(key.clone(), "Chicory")],
        )
        .unwrap();
    let row_node = controls.tree_view(id).unwrap().row_node(&key).unwrap();
    let rev = store.value_revision();
    let mut host = RouteHost::new(1);
    let error = host
        .request_and_publish(
            RouteOutlet::new(
                &mut tree,
                &mut store,
                &mut controls,
                [&mut mount],
                root,
                root,
            ),
            Push(2),
            0,
            |store, _, _| store.try_set(skin, "BrokenSlip".into()).map(|_| ()),
        )
        .unwrap_err();
    assert!(error.message.contains("item"), "{error}");
    assert_eq!(host.view().route(), &1);
    assert_eq!(store.value_revision(), rev);
    assert_eq!(
        controls.tree_view(id).unwrap().row_node(&key),
        Some(row_node)
    );
    assert_eq!(store.get(skin), Some(&"HerbariumSlip".into()));
}
