//! Compare both lexical keys in tree order, independent of arena slot reuse.
use super::*;
use crate::runtime::mount::{
    identity::{FRAME_HASHES, NODE_HASHES, SiteIdentity, TEXT_HASHES},
    style::DirectPlan,
};

fn hashes() -> [usize; 3] {
    [FRAME_HASHES.take(), NODE_HASHES.take(), TEXT_HASHES.take()]
}

fn preorder(v: &View) -> Vec<(SiteIdentity, SiteIdentity)> {
    let b = &v.mount.bundle;
    let mut ids = Vec::new();
    let mut stack = vec![v.mount.named_node("table").unwrap()];
    while let Some(id) = stack.pop() {
        let n = &b.nodes[v.mount.node_index(id).unwrap()];
        ids.push((b.instances[n.instance].identity, n.identity(b)));
        stack.extend(v.tree.children(id).iter().rev().copied());
    }
    assert_eq!(ids.len(), b.nodes.live_len());
    ids
}

fn eager(bundle: &FretBundle, items: &[i64]) -> View {
    FORCE_CASCADE.set(true);
    let v = View::new(bundle, items, false);
    FORCE_CASCADE.set(false);
    assert!(v.mount.bundle.nodes.iter().all(|n| !n.is_display_site()));
    v
}

#[test]
fn detailed_orders_hash_only_frames_until_observed() {
    const N: usize = 3000;
    let bundle = FretBundle::compile_single_module(&detailed_orders()).unwrap();
    let items: Vec<_> = (1..=N as i64).collect();
    hashes();
    let v = View::new(&bundle, &items, false);
    // One row and one component frame per item. The prototype admission
    // validates each of the two frame identities once more.
    assert_eq!(hashes(), [4 * N + 4, 0, 0]);
    assert_eq!(
        v.mount
            .bundle
            .nodes
            .iter()
            .filter(|n| n.is_display_site())
            .count(),
        13 * N
    );
    assert!(
        v.mount
            .bundle
            .nodes
            .iter()
            .all(|n| n.projected_text_hash.is_none())
    );
    let ids = preorder(&v);
    assert_eq!(hashes(), [0, 26 * N, 0]);
    for (node, &(_, id)) in v.mount.bundle.nodes.iter().zip(&ids) {
        assert_eq!(node.reload_identity(&v.mount.bundle), id.reload);
        assert_eq!(
            node.identity_key(&v.mount.bundle, ReconcileMode::Streaming),
            id.streaming
        );
    }
    assert_eq!(hashes(), [0, 26 * N, 0]);
    let measured = allocation_counter::measure(|| {
        for n in v.mount.bundle.nodes.iter() {
            std::hint::black_box(n.identity(&v.mount.bundle));
        }
    });
    assert_eq!(measured.bytes_total, 0);
    drop(v);
    hashes();
    let full = eager(&bundle, &items);
    assert_eq!(hashes(), [4 * N, 26 * N, 5 * N]);
    assert_eq!(ids, preorder(&full));
}

#[test]
fn keyed_splices_and_duplicate_ordinals_follow_the_eager_walk() {
    let bundle = FretBundle::compile_single_module(&detailed_orders()).unwrap();
    let mut v = View::new(&bundle, &[1, 2], false);
    let unique = [
        &[1, 2, 3][..],
        &[0, 1, 2, 3],
        &[0, 1, 5, 2, 3],
        &[5, 0, 3],
        &[3, 5, 0],
        &[4, 6, 7],
        &[],
        &[2, 1],
        &[],
    ];
    for items in unique {
        hashes();
        assert!(v.store.set(v.path, int_items(items)));
        v.flush();
        assert_eq!(NODE_HASHES.get(), 0, "{items:?}");
        assert_eq!(TEXT_HASHES.get(), 0, "{items:?}");
        assert_eq!(preorder(&v), preorder(&eager(&bundle, items)), "{items:?}");
    }
    for items in [&[3, 3, 1][..], &[3, 1, 3, 3], &[1, 2]] {
        assert!(v.store.set(v.path, int_items(items)));
        v.flush();
        assert_eq!(preorder(&v), preorder(&eager(&bundle, items)), "{items:?}");
    }
}

