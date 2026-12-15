use std::sync::{Arc, Mutex};

use fret_core::{
    ActionId, ChangeReason, ChangeSource, CoreEditProposal, EditMode, EditPhase, EventKind,
    FrameDiagnosticRecord, FrameDiagnosticSink, FrameStage, NodeKind, NodeStyle, SeatId,
    TransactionId, TreeId, UiAction, UiTree, WriterAuthority,
};
use fret_data::{DataSnapshot, DataStore, UiValue, VirtualRowPool, VirtualRowPoolError};
use rustc_hash::FxHashSet;

use super::module;

#[derive(Default)]
struct Diagnostics(Mutex<Vec<FrameDiagnosticRecord>>);

impl FrameDiagnosticSink for Diagnostics {
    fn on_stage_boundary(
        &self,
        _: TreeId,
        _: u64,
        _: FrameStage,
        records: &[FrameDiagnosticRecord],
    ) {
        self.0.lock().unwrap().extend_from_slice(records);
    }
}

const ROWS: &[u8] = include_bytes!("fixtures/row_pool.fretb");
const PAINT: &[u8] = include_bytes!("fixtures/row_pool_paint.fretb");
const STRUCTURE: &[u8] = include_bytes!("fixtures/row_pool_structure.fretb");

#[test]
fn invalid_window_cannot_grow_the_pool_or_claim_ownership() {
    let program = module(ROWS, Default::default());
    let mut pool = VirtualRowPool::new(program, "Window", 2, ["name"]);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let first = tree.spawn(NodeKind::Box, NodeStyle::default());
    let second = tree.spawn(NodeKind::Box, NodeStyle::default());
    let valid = ["one".into()];
    let invalid = [UiValue::I64(2)];

    assert!(matches!(
        pool.reconcile(
            &mut tree,
            &mut store,
            first,
            [(1, valid.as_slice()), (2, invalid.as_slice())],
        ),
        Err(VirtualRowPoolError::InvalidValue(field)) if field == "name"
    ));
    assert_eq!(tree.len(), 2);
    assert_eq!(pool.resident_slots(), 0);
    assert!(tree.children(first).is_empty());
    pool.reconcile(&mut tree, &mut store, second, [(1, valid.as_slice())])
        .unwrap();

    let token = pool.slot_token(&1).unwrap();
    let path = pool.row_path(&1, "name").unwrap();
    assert!(matches!(
        pool.reconcile(
            &mut tree,
            &mut store,
            second,
            [(2, valid.as_slice()), (3, invalid.as_slice())],
        ),
        Err(VirtualRowPoolError::InvalidValue(_))
    ));
    assert_eq!(pool.resident_slots(), 1);
    assert_eq!(tree.children(second), [token.occupant().node]);
    assert!(pool.accepts_slot_token_in(&tree, token));
    assert_eq!(store.get(path), Some(&valid[0]));
}

#[test]
fn authoritative_refresh_keeps_the_occupant_and_other_locals() {
    use fret_core::InputEvent;

    let program = module(ROWS, Default::default());
    let mut pool = VirtualRowPool::new(program, "Authoritative", 1, ["title", "count"]);
    let mut store = DataStore::new();
    let mut tree = UiTree::new();
    let container = tree.spawn(NodeKind::Box, NodeStyle::default());
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [(1, &["old".into(), 1.into()][..])],
    )
    .unwrap();
    let token = pool.slot_token(&1).unwrap();
    let root = token.occupant().node;
    let [label, editor]: [_; 2] = tree.children(root).try_into().unwrap();
    let draft = pool
        .row_mount(&1)
        .unwrap()
        .write_binding(editor, "value")
        .unwrap()
        .path;
    assert!(pool.set_guarded(&tree, &mut store, token, draft, "draft".into()));
    pool.flush(&mut tree, &mut store).unwrap();
    tree.set_focus(Some(editor));
    let _ = tree.dispatch(
        container,
        InputEvent::TextCommit(" local".into()),
        Default::default(),
    );
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "draft local");

    assert!(matches!(
        pool.refresh_guarded(&tree, &mut store, token, &["invalid".into(), false.into()]),
        Err(VirtualRowPoolError::InvalidValue(field)) if field == "count"
    ));
    assert_eq!(
        store.get(pool.row_path(&1, "title").unwrap()),
        Some(&"old".into())
    );
    assert!(
        pool.refresh_guarded(&tree, &mut store, token, &["new".into(), 2.into()])
            .unwrap()
    );
    pool.reconcile_authoritative(
        &mut tree,
        &mut store,
        container,
        [(1, &["newest".into(), 3.into()][..])],
    )
    .unwrap();
    assert_eq!(store.get(draft), Some(&"draft".into()));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "draft local");
    assert_eq!(tree.focused(), Some(editor));
    assert_eq!(tree.text_content(label).unwrap().as_str(), "newest");
    assert_eq!(pool.slot_token(&1), Some(token));
    assert!(pool.accepts_slot_token_in(&tree, token));

    tree.detach_subtree(root).unwrap();
    assert!(!pool.set_guarded(&tree, &mut store, token, draft, "detached".into()));
    tree.append_child(container, root).unwrap();
    tree.retire_occupant(root).unwrap();
    assert!(!pool.set_guarded(&tree, &mut store, token, draft, "retired".into()));
    assert!(
        !pool
            .refresh_guarded(&tree, &mut store, token, &["stale".into(), 4.into()])
            .unwrap()
    );
    assert_eq!(store.get(draft), Some(&"draft".into()));
    assert_eq!(
        store.get(pool.row_path(&1, "title").unwrap()),
        Some(&"newest".into())
    );
}

