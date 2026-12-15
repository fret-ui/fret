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
    let first_text = tree.children(first.occupant().node)[0];
    let second_text = tree.children(second.occupant().node)[0];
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
        let row = tree.children(token.occupant().node)[0];
        let button = tree.children(row)[0];
        if previous.is_none() {
            tree.set_focus_scope(
                row,
                Some(FocusScope {
                    trap: true,
                    trap_pointer: true,
                    remember_last: true,
                    ..Default::default()
                }),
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