#[test]
fn deferred_page_admission_needs_no_anonymous_keys() {
    let source = format!(
        r#"{ROWS}
extern readonly overview: Bool
export component Main() {{
    col &table {{
        if overview {{ for n in items key n {{ OrderItem(order: n) }} }}
        else {{ for n in items key n + 100 {{ MessageCard(msg: n) }} }}
    }}
}}"#
    );
    let bundle = FretBundle::compile_single_module(&source).unwrap();
    let items: Vec<_> = (0..32).collect();
    let make = |flag| View::with_flags(&bundle, &items, false, &[("overview", flag)]);
    for force in [false, true] {
        let mut v = make(false);
        for page in [true, false] {
            let path = v.store.path("overview");
            assert!(v.store.set(path, page.into()));
            hashes();
            let plan = v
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
            assert_eq!(plan.plan.scoped.is_some(), !force);
            let candidate = plan.candidate().unwrap();
            assert!(candidate.expanded_counts().0 > candidate.bundle.nodes.len());
            let bytes: usize = candidate
                .bundle
                .scopes
                .iter()
                .map(|s| s.deferred_identity_bytes())
                .sum();
            assert_eq!(bytes, (items.len() - 1) * 2 * 16);
            v.mount
                .publish_reconciliation(*plan, &mut v.tree, &mut v.store)
                .unwrap();
            assert_eq!(NODE_HASHES.get(), 0);
            assert_eq!(TEXT_HASHES.get(), 0);
            let (full, _) = traced(true, || make(page));
            assert_eq!(preorder(&v), preorder(&full));
        }
    }
}

#[test]
fn nested_row_sites_relink_to_their_own_image_and_keep_handles_eager() {
    let source = r#"@fret(1)
extern readonly items: List<Int>
component Item(n: Int) {
    row { text &label(f"ID {n}"); for k in items key k { text(f"{n}/{k}") } }
}
export component Main() { col &table { for n in items key n { Item(n: n) } } }"#;
    let original = FretBundle::compile_single_module(source).unwrap();
    let edited =
        FretBundle::compile_single_module(&source.replace("row {", "row { frame; ")).unwrap();
    let ids = &[2, 4, 5];
    for mode in [ReconcileMode::Reload, ReconcileMode::Streaming] {
        let mut v = View::new(&original, ids, false);
        let table = v.mount.named_node("table").unwrap();
        let label = v.tree.children(v.tree.children(table)[0])[0];
        assert_eq!(preorder(&v), preorder(&eager(&original, ids)));
        let paths = [v.path];
        let plan = v
            .mount
            .prepare_reconciliation(
                &edited,
                "Main",
                (&mut v.tree, &mut v.store),
                BundleMountOptions::default().with_extern_paths(&paths),
                BundleReconcile {
                    mode,
                    ..Default::default()
                },
            )
            .unwrap();
        v.mount
            .publish_reconciliation(*plan, &mut v.tree, &mut v.store)
            .unwrap();
        assert_eq!(v.tree.children(v.tree.children(table)[0])[1], label);
        assert_eq!(preorder(&v), preorder(&eager(&edited, ids)));
        assert!(v.mount.bundle.nodes.iter().any(|n| n.is_display_site()));
        for n in v.mount.bundle.nodes.iter().filter(|n| !n.positional) {
            assert!(!n.is_display_site());
        }
    }
}