#[test]
fn warmed_authoritative_row_updates_reuse_projection_storage() {
    for count in [8, 9, 32, 33, 128] {
        assert_allocation_free_authoritative_updates(count, 0);
    }
    assert_allocation_free_authoritative_updates(128, 64);
}

fn assert_allocation_free_authoritative_updates(count: usize, parked: usize) {
    let program = module(ROWS, Default::default());
    let capacity = count + parked;
    let mut pool = VirtualRowPool::new(program, "Window", capacity, ["name"]);
    let mut store = DataStore::new();
    let mut tree = UiTree::new();
    let container = tree.spawn(NodeKind::Box, NodeStyle::default());
    let values = ["first", "second"].map(|value| [UiValue::from(value)]);
    if parked != 0 {
        pool.reconcile_authoritative(
            &mut tree,
            &mut store,
            container,
            (0..capacity).map(|key| (key, values[0].as_slice())),
        )
        .unwrap();
    }
    for row in values.iter().cycle().take(4) {
        tree.begin_frame();
        pool.reconcile_authoritative(
            &mut tree,
            &mut store,
            container,
            (0..count).map(|key| (key, row.as_slice())),
        )
        .unwrap();
    }
    let tokens: Vec<_> = (0..count)
        .map(|key| pool.slot_token(&key).unwrap())
        .collect();

    let allocations = allocation_counter::measure(|| {
        for (row, label) in values.iter().zip(["first", "second"]).cycle().take(8) {
            tree.begin_frame();
            pool.reconcile_authoritative(
                &mut tree,
                &mut store,
                container,
                (0..count).map(|key| (key, row.as_slice())),
            )
            .unwrap();
            for (key, &token) in tokens.iter().enumerate() {
                assert_eq!(pool.slot_token(&key), Some(token));
                let text = tree.children(token.occupant().node)[0];
                assert_eq!(tree.text_content(text).unwrap().as_str(), label);
                let mount = pool.row_mount(&key).unwrap().mounted_bundle().unwrap();
                assert_eq!(mount.active_property(&store, text, "text"), Some(&row[0]));
            }
        }
    });
    assert_eq!(
        allocations.count_total, 0,
        "{count} visible rows, {parked} parked: {allocations:?}"
    );
}

#[test]
fn guarded_operations_reject_a_removed_presenting_surface() {
    let program = module(ROWS, Default::default());
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    let container = tree.spawn(NodeKind::Box, NodeStyle::default());
    tree.append_child(surface, container).unwrap();
    let mut pool =
        VirtualRowPool::new(program, "Guarded", 1, ["title"]).with_presenting_surface(surface);
    pool.reconcile(&mut tree, &mut store, container, [(1, &["old".into()][..])])
        .unwrap();
    let token = pool.slot_token(&1).unwrap();
    let path = pool.row_path(&1, "title").unwrap();
    assert!(pool.accepts_slot_token_in(&tree, token));

    tree.detach_subtree(container).unwrap();
    assert!(tree.remove_subtree(surface));
    assert!(token.occupant().is_live_in(&tree));
    assert_eq!(tree.parent(token.occupant().node), Some(container));
    assert!(!pool.accepts_slot_token_in(&tree, token));
    assert!(!pool.set_guarded(&tree, &mut store, token, path, "late write".into()));
    assert!(
        !pool
            .refresh_guarded(&tree, &mut store, token, &["late refresh".into()])
            .unwrap()
    );
    assert_eq!(store.get(path), Some(&"old".into()));
}

