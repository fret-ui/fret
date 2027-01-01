//! Differential checks against the ordinary full-row candidate walk.
use super::*;
use rustc_hash::FxHashMap;

const PAGES: &str = r#"
extern readonly overview: Bool
export component Main() {
    col &table {
        if overview {
            button &action(focusable: true, w: 60px, h: 24px)
            col {
                text("Orders")
                for order in items key order { OrderItem(order: order) }
                text("End of orders")
            }
        } else {
            col {
                for msg in items key msg { MessageCard(msg: msg); text("Sent") }
                text("End of messages")
            }
        }
        text("Footer")
    }
}"#;

fn identities(v: &View) -> FxHashMap<NodeId, u64> {
    v.mount
        .bundle
        .nodes
        .iter()
        .map(|n| (n.node, n.identity.reload))
        .chain([(v.mount.root(), 0)])
        .collect()
}

// Retirement can recycle Core slots before admitting a tail. Compare each
// delta set by authored identity, including the ids that just went away.
fn delta(v: &mut View, mut ids: FxHashMap<NodeId, u64>) -> [Vec<u64>; 7] {
    ids.extend(identities(v));
    let d = v.mount.take_delta(&mut v.store);
    [
        d.spawned,
        d.props_changed,
        d.removed,
        d.sessions_reset,
        d.parts_changed,
        d.reordered,
        d.dirty_parents,
    ]
    .map(|nodes| {
        let mut keys: Vec<_> = nodes.iter().map(|n| ids[n]).collect();
        keys.sort_unstable();
        keys
    })
}