#[test]
fn explicit_prior_lookup_before_planning_matches_both_images() {
    let bundle = FretBundle::compile_single_module(&detailed_orders()).unwrap();
    let live = View::new(&bundle, &[2, 1], false);
    let next = View::new(&bundle, &[1, 2], false);
    let expected: rustc_hash::FxHashMap<_, _> = live
        .mount
        .bundle
        .nodes
        .iter()
        .map(|n| (n.reload_identity(&live.mount.bundle), n.node))
        .collect();
    for mode in [
        ReconcileMode::Update,
        ReconcileMode::Reload,
        ReconcileMode::Streaming,
    ] {
        let prior = PriorState::capture(
            &live.mount,
            BundleReconcile {
                mode,
                ..Default::default()
            },
            &live.mount.host.virtual_adapters,
        );
        for node in next.mount.bundle.nodes.iter() {
            let key = node.reload_identity(&next.mount.bundle);
            assert_eq!(
                prior.node_in(&next.mount.bundle, node),
                Some(expected[&key])
            );
            assert_eq!(prior.native_site(&next.mount.bundle, node), Some(key));
        }
    }
}

#[test]
fn pre_plan_prior_lookup_is_order_independent_across_eager_and_lazy_images() {
    let bundle = FretBundle::compile_single_module(&detailed_orders()).unwrap();
    let cases = [
        (View::new(&bundle, &[2, 1], false), eager(&bundle, &[1, 2])),
        (eager(&bundle, &[2, 1]), View::new(&bundle, &[1, 2], false)),
    ];
    for (live, next) in cases {
        let expected: rustc_hash::FxHashMap<_, _> = live
            .mount
            .bundle
            .nodes
            .iter()
            .map(|n| (n.reload_identity(&live.mount.bundle), n.node))
            .collect();
        for mode in [
            ReconcileMode::Update,
            ReconcileMode::Reload,
            ReconcileMode::Streaming,
        ] {
            for reverse in [false, true] {
                let prior = PriorState::capture(
                    &live.mount,
                    BundleReconcile {
                        mode,
                        ..Default::default()
                    },
                    &live.mount.host.virtual_adapters,
                );
                let order: Vec<_> = if reverse {
                    next.mount.bundle.nodes.iter().rev().collect()
                } else {
                    next.mount.bundle.nodes.iter().collect()
                };
                for node in order {
                    let key = node.reload_identity(&next.mount.bundle);
                    assert_eq!(
                        prior.node_in(&next.mount.bundle, node),
                        Some(expected[&key]),
                        "reverse={reverse} tag={}",
                        node.tag
                    );
                    assert_eq!(prior.native_site(&next.mount.bundle, node), Some(key));
                }
            }
        }
    }
}