#[test]
fn presentation_reload_updates_resident_slots_and_preserves_row_credentials() {
    let mut pool = VirtualRowPool::new(
        module(ROWS, Default::default()),
        "Presentation",
        2,
        ["title"],
    );
    let mut store = DataStore::new();
    let mut tree = UiTree::new();
    let container = tree.spawn(NodeKind::Box, NodeStyle::default());
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [(1, &["one".into()][..]), (2, &["two".into()][..])],
    )
    .unwrap();
    let tokens = [pool.slot_token(&1).unwrap(), pool.slot_token(&2).unwrap()];
    let paths = [
        pool.row_path(&1, "title").unwrap(),
        pool.row_path(&2, "title").unwrap(),
    ];
    let labels = tokens.map(|token| tree.children(token.occupant().node)[0]);

    pool.reload_module(&mut tree, &mut store, module(PAINT, Default::default()))
        .unwrap();
    let incompatible = module(STRUCTURE, Default::default());
    assert!(matches!(
        pool.reload_module(&mut tree, &mut store, incompatible),
        Err(VirtualRowPoolError::IncompatibleTemplate)
    ));
    for (index, ((token, path), label)) in tokens.into_iter().zip(paths).zip(labels).enumerate() {
        let key = index + 1;
        assert_eq!(pool.slot_token(&key), Some(token));
        assert!(pool.accepts_slot_token_in(&tree, token));
        assert_eq!(pool.row_path(&key, "title"), Some(path));
        assert_eq!(tree.children(token.occupant().node), [label]);
        assert_eq!(tree.style(label).unwrap().opacity, 0.25);
    }
}

#[test]
fn recycled_slot_rotates_its_occupant_and_semantic_identity_once() {
    let program = module(ROWS, Default::default());
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let diagnostics = Arc::new(Diagnostics::default());
    tree.set_diagnostic_sink(Some(diagnostics.clone()));
    let container = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut pool = VirtualRowPool::new(program, "Identity", 1, std::iter::empty::<&str>());
    let mut tokens = Vec::new();
    let mut identities = Vec::new();
    for key in ["A", "B", "A"] {
        pool.reconcile(&mut tree, &mut store, container, [(key, [].as_slice())])
            .unwrap();
        let token = pool.slot_token(&key).unwrap();
        assert!(pool.accepts_slot_token_in(&tree, token));
        for &previous in &tokens {
            assert!(!pool.accepts_slot_token_in(&tree, previous));
            assert!(previous.generation < token.generation);
        }
        tokens.push(token);
        identities.push(tree.semantics_id(token.occupant().node));
    }
    assert!(
        tokens.iter().all(|token| token.slot == tokens[0].slot
            && token.occupant().node == tokens[0].occupant().node)
    );
    assert_eq!(identities.into_iter().collect::<FxHashSet<_>>().len(), 3);
    tree.flush_diagnostics(1, FrameStage::Publication);
    let records = diagnostics.0.lock().unwrap();
    let rotations: Vec<_> = records
        .iter()
        .filter_map(|record| match *record {
            FrameDiagnosticRecord::OccupantRetired {
                node,
                old_epoch,
                new_epoch,
            } if node == tokens[0].occupant().node => Some((old_epoch, new_epoch)),
            _ => None,
        })
        .collect();
    assert_eq!(
        rotations,
        [
            (tokens[0].generation, tokens[1].generation),
            (tokens[1].generation, tokens[2].generation)
        ]
    );
    drop(records);
    pool.unmount(&mut tree, &mut store).unwrap();
    assert!(!pool.accepts_slot_token(tokens[2]));
}

