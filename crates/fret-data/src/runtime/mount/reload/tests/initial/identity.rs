//! Compare both lexical keys in tree order, independent of arena slot reuse.
use super::*;
use crate::runtime::mount::identity::{FRAME_HASHES, NODE_HASHES, SiteIdentity, TEXT_HASHES};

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