#[test]
fn pre_plan_prior_lookup_detects_cross_set_duplicate_key_ambiguity() {
    let bundle = FretBundle::compile_single_module(&detailed_orders()).unwrap();
    let mut live = View::new(&bundle, &[1, 2], false);
    let eager_next = eager(&bundle, &[1, 2]);
    let lazy_next = View::new(&bundle, &[1, 2], false);

    let display_texts: Vec<usize> = live
        .mount
        .bundle
        .nodes
        .indexed()
        .filter_map(|(i, n)| (n.keyed_row && n.is_display_site() && n.tag == "text").then_some(i))
        .collect();
    let row0_idx = display_texts[0];
    let dup_id = live.mount.bundle.nodes[row0_idx].identity(&live.mount.bundle);
    let row0_instance = live.mount.bundle.nodes[row0_idx].instance;
    let row1_idx = *display_texts
        .iter()
        .find(|&&i| live.mount.bundle.nodes[i].instance != row0_instance)
        .unwrap();
    let untouched_idx = *display_texts
        .iter()
        .find(|&&i| i != row0_idx && i != row1_idx)
        .unwrap();
    let untouched_key = live.mount.bundle.nodes[untouched_idx].reload_identity(&live.mount.bundle);
    let untouched_node = live.mount.bundle.nodes[untouched_idx].node;

    // Place the same key in both eager (`indices.nodes`) and deferred
    // (`indices.pending_display`) sets to test cross-map ambiguity detection.
    live.mount.bundle.nodes[row1_idx].identity = dup_id.into();
    assert!(live.mount.bundle.nodes[row0_idx].is_display_site());
    assert!(!live.mount.bundle.nodes[row1_idx].is_display_site());

    let eager_dup = eager_next
        .mount
        .bundle
        .nodes
        .iter()
        .find(|n| n.reload_identity(&eager_next.mount.bundle) == dup_id.reload)
        .unwrap();
    let lazy_dup = lazy_next
        .mount
        .bundle
        .nodes
        .iter()
        .find(|n| n.reload_identity(&lazy_next.mount.bundle) == dup_id.reload)
        .unwrap();
    let eager_ok = eager_next
        .mount
        .bundle
        .nodes
        .iter()
        .find(|n| n.reload_identity(&eager_next.mount.bundle) == untouched_key)
        .unwrap();
    assert!(!eager_dup.is_display_site());
    assert!(lazy_dup.is_display_site());

    for eager_first in [true, false] {
        let prior = PriorState::capture(
            &live.mount,
            BundleReconcile {
                mode: ReconcileMode::Update,
                ..Default::default()
            },
            &live.mount.host.virtual_adapters,
        );
        if eager_first {
            assert_eq!(prior.node_in(&eager_next.mount.bundle, eager_dup), None);
            assert_eq!(prior.node_in(&lazy_next.mount.bundle, lazy_dup), None);
        } else {
            assert_eq!(prior.node_in(&lazy_next.mount.bundle, lazy_dup), None);
            assert_eq!(prior.node_in(&eager_next.mount.bundle, eager_dup), None);
        }
        assert_eq!(
            prior.node_in(&eager_next.mount.bundle, eager_ok),
            Some(untouched_node)
        );
    }
}

#[test]
fn insert_display_rows_aligns_display_identity_admission_with_build() {
    let source = format!(
        "{ROWS} export component Main() {{ col &table(w: 800px) {{ for n in items key n {{ OrderItem(order: n) }} }} }}"
    );
    let bundle = FretBundle::compile_single_module(&source).unwrap();
    let mut v = View::new(&bundle, &[1, 2], false);
    assert!(v.mount.bundle.nodes.iter().any(|n| n.is_display_site()));

    assert!(v.store.set(v.path, int_items(&[1, 2, 3, 4])));
    let mut plan = v
        .mount
        .prepare_structure(&mut v.tree, &mut v.store, None, None, Default::default())
        .unwrap()
        .unwrap();
    let ReloadPayload::KeyedLoops(keyed) = &mut plan.payload else {
        panic!("expected display row insertion")
    };
    assert_eq!(keyed.staged_nodes(), 0);
    assert_eq!(keyed.display_slots_mut().2.len(), 12);

    let before_count = v.mount.bundle.nodes.len();
    FORCE_CASCADE.set(true);
    let published = v
        .mount
        .publish_reconciliation(*plan, &mut v.tree, &mut v.store);
    FORCE_CASCADE.set(false);
    published.unwrap();

    // Every row admitted while FORCE_CASCADE is active must materialize
    // canonical identities, matching build.rs admission.
    assert_eq!(v.mount.bundle.nodes.len(), before_count + 12);
    for idx in before_count..v.mount.bundle.nodes.len() {
        assert!(!v.mount.bundle.nodes[idx].is_display_site());
    }
    assert_eq!(preorder(&v), preorder(&eager(&bundle, &[1, 2, 3, 4])));
}