#[test]
fn row_pool_preserves_survivors_and_revokes_deferred_work_when_reusing_a_slot() {
    let module = module(ROWS, Default::default());
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let container = tree.spawn(NodeKind::Box, Default::default());
    let mut pool = VirtualRowPool::new(module, "Credentials", 2, ["label"]);
    let [alpha, bravo, charlie] = ["Alpha", "Bravo", "Charlie"].map(|label| [UiValue::from(label)]);
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [(1, &alpha[..]), (2, &bravo[..])],
    )
    .unwrap();
    let first = pool.row_mount(&1).unwrap();
    let first_root = first.root();
    let first_node = tree.children(first_root)[0];
    let first_label = pool.row_path(&1, "label").unwrap();
    let draft = first.write_binding(first_node, "value").unwrap().path;
    let second_root = pool.row_mount(&2).unwrap().root();
    let first_token = pool.slot_token(&1).unwrap();
    let second_token = pool.slot_token(&2).unwrap();
    assert!(pool.set_guarded(&tree, &mut store, first_token, draft, "Edited".into()));
    assert_eq!(store.get(draft), Some(&"Edited".into()));

    tree.emit_path_edit(
        first_node,
        first_label,
        EditMode::Absolute("Late".into()),
        EditPhase::Commit,
        ChangeSource::Programmatic,
    );
    let edit = tree.drain_actions().next().unwrap();
    let deferred = pool.guard_action(&tree, &store, edit.clone()).unwrap();
    assert!(
        pool.validate_action(&tree, pool.guard_action(&tree, &store, edit).unwrap())
            .is_some()
    );

    let bad_label = [UiValue::Bool(false)];
    assert!(matches!(
        pool.reconcile_authoritative(
            &mut tree,
            &mut store,
            container,
            [(2, &charlie[..]), (1, &bad_label[..])]
        ),
        Err(VirtualRowPoolError::InvalidValue(_))
    ));
    assert_eq!(tree.children(container), [first_root, second_root]);
    assert_eq!(
        store.get(pool.row_path(&2, "label").unwrap()),
        Some(&bravo[0])
    );
    assert_eq!(store.get(draft), Some(&"Edited".into()));
    assert!(pool.accepts_slot_token_in(&tree, first_token));

    pool.reconcile_authoritative(
        &mut tree,
        &mut store,
        container,
        [(2, &bravo[..]), (1, &charlie[..])],
    )
    .unwrap();
    assert_eq!(tree.children(container), [second_root, first_root]);
    assert_eq!(store.get(first_label), Some(&charlie[0]));
    assert_eq!(store.get(draft), Some(&"Edited".into()));
    assert!(pool.accepts_slot_token_in(&tree, first_token));

    let occupant = tree.occupant_id(first_node).unwrap();
    let host_path = store.path("host.value");
    assert!(store.set(host_path, 4.0.into()));
    let tx = TransactionId::allocate();
    let surface = tree.surface_origin(container);
    let queue = |tree: &mut UiTree, tx, phase, delta, began_session| {
        let mut proposal = CoreEditProposal::relative(
            tx,
            phase,
            delta,
            ChangeReason::Drag,
            SeatId::PRIMARY,
            surface,
        )
        .with_occupant(occupant);
        proposal.writer = Some(WriterAuthority::HostPath(host_path));
        assert!(tree.queue_path_proposal(
            occupant,
            host_path,
            None,
            ChangeSource::Mouse,
            proposal,
            began_session,
        ));
    };
    queue(&mut tree, tx, EditPhase::Begin, 0.0, false);
    let published = store.publish_frame(&mut tree, []).unwrap();
    let [begin] = published.actions.as_slice() else {
        panic!("expected one Begin: {published:?}");
    };
    assert_eq!(begin.edit_phase(), Some(EditPhase::Begin));
    assert_eq!(begin.occupant, Some(occupant));
    assert_eq!(begin.writer, Some(WriterAuthority::HostPath(host_path)));

    queue(&mut tree, tx, EditPhase::Commit, 1.0, true);
    queue(
        &mut tree,
        TransactionId::allocate(),
        EditPhase::Commit,
        2.0,
        false,
    );
    tree.set_click_action(first_node, Some(ActionId(1)));
    assert!(tree.trigger(first_node, &EventKind::Click, ChangeSource::Mouse));
    assert_eq!(tree.pending_actions().len(), 3);

    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [(2, &bravo[..]), (3, &alpha[..])],
    )
    .unwrap();
    let published = store.publish_frame(&mut tree, []).unwrap();
    let [cancel] = published.actions.as_slice() else {
        panic!("expected one Cancel: {published:?}");
    };
    assert!(matches!(cancel.action,
        UiAction::SetPath { source, path, tx: actual, phase: EditPhase::Cancel, mode: EditMode::RelativeDelta(delta), .. }
        if (source, path, actual, delta) == (first_node, host_path, tx, 0.0)
    ));
    assert_eq!(cancel.occupant, Some(occupant));
    assert_eq!(cancel.writer, Some(WriterAuthority::HostPath(host_path)));
    assert!(cancel.is_deliverable_in(&tree));
    assert!(!occupant.is_live_in(&tree));
    assert_eq!(store.get(host_path), Some(&4.0.into()));
    assert!(
        store
            .publish_frame(&mut tree, [])
            .unwrap()
            .actions
            .is_empty()
    );
    assert_eq!(pool.resident_slots(), 2);
    assert_eq!(pool.row_mount(&3).unwrap().root(), first_root);
    assert_eq!(tree.children(first_root), [first_node]);
    assert_eq!(pool.row_path(&3, "label"), Some(first_label));
    assert_eq!(store.get(first_label), Some(&alpha[0]));
    assert_eq!(store.get(draft), Some(&"initial".into()));
    assert!(pool.accepts_slot_token_in(&tree, second_token));
    assert!(!pool.accepts_slot_token_in(&tree, first_token));
    assert!(!pool.set_guarded(&tree, &mut store, first_token, first_label, "Late".into()));
    assert!(pool.validate_action(&tree, deferred).is_none());
    let recycled = pool.slot_token(&3).unwrap();
    pool.reconcile(&mut tree, &mut store, container, [(2, &bravo[..])])
        .unwrap();
    assert!(!pool.accepts_slot_token_in(&tree, recycled));
    assert_eq!(pool.resident_slots(), 2);
    pool.unmount(&mut tree, &mut store).unwrap();
    assert!(tree.children(container).is_empty());
}