fn switch(v: &mut View, page: bool, force: bool, eager: bool) -> [Vec<u64>; 7] {
    let before = identities(v);
    let path = v.store.path("overview");
    assert!(v.store.set(path, page.into()));
    let prepared = v
        .mount
        .prepare_structure(
            &mut v.tree,
            &mut v.store,
            None,
            None,
            BundleReconcile {
                force,
                retained_output: Some(&|_, _| None),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    let ReloadPayload::Staged { candidate, staging } = &prepared.payload else {
        panic!("expected a page edit")
    };
    assert_eq!(prepared.plan.scoped.is_some(), !force);
    let width = if page { 6 } else { 5 };
    let staged = candidate
        .bundle
        .nodes
        .iter()
        .filter(|n| n.keyed_row)
        .count();
    assert_eq!(staged, if eager { 500 * width } else { width });
    assert_eq!(staging.len(), candidate.bundle.nodes.len() + 1);
    assert!(staging.len() <= staged + 8);
    assert_eq!(
        candidate.expanded_counts().0,
        candidate.bundle.nodes.len() - staged + 500 * width
    );
    let mut buttons = 0;
    prepared.prepare_controllers(
        &v.mount,
        None,
        &mut v.store,
        &Default::default(),
        |_, c, _| {
            if c.tag() == "button" {
                buttons += 1;
            }
        },
    );
    assert_eq!(buttons, usize::from(page));
    v.mount
        .publish_reconciliation(*prepared, &mut v.tree, &mut v.store)
        .unwrap();
    let scope = v
        .mount
        .bundle
        .scopes
        .iter()
        .find(|s| s.keyed.is_some())
        .unwrap();
    assert_eq!(scope.members.nodes.len(), 500 * width);
    assert_eq!(scope.members.frames.len(), 1000);
    assert_eq!(
        scope.keyed.as_ref().unwrap().roots().count(),
        if page { 500 } else { 1000 }
    );
    assert_eq!(scope.deferred_counts(), (0, 0));
    delta(v, before)
}

#[test]
fn mixed_page_deltas_reactivity_and_presentation_match_eager_rows() {
    let source = format!("{ROWS}{PAGES}");
    let bundle = FretBundle::compile_single_module(&source).unwrap();
    let edited = FretBundle::compile_single_module(&source.replace("#6b7280", "#cc3344")).unwrap();
    let all: Vec<_> = (0..500).collect();
    let filtered: Vec<_> = (0..500).step_by(2).collect();
    let sorted: Vec<_> = filtered.iter().copied().rev().collect();
    for force in [false, true] {
        let make = || View::with_flags(&bundle, &all, true, &[("overview", false)]);
        let (mut fast, mut eager) = (make(), make());
        // The unattached observer visits every display site. An attached
        // controller keeps its checkpoint even across a public delta drain.
        fast.mount.checkpoint_controls();
        for v in [&mut fast, &mut eager] {
            let _ = v.mount.take_delta(&mut v.store);
        }
        for page in [true, false, true] {
            assert_eq!(
                switch(&mut fast, page, force, false),
                switch(&mut eager, page, force, true)
            );
            fast.check(&mut eager);
        }
        for v in [&mut fast, &mut eager] {
            let paths = [v.path, v.store.path("overview")];
            let options = BundleMountOptions::default()
                .with_extern_paths(&paths)
                .with(|o| o.capture_properties = true);
            let plan = v
                .mount
                .prepare_presentation_reload(&edited, "Main", &v.tree, &v.store, options)
                .unwrap();
            v.mount
                .publish_presentation_reload(plan, &mut v.tree, &mut v.store)
                .unwrap();
        }
        fast.check(&mut eager);
        for items in [&[][..], &all, &filtered, &sorted, &all] {
            let update = |v: &mut View| {
                let before = identities(v);
                assert!(v.store.set(v.path, int_items(items)));
                v.flush();
                delta(v, before)
            };
            assert_eq!(update(&mut fast), update(&mut eager));
            fast.check(&mut eager);
        }
    }
}

#[test]
fn unproven_rows_and_duplicate_ordinals_keep_full_staging() {
    for body in [
        "if n == 2 { text(\"Special\") } else { row }",
        "row { on click => set chosen = n }",
        "button(focusable: true)",
        "text_input(w: 50px)",
        "for m in items key m { text(f\"{m}\") }",
        "text(f\"{n}\", selectable: n == 2)",
        "text(f\"{n}\")",
    ] {
        let source = r#"@fret(1)
extern readonly items: List<Int>
extern readonly show: Bool
component Item(n: Int) {
    BODY
}
export component Main() {
    col &table { if show { for n in items key n { Item(n: n) } } }
}"#
        .replace("BODY", body);
        let source = if body.contains("on click") {
            // Keep the component stateless so the event is the only blocker.
            source.replace(
                "extern readonly show: Bool",
                "extern readonly show: Bool\nstate chosen: Int = 0",
            )
        } else {
            source
        };
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let ids = if body == "text(f\"{n}\")" {
            [1, 2, 2]
        } else {
            [1, 2, 3]
        };
        let mut v = View::with_flags(&bundle, &ids, true, &[("show", false)]);
        let show = v.store.path("show");
        assert!(v.store.set(show, true.into()));
        let prepared = v
            .mount
            .prepare_structure(&mut v.tree, &mut v.store, None, None, Default::default())
            .unwrap()
            .unwrap();
        let candidate = prepared.candidate().unwrap();
        assert_eq!(
            candidate.expanded_counts().0,
            candidate.bundle.nodes.len(),
            "{body}"
        );
        assert!(
            candidate
                .bundle
                .nodes
                .iter()
                .filter(|n| n.keyed_row)
                .count()
                >= 3,
            "{body}"
        );
        v.mount
            .publish_reconciliation(*prepared, &mut v.tree, &mut v.store)
            .unwrap();
        v.check(&mut View::with_flags(
            &bundle,
            &ids,
            true,
            &[("show", true)],
        ));
    }
}

#[test]
fn last_row_limits_reject_before_publication_and_allow_retry() {
    for (body, resource, limit) in [
        (
            "row { text(f\"{n}\"); frame }",
            MountLimitResource::Nodes,
            1500,
        ),
        ("text(f\"{n}\")", MountLimitResource::Frames, 1000),
    ] {
        let source = r#"@fret(1)
extern readonly items: List<Int>
extern readonly show: Bool
component Item(n: Int) { BODY }
export component Main() {
    col &table { if show { for n in items key n { Item(n: n) } } else { text("Old") } }
}"#
        .replace("BODY", body);
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        for force in [true, false] {
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            let paths = ["items", "show"].map(|name| store.path(name));
            let items: Vec<_> = (0..500).collect();
            assert!(store.set(paths[0], int_items(&items)));
            assert!(store.set(paths[1], false.into()));
            let mut mount = bundle
                .mount(
                    "Main",
                    &mut tree,
                    &mut store,
                    BundleMountOptions::default()
                        .with_extern_paths(&paths)
                        .with_max_mount_nodes(limit),
                )
                .unwrap();
            let parent = mount.named_node("table").unwrap();
            let old = tree.children(parent)[0];
            let before = (
                tree.len(),
                mount.bundle.nodes.len(),
                mount.bundle.instances.len(),
                mount.structure_generation(),
            );
            let _ = mount.take_delta(&mut store);
            assert!(store.set(paths[1], true.into()));
            let opts = BundleReconcile {
                force,
                admission: ReconcileAdmission::Deferred,
                ..Default::default()
            };
            let result = mount
                .prepare_structure(&mut tree, &mut store, None, None, opts)
                .and_then(|plan| {
                    let mut plan = plan.unwrap();
                    assert!(plan.candidate().unwrap().bundle.nodes.len() <= 4);
                    mount.admit_mount_reconciliation(
                        &mut tree,
                        &mut store,
                        &mut plan,
                        ReconcileAdmission::Standalone,
                    )
                });
            assert!(
                matches!(result, Err(BundleError::MountLimit {resource: hit, attempted, limit: cap}) if hit == resource && cap == limit && attempted == limit + 1),
                "{result:?}"
            );
            assert_eq!(
                before,
                (
                    tree.len(),
                    mount.bundle.nodes.len(),
                    mount.bundle.instances.len(),
                    mount.structure_generation()
                )
            );
            assert_eq!(tree.children(parent), [old]);
            assert_eq!(tree.text_content(old).unwrap().as_str(), "Old");
            assert_eq!(mount.take_delta(&mut store), Default::default());
            assert!(store.set(paths[0], int_items(&items[..499])));
            mount.flush(&mut tree, &mut store).unwrap();
            assert_eq!(tree.children(parent).len(), 499);
        }
    }
}

#[test]
fn changed_prototype_match_is_rejected_before_retirement() {
    let bundle = FretBundle::compile_single_module(&format!("{ROWS}{PAGES}")).unwrap();
    for force in [false, true] {
        let mut v = View::with_flags(&bundle, &[1, 2, 3], true, &[("overview", false)]);
        let old = identities(&v);
        let generation = v.mount.structure_generation();
        let _ = v.mount.take_delta(&mut v.store);
        let path = v.store.path("overview");
        assert!(v.store.set(path, true.into()));
        let mut prepared = v
            .mount
            .prepare_structure(
                &mut v.tree,
                &mut v.store,
                None,
                None,
                BundleReconcile {
                    force,
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        let candidate = prepared.candidate().unwrap();
        let prototype = candidate
            .bundle
            .scopes
            .iter()
            .find(|s| s.deferred_counts().0 != 0)
            .unwrap()
            .members
            .nodes[0];
        prepared.plan.previous[prototype] = Some(0);
        assert!(
            v.mount
                .publish_reconciliation(*prepared, &mut v.tree, &mut v.store)
                .is_err()
        );
        assert_eq!(generation, v.mount.structure_generation());
        assert_eq!(identities(&v), old);
        assert_eq!(v.tree.len(), old.len());
        assert_eq!(v.mount.take_delta(&mut v.store), Default::default());
        v.flush();
        v.check(&mut View::with_flags(
            &bundle,
            &[1, 2, 3],
            true,
            &[("overview", true)],
        ));
    }
}