#[test]
fn display_text_skips_hashing_across_direct_updates_row_reuse_and_presentation_reload() {
    // 1. Direct updates (`publish_direct`): anonymous display text skips hashing
    //    and clears `projected_text_hash`; handled non-display text keeps hashing.
    let direct_source = r#"@fret(1)
extern readonly count: Int
export component Main() {
    col &panel {
        text(f"Plain {count}")
    }
}"#;
    let direct_bundle = FretBundle::compile_single_module(direct_source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let count_path = store.path("count");
    assert!(store.set(count_path, 1_i64.into()));
    let mut mount = direct_bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[count_path]),
        )
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let plain_id = tree.children(panel)[0];
    let plain_idx = mount.node_index(plain_id).unwrap();
    assert!(mount.bundle.nodes[plain_idx].is_display_site());
    assert_ne!(mount.display_plan(plain_idx, &tree), DirectPlan::CASCADE);
    assert_ne!(mount.display_plan(plain_idx, &tree), DirectPlan::STATIC);
    assert_eq!(tree.text_content(plain_id).unwrap().as_str(), "Plain 1");
    assert!(mount.bundle.nodes[plain_idx].projected_text_hash.is_none());

    hashes();
    assert!(store.set(count_path, 2_i64.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(TEXT_HASHES.get(), 0);
    assert!(mount.bundle.nodes[plain_idx].projected_text_hash.is_none());
    assert_eq!(tree.text_content(plain_id).unwrap().as_str(), "Plain 2");

    // Non-display handled text on the direct path must still hash and track it.
    let handled_source = r#"@fret(1)
extern readonly count: Int
export component Main() {
    col &panel {
        text &named(f"Named {count}")
    }
}"#;
    let handled_bundle = FretBundle::compile_single_module(handled_source).unwrap();
    let (mut h_tree, mut h_store) = (UiTree::new(), DataStore::new());
    let h_count = h_store.path("count");
    assert!(h_store.set(h_count, 1_i64.into()));
    let mut h_mount = handled_bundle
        .mount(
            "Main",
            &mut h_tree,
            &mut h_store,
            BundleMountOptions::default().with_extern_paths(&[h_count]),
        )
        .unwrap();
    let named_id = h_mount.named_node("named").unwrap();
    let named_idx = h_mount.node_index(named_id).unwrap();
    assert!(!h_mount.bundle.nodes[named_idx].is_display_site());
    assert_ne!(
        h_mount.display_plan(named_idx, &h_tree),
        DirectPlan::CASCADE
    );
    assert_ne!(h_mount.display_plan(named_idx, &h_tree), DirectPlan::STATIC);

    hashes();
    assert!(h_store.set(h_count, 2_i64.into()));
    h_mount.flush(&mut h_tree, &mut h_store).unwrap();
    assert_eq!(TEXT_HASHES.get(), 1);
    assert!(
        h_mount.bundle.nodes[named_idx]
            .projected_text_hash
            .is_some()
    );
    assert_eq!(h_tree.text_content(named_id).unwrap().as_str(), "Named 2");

    // 2. Row reuse (keyed recycle): zero text hashes, cleared hashes, exact text.
    let orders_source = detailed_orders();
    let orders_bundle = FretBundle::compile_single_module(&orders_source).unwrap();
    let mut v = View::new(&orders_bundle, &[1, 2, 3], false);
    hashes();
    assert!(v.store.set(v.path, int_items(&[4, 5, 6])));
    v.flush();
    assert_eq!(TEXT_HASHES.get(), 0);
    assert!(
        v.mount
            .bundle
            .nodes
            .iter()
            .filter(|n| n.is_display_site())
            .all(|n| n.projected_text_hash.is_none())
    );
    let mut cold_reused = eager(&orders_bundle, &[4, 5, 6]);
    v.check(&mut cold_reused);

    // 3. Presentation reload: anonymous display text skips hashing and clears
    //    `projected_text_hash`, while non-display text keeps exact hashing.
    let edited_orders = FretBundle::compile_single_module(
        &orders_source
            .replace(r#"f"ID {order}""#, r#"f"ID {order + 100}""#)
            .replace(r#"f"User {msg}""#, r#"f"User {msg + 100}""#),
    )
    .unwrap();
    let paths = [v.path];
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    hashes();
    let prepared = v
        .mount
        .prepare_presentation_reload(&edited_orders, "Main", &v.tree, &v.store, options)
        .unwrap();
    v.mount
        .publish_presentation_reload(prepared, &mut v.tree, &mut v.store)
        .unwrap();
    assert_eq!(TEXT_HASHES.get(), 0);
    assert!(
        v.mount
            .bundle
            .nodes
            .iter()
            .filter(|n| n.is_display_site())
            .all(|n| n.projected_text_hash.is_none())
    );
    let mut cold_reloaded = eager(&edited_orders, &[4, 5, 6]);
    v.check(&mut cold_reloaded);

    // Verify presentation reload preserves hashing on handled non-display text
    // while skipping hashing on sibling display text.
    let mixed_old = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly count: Int
export component Main() {
    col &panel {
        text(f"Plain {count}")
        text &named(f"Named {count}")
    }
}"#,
    )
    .unwrap();
    let mixed_new = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly count: Int
export component Main() {
    col &panel {
        text(f"Plain {count + 10}")
        text &named(f"Named {count + 10}")
    }
}"#,
    )
    .unwrap();
    let (mut m_tree, mut m_store) = (UiTree::new(), DataStore::new());
    let m_count = m_store.path("count");
    assert!(m_store.set(m_count, 7_i64.into()));
    let m_paths = [m_count];
    let m_options = BundleMountOptions::default().with_extern_paths(&m_paths);
    let mut m_mount = mixed_old
        .mount("Main", &mut m_tree, &mut m_store, m_options)
        .unwrap();
    let m_panel = m_mount.named_node("panel").unwrap();
    let m_plain = m_tree.children(m_panel)[0];
    let m_named = m_mount.named_node("named").unwrap();

    hashes();
    let prepared = m_mount
        .prepare_presentation_reload(&mixed_new, "Main", &m_tree, &m_store, m_options)
        .unwrap();
    m_mount
        .publish_presentation_reload(prepared, &mut m_tree, &mut m_store)
        .unwrap();
    assert_eq!(TEXT_HASHES.get(), 1);
    let m_plain_idx = m_mount.node_index(m_plain).unwrap();
    let m_named_idx = m_mount.node_index(m_named).unwrap();
    assert!(m_mount.bundle.nodes[m_plain_idx].is_display_site());
    assert!(
        m_mount.bundle.nodes[m_plain_idx]
            .projected_text_hash
            .is_none()
    );
    assert!(
        m_mount.bundle.nodes[m_named_idx]
            .projected_text_hash
            .is_some()
    );
    assert_eq!(m_tree.text_content(m_plain).unwrap().as_str(), "Plain 17");
    assert_eq!(m_tree.text_content(m_named).unwrap().as_str(), "Named 17");

    // Verify unbound editor updates continue hashing through the centralized helper.
    let editor_bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly count: Int
export component Main() {
    text_input &editor(text: f"Draft {count}")
}"#,
    )
    .unwrap();
    let (mut e_tree, mut e_store) = (UiTree::new(), DataStore::new());
    let e_count = e_store.path("count");
    assert!(e_store.set(e_count, 7_i64.into()));
    let e_paths = [e_count];
    let mut e_mount = editor_bundle
        .mount(
            "Main",
            &mut e_tree,
            &mut e_store,
            BundleMountOptions::default().with_extern_paths(&e_paths),
        )
        .unwrap();
    let e_editor = e_mount.named_node("editor").unwrap();
    let e_editor_idx = e_mount.node_index(e_editor).unwrap();
    assert!(!e_mount.bundle.nodes[e_editor_idx].is_display_site());

    hashes();
    assert!(e_store.set(e_count, 17_i64.into()));
    e_mount.flush(&mut e_tree, &mut e_store).unwrap();
    assert_eq!(TEXT_HASHES.get(), 1);
    assert!(
        e_mount.bundle.nodes[e_editor_idx]
            .projected_text_hash
            .is_some()
    );
    assert_eq!(e_tree.text_edit(e_editor).unwrap().draft(), "Draft 17");
}