#[test]
fn pooled_row_recycling_revokes_the_old_occupant() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let module = module(ROWS, Default::default());
    let mut pool = VirtualRowPool::new(module, "Selected", 1, ["selected"]);
    pool.reconcile(&mut tree, &mut store, root, [("old", &[true.into()][..])])
        .unwrap();
    let old = pool.slot_token(&"old").unwrap();
    let path = pool.row_path(&"old", "selected").unwrap();
    assert_eq!(store.get(path), Some(&true.into()));
    pool.reconcile(&mut tree, &mut store, root, [("new", &[false.into()][..])])
        .unwrap();
    let new = pool.slot_token(&"new").unwrap();
    assert_eq!(old.occupant().node, new.occupant().node);
    assert!(!pool.accepts_slot_token_in(&tree, old));
    assert!(pool.accepts_slot_token_in(&tree, new));
    assert_eq!(pool.row_path(&"new", "selected"), Some(path));
    assert_eq!(store.get(path), Some(&false.into()));
    pool.reconcile(&mut tree, &mut store, root, std::iter::empty())
        .unwrap();
    assert!(!pool.accepts_slot_token_in(&tree, new));
}

#[test]
fn invalid_first_row_leaves_no_resident_slot() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut pool = VirtualRowPool::new(
        module(ROWS, Default::default()),
        "SelectedByDefault",
        1,
        ["selected"],
    );
    assert!(matches!(
        pool.reconcile(&mut tree, &mut store, root, [("bad", &["invalid".into()][..])]),
        Err(VirtualRowPoolError::InvalidValue(field)) if field == "selected"
    ));
    assert_eq!(pool.resident_slots(), 0);
    assert!(tree.children(root).is_empty());
    pool.reconcile(
        &mut tree,
        &mut store,
        root,
        [("valid", &[false.into()][..])],
    )
    .unwrap();
    let path = pool.row_path(&"valid", "selected").unwrap();
    assert_eq!(store.get(path), Some(&false.into()));
}

#[test]
fn recycled_row_sources_are_excluded_from_capture_and_hydration() {
    let module = module(ROWS, Default::default());
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let root = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut pool = VirtualRowPool::new(module, "Snapshot", 1, ["title"]);
    pool.reconcile(
        &mut tree,
        &mut store,
        root,
        [("first", &["old row".into()][..])],
    )
    .unwrap();
    let path = pool.row_path(&"first", "title").unwrap();
    assert_eq!(store.get(path), Some(&"old row".into()));
    let captured = store.snapshot();
    assert_eq!(store.resolve_path(path), None);
    let name = pool
        .row_mount(&"first")
        .unwrap()
        .namespace()
        .qualify("title");
    let incoming: DataSnapshot = serde_json::from_value(serde_json::json!({ "paths": {
        name.as_str(): { "origin": "MountedLocal", "value": UiValue::from("saved under the same name") }
    } })).unwrap();

    pool.reconcile(
        &mut tree,
        &mut store,
        root,
        [("second", &["new row".into()][..])],
    )
    .unwrap();
    assert_eq!(pool.row_path(&"second", "title"), Some(path));
    assert_eq!(store.hydrate(&incoming), 0);
    assert_eq!(store.get(path), Some(&"new row".into()));
    assert_eq!(captured, DataSnapshot::default());
}
