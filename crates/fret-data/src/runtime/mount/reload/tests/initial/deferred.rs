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
        .map(|n| (n.node, n.reload_identity(&v.mount.bundle)))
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
                allows_deferred_display_staging: !eager,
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
fn row_call_and_primitive_identities_match_full_walk_after_switch_and_restore() {
    let bundle = FretBundle::compile_single_module(&format!("{ROWS}{PAGES}")).unwrap();
    let all: Vec<_> = (0..500).collect();
    let make = |page| View::with_flags(&bundle, &all, false, &[("overview", page)]);
    let identities = |v: &View| {
        let b = &v.mount.bundle;
        // Slot reuse changes arena order. Each page has one loop whose
        // members list the row frame before its component calls.
        let table = v.mount.named_node("table").unwrap();
        let entry = b.nodes[v.mount.node_index(table).unwrap()].instance;
        let scope = b.scopes.iter().find(|s| s.keyed.is_some()).unwrap();
        let frames: Vec<_> = std::iter::once(entry)
            .chain(scope.members.frames.iter().copied())
            .map(|i| (b.instances[i].owner, b.instances[i].identity))
            .collect();
        assert_eq!(frames.len(), b.instances.live_len());

        // Compare each primitive and its owning frame in live tree preorder.
        let mut nodes = Vec::new();
        let mut pending = vec![table];
        while let Some(id) = pending.pop() {
            let node = &b.nodes[v.mount.node_index(id).unwrap()];
            nodes.push((
                node.record,
                node.identity(b),
                b.instances[node.instance].identity,
            ));
            pending.extend(v.tree.children(id).iter().rev().copied());
        }
        assert_eq!(nodes.len(), b.nodes.live_len());
        (frames, nodes)
    };
    let mut fast = make(false);
    for page in [false, true] {
        if page {
            switch(&mut fast, page, false, false);
        }
        // Disabling the cold batch forces Build::walk for every row.
        let (full, _) = traced(true, || make(page));
        let expected = identities(&full);
        assert_eq!(identities(&fast), expected);
        for items in [&all[470..], &all[..]] {
            assert!(fast.store.set(fast.path, int_items(items)));
            fast.flush();
        }
        assert_eq!(identities(&fast), expected);
    }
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
        // The observer capability alone controls which candidates it sees.
        fast.mount.checkpoint_controls();
        eager.mount.checkpoint_controls();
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

const TOGGLE: &str = r#"@fret(1)
extern readonly items: List<Int>
extern readonly show: Bool
export component Main() {
    col &table { if show { for n in items key n { row { text(f"{n}") } } } }
}"#;

#[test]
fn current_observer_controls_display_staging_after_checkpoint() {
    use crate::patch::{ControllerCandidate, ControllerProjections, MountPublication};

    struct Observer {
        force: bool,
        tags: Vec<String>,
        rows: usize,
    }
    impl MountPublication for Observer {
        fn pending(&self, _: &UiTree, _: &DataStore, _: &MountedBundle) -> bool {
            self.force
        }
        fn prepare(
            &mut self,
            _: &UiTree,
            _: &mut DataStore,
            _: &MountedBundle,
            candidate: ControllerCandidate<'_>,
            edits: &mut ControllerProjections<'_>,
        ) {
            self.tags.push(candidate.tag().to_owned());
            if candidate.tag() == "row" {
                self.rows += 1;
                if self.rows == 2 {
                    edits.children_mounted(false);
                }
            }
        }
    }
    let bundle = FretBundle::compile_single_module(TOGGLE).unwrap();
    for force in [false, true] {
        let mut v = View::with_flags(&bundle, &[1, 2, 3], true, &[("show", false)]);
        v.mount.checkpoint_controls();
        let show = v.store.path("show");
        let mut observer = Observer {
            force,
            tags: Vec::new(),
            rows: 0,
        };
        v.store
            .try_publish_projection_flush_with(
                &mut v.tree,
                [&mut v.mount],
                |store| {
                    assert!(store.set(show, true.into()));
                    Ok(())
                },
                &mut observer,
            )
            .unwrap();
        // The first pass visits every row. The override then forces settlement.
        assert_eq!(observer.tags[0], if force { "col" } else { "row" });
        let start = usize::from(force);
        assert_eq!(
            observer.tags[start..start + 6],
            ["row", "text", "row", "text", "row", "text"]
        );
        assert_eq!(observer.rows, 6);
        let table = v.mount.named_node("table").unwrap();
        let rows = v.tree.children(table);
        assert_eq!(rows.len(), 3);
        assert!(v.tree.children(rows[1]).is_empty());
        assert_eq!(v.tree.children(rows[2]).len(), 1);
    }
}

#[test]
fn dormant_tail_fits_exact_node_and_frame_budgets() {
    // Two nested calls per child isolate the frame limit. Even seven nodes
    // fit that budget, but ten frames would exceed it without dormancy.
    let calls = TOGGLE.replace(r#"text(f"{n}")"#, "Label(n: n)").replace(
        "export component",
        r#"component Inner(n: Int) { text(f"{n}") }
component Label(n: Int) { Inner(n: n) }
export component"#,
    );
    for (source, limit, frames) in [(TOGGLE, 6, 4), (calls.as_str(), 8, 8)] {
        let bundle = FretBundle::compile_single_module(source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths = [store.path("items"), store.path("show")];
        assert!(store.set(paths[0], int_items(&[1, 2])));
        assert!(store.set(paths[1], true.into()));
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
        let table = mount.named_node("table").unwrap();
        assert!(mount.stage_children_mounted(tree.children(table)[1], false));
        assert!(store.set(paths[1], false.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(tree.children(table).is_empty());
        assert!(store.set(paths[0], int_items(&[1, 2, 3])));
        assert!(store.set(paths[1], true.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.bundle.nodes.live_len(), 6);
        assert_eq!(mount.bundle.instances.live_len(), frames);
        let [one, two, three] = tree.children(table).try_into().unwrap();
        assert_eq!(tree.children(one).len(), 1);
        assert!(tree.children(two).is_empty());
        assert_eq!(tree.children(three).len(), 1);
    }
}

#[test]
fn filtered_page_releases_private_vacancies_only_when_leaving() {
    // Give the loop its own parent so filtering uses its private row pool.
    let source = r#"@fret(1)
extern readonly items: List<Int>
extern readonly show: Bool
export component Main() {
    col &table { if show { col { for n in items key n { text(f"{n}") } } } }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let items: Vec<_> = (0..10_000).collect();
    let mut v = View::with_flags(&bundle, &items, false, &[("show", true)]);
    let table = v.mount.named_node("table").unwrap();
    let show = v.store.path("show");
    assert!(v.store.set(v.path, int_items(&[])));
    v.flush();
    assert!(v.tree.children(v.tree.children(table)[0]).is_empty());
    let idle = |mount: &MountedBundle| {
        [
            mount
                .bundle
                .nodes
                .idle_page_capacities()
                .collect::<Vec<_>>(),
            mount.bundle.instances.idle_page_capacities().collect(),
        ]
    };
    let warm = idle(&v.mount);
    for pages in &warm {
        assert!(!pages.is_empty() && pages.iter().all(|&c| c > 0));
    }
    assert!(v.mount.bundle.free.nodes.is_empty());
    assert!(v.mount.bundle.free.frames.is_empty());
    assert!(v.store.set(show, false.into()));
    v.flush();
    for (pages, old) in idle(&v.mount).iter().zip(warm) {
        assert_eq!(pages.len(), old.len());
        assert!(pages.iter().all(|&c| c == 0));
    }
    assert!(v.store.set(v.path, int_items(&items)));
    assert!(v.store.set(show, true.into()));
    v.flush();
    let rows = v.tree.children(v.tree.children(table)[0]);
    assert_eq!(rows.len(), items.len());
    assert_eq!(
        v.tree.text_content(rows[items.len() - 1]).unwrap().as_str(),
        "9999"
    );
}

#[test]
fn shared_parent_indexes_and_merges_once_in_authored_order() {
    // Keep an earlier event site in the same candidate. It must not disqualify
    // either of the following display prototypes.
    let source = r#"@fret(1)
extern readonly items: List<Int>
extern readonly show: Bool
export component Main() {
    state chosen: Int = 0
    col &table {
        if show {
            text("Header") { on click => set chosen = 1 }
            for a in items key a { text(f"A{a}") }
            text("Mid")
            for b in items key b + 100 { text(f"B{b}"); text("!") }
            text("Footer")
        } else {
            for c in items key c + 200 { text(f"C{c}") }
            for d in items key d + 300 { text(f"D{d}") }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    for force in [false, true] {
        let mut v = View::with_flags(&bundle, &[1, 2, 3], true, &[("show", false)]);
        let show = v.store.path("show");
        assert!(v.store.set(show, true.into()));
        LOOP_INDEX_BUILDS.set(0);
        DISPLAY_ORDER_MERGES.set(0);
        let prepared = v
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
        assert_eq!(prepared.plan.scoped.is_some(), !force);
        assert_eq!(
            prepared
                .candidate()
                .unwrap()
                .bundle
                .scopes
                .iter()
                .filter(|s| s.deferred_counts().0 != 0)
                .count(),
            2
        );
        assert_eq!(LOOP_INDEX_BUILDS.get(), usize::from(force));
        v.mount
            .publish_reconciliation(*prepared, &mut v.tree, &mut v.store)
            .unwrap();
        assert_eq!(DISPLAY_ORDER_MERGES.get(), 1);
        let table = v.mount.named_node("table").unwrap();
        let labels = |v: &View| {
            v.tree
                .children(table)
                .iter()
                .map(|&id| v.tree.text_content(id).unwrap().as_str().to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(&v),
            [
                "Header", "A1", "A2", "A3", "Mid", "B1", "!", "B2", "!", "B3", "!", "Footer"
            ]
        );
        // Exercise the shifted boundaries again after both loops are empty.
        assert!(v.store.set(v.path, int_items(&[])));
        v.flush();
        assert_eq!(labels(&v), ["Header", "Mid", "Footer"]);
        assert!(v.store.set(v.path, int_items(&[3, 1])));
        v.flush();
        assert_eq!(
            labels(&v),
            ["Header", "A3", "A1", "Mid", "B3", "!", "B1", "!", "Footer"]
        );
    }
}

#[test]
fn admission_hook_requires_all_rows_even_with_an_opted_in_publication() {
    use crate::patch::{
        ControllerCandidate, ControllerProjections, MountAdmission, MountDelta, MountPublication,
        ResidentMountCandidate,
    };
    struct Hook;
    impl MountAdmission for Hook {
        fn prepare(
            &mut self,
            _: &UiTree,
            _: &mut DataStore,
            _: &MountedBundle,
            _: &ResidentMountCandidate<'_>,
        ) -> Result<(), crate::BlueprintError> {
            Ok(())
        }
        fn commit(&mut self, _: &mut UiTree, _: &DataStore, _: &MountedBundle, _: &MountDelta) {}
    }
    struct Publication {
        hook: Option<Hook>,
        rows: usize,
    }
    impl MountPublication for Publication {
        fn allows_deferred_display_staging(&self) -> bool {
            true
        }
        fn admission(&mut self, _: &MountedBundle) -> Option<&mut dyn MountAdmission> {
            Some(self.hook.as_mut()?)
        }
        fn prepare(
            &mut self,
            _: &UiTree,
            _: &mut DataStore,
            _: &MountedBundle,
            candidate: ControllerCandidate<'_>,
            _: &mut ControllerProjections<'_>,
        ) {
            self.rows += usize::from(candidate.tag() == "row");
        }
    }
    let bundle = FretBundle::compile_single_module(TOGGLE).unwrap();
    for (hook, expected) in [(None, 1), (Some(Hook), 3)] {
        let mut v = View::with_flags(&bundle, &[1, 2, 3], true, &[("show", false)]);
        let show = v.store.path("show");
        let mut observer = Publication { hook, rows: 0 };
        v.store
            .try_publish_projection_flush_with(
                &mut v.tree,
                [&mut v.mount],
                |store| {
                    assert!(store.set(show, true.into()));
                    Ok(())
                },
                &mut observer,
            )
            .unwrap();
        assert_eq!(observer.rows, expected);
        assert_eq!(
            v.tree.children(v.mount.named_node("table").unwrap()).len(),
            3
        );
    }
}
