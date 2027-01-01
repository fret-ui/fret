use fret_core::{NodeKind, NodeStyle, UiTree};
use fret_data::{DataStore, VirtualRowPool, VirtualRowPoolError};

#[test]
fn authoritative_fields_that_change_a_node_key_reject_the_entire_window() {
    let program = fret_data::parse_blueprint(
        r#"@fret(1)
export component Row() {
    state label: String = ""
    state identity: String = ""
    text(label, key: identity)
}
"#,
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let mut pool = VirtualRowPool::new(program, "Row", 2, ["label", "identity"]);
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let container = tree.spawn(NodeKind::Box, NodeStyle::default());
    pool.reconcile_authoritative(
        &mut tree,
        &mut store,
        container,
        [
            (1, &["first".into(), "one".into()][..]),
            (2, &["second".into(), "two".into()][..]),
        ],
    )
    .unwrap();
    let first = pool.slot_token(&1).unwrap();
    let second = pool.slot_token(&2).unwrap();
    let first_text = tree.children(first.occupant().node())[0];
    let second_text = tree.children(second.occupant().node())[0];
    assert!(matches!(
        pool.reconcile_authoritative(
            &mut tree,
            &mut store,
            container,
            [
                (1, &["updated".into(), "one".into()][..]),
                (2, &["updated".into(), "changed-key".into()][..])
            ],
        ),
        Err(VirtualRowPoolError::IncompatibleTemplate)
    ));
    assert_eq!(pool.slot_token(&1), Some(first));
    assert_eq!(pool.slot_token(&2), Some(second));
    assert_eq!(tree.text_content(first_text).unwrap().as_str(), "first");
    assert_eq!(tree.key(second_text), Some("two"));
    assert_eq!(
        store.get(pool.row_path(&1, "label").unwrap()),
        Some(&"first".into())
    );
    assert_eq!(
        store.get(pool.row_path(&2, "identity").unwrap()),
        Some(&"two".into())
    );
}

#[test]
fn a_recycled_row_reinstalls_unchanged_focus_policies_for_the_new_occupant() {
    use fret_core::{
        ScopeKind,
        behaviors::{FocusScope, NavTrap},
    };

    let program = fret_data::parse_blueprint(
        "@fret(1)\nexport component Row() { col @focus(scope: .trap, remember: true) { button } }",
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let container = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut pool = VirtualRowPool::new(program, "Row", 1, std::iter::empty::<&str>());
    let mut previous = None;
    for key in [Some("A"), None, Some("B"), Some("A")] {
        pool.reconcile(
            &mut tree,
            &mut store,
            container,
            key.map(|key| (key, [].as_slice())),
        )
        .unwrap();
        if let Some((_, old_scope)) = previous {
            assert!(tree.scope_record(old_scope).is_none());
        }
        let Some(key) = key else { continue };
        let token = pool.slot_token(&key).unwrap();
        let row = tree.children(token.occupant().node())[0];
        let button = tree.children(row)[0];
        if previous.is_none() {
            tree.set_focus_scope(
                row,
                Some(FocusScope::default().with(|scope| {
                    scope.trap = true;
                    scope.trap_pointer = true;
                    scope.remember_last = true;
                })),
            );
            tree.set_nav_trap(row, NavTrap::VERTICAL);
        }
        let scope = tree
            .scope_tree()
            .scope_for(row, ScopeKind::FocusScope)
            .unwrap();
        let record = tree.scope_record(scope).unwrap();
        if let Some((slot, old_scope)) = previous {
            assert_eq!(row, slot);
            assert_ne!(scope, old_scope);
        }
        assert_eq!(record.occupant, tree.occupant_epoch(row).unwrap());
        assert_eq!(tree.navigation_scope(button), row);
        assert!(record.active);
        assert!(record.policy.traps_tab);
        assert!(record.policy.pointer);
        assert_eq!(record.policy.dir_nav, NavTrap::VERTICAL);
        previous = Some((row, scope));
    }
}

#[test]
fn recycled_row_wipes_secret_editor_slots_retires_edits_and_rejects_secret_row_fields() {
    use fret_data::PathPrivacy;

    // 1. Single-slot multi-key recycling with local secret editor state + park/unpark + reload.
    let source = r#"@fret(1)
export component Row() {
    state label: String = ""
    state pin: String = ""
    col {
        text(label)
        text_input(key: "pin_ed", value <=> pin, secret: true, w: 120dp, h: 32dp)
    }
}
"#;
    let program = fret_data::parse_blueprint(source)
        .unwrap()
        .compile(&[])
        .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let container = tree.spawn(NodeKind::Box, NodeStyle::default());
    let mut pool = VirtualRowPool::new(program.clone(), "Row", 1, ["label"]);

    // Occupant A enters and writes secret data into its local secret slot.
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [("A", &["Alpha".into()][..])],
    )
    .unwrap();
    let slot_a = pool.slot_token(&"A").unwrap();
    let pin_ed = tree
        .find_by_key(slot_a.occupant().node(), "pin_ed")
        .unwrap();
    let pin_path = pool
        .row_mount(&"A")
        .unwrap()
        .node_write_binding(pin_ed, "value")
        .unwrap()
        .path();
    assert_eq!(store.privacy(pin_path), Some(PathPrivacy::Secret));
    assert!(store.set_secret_str(pin_path, "secret-alpha-123"));
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [("A", &["Alpha".into()][..])],
    )
    .unwrap();
    assert_eq!(tree.text_edit(pin_ed).unwrap().draft(), "secret-alpha-123");

    // Failed Phase A (exceeds capacity 1) must roll back cleanly without wiping occupant A's secret!
    assert!(matches!(
        pool.reconcile(
            &mut tree,
            &mut store,
            container,
            [("A", &["Alpha".into()][..]), ("B", &["Beta".into()][..]),],
        ),
        Err(VirtualRowPoolError::Capacity(1))
    ));
    assert_eq!(store.secret_str(pin_path), Some("secret-alpha-123"));
    assert_eq!(tree.text_edit(pin_ed).unwrap().draft(), "secret-alpha-123");

    // Recycle single resident slot from occupant A to occupant B: BOTH DataStore secret slot and UiTree draft wipe to ""!
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [("B", &["Beta".into()][..])],
    )
    .unwrap();
    let slot_b = pool.slot_token(&"B").unwrap();
    let pin_ed_b = tree
        .find_by_key(slot_b.occupant().node(), "pin_ed")
        .unwrap();
    let pin_path_b = pool
        .row_mount(&"B")
        .unwrap()
        .node_write_binding(pin_ed_b, "value")
        .unwrap()
        .path();
    assert_eq!(pin_path_b, pin_path);
    assert_eq!(store.privacy(pin_path_b), Some(PathPrivacy::Secret));
    assert_eq!(store.secret_str(pin_path_b), Some(""));
    assert_eq!(tree.text_edit(pin_ed_b).unwrap().draft(), "");

    // Occupant B writes secret data, then parks (empty window): secret slot wipes immediately!
    assert!(store.set_secret_str(pin_path_b, "secret-beta-456"));
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [("B", &["Beta".into()][..])],
    )
    .unwrap();
    assert_eq!(tree.text_edit(pin_ed_b).unwrap().draft(), "secret-beta-456");

    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        std::iter::empty::<(&str, &[fret_data::UiValue])>(),
    )
    .unwrap();
    assert_eq!(store.secret_str(pin_path_b), Some(""));
    assert_eq!(tree.text_edit(pin_ed_b).unwrap().draft(), "");

    // Unpark occupant C + hot-reload compatible module with secret slot preserved cleanly.
    pool.reconcile(
        &mut tree,
        &mut store,
        container,
        [("C", &["Gamma".into()][..])],
    )
    .unwrap();
    let reloaded = fret_data::parse_blueprint(&source.replace("w: 120dp", "w: 140dp"))
        .unwrap()
        .compile(&[])
        .unwrap();
    pool.reload_module(&mut tree, &mut store, reloaded).unwrap();
    assert_eq!(store.privacy(pin_path_b), Some(PathPrivacy::Secret));
    assert_eq!(store.secret_str(pin_path_b), Some(""));

    // 2. A row template input field targeting a secret state slot must be rejected cleanly with E410.
    let mut bad_pool = VirtualRowPool::new(program, "Row", 1, ["pin"]);
    let mut bad_tree = UiTree::new();
    let mut bad_store = DataStore::new();
    let bad_container = bad_tree.spawn(NodeKind::Box, NodeStyle::default());
    let err = bad_pool
        .reconcile(
            &mut bad_tree,
            &mut bad_store,
            bad_container,
            [("A", &["injected".into()][..])],
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("E410") || err.to_string().contains("secret"),
        "expected clear secret row field rejection, got: {err:?}"
    );
}
