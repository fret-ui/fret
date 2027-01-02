//! Oracle parity and index-bypass ratchets for statically disjoint branch switches.

use super::prior::{NEW_NODE_INDEXES, PRIOR_FRAME_INDEXES, PRIOR_NODE_INDEXES, PRIOR_NODE_PROBES};
use super::*;
use crate::runtime::mount::identity::SiteIdentity;
use fret_core::layout::{LayoutPass, ViewportMetrics};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PriorCounters {
    prior_nodes: usize,
    prior_frames: usize,
    new_nodes: usize,
    probes: usize,
    loop_builds: usize,
}

fn reset_counters() {
    PRIOR_NODE_INDEXES.set(0);
    PRIOR_FRAME_INDEXES.set(0);
    NEW_NODE_INDEXES.set(0);
    PRIOR_NODE_PROBES.set(0);
    LOOP_INDEX_BUILDS.set(0);
}

fn read_counters() -> PriorCounters {
    PriorCounters {
        prior_nodes: PRIOR_NODE_INDEXES.get(),
        prior_frames: PRIOR_FRAME_INDEXES.get(),
        new_nodes: NEW_NODE_INDEXES.get(),
        probes: PRIOR_NODE_PROBES.get(),
        loop_builds: LOOP_INDEX_BUILDS.get(),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct NodeSnapshot {
    tag: String,
    text: Option<String>,
    key: Option<String>,
    opacity_bits: u32,
    frame_id: SiteIdentity,
    node_id: SiteIdentity,
    child_count: usize,
}

fn snapshot_tree(mount: &MountedBundle, tree: &UiTree, root: NodeId) -> Vec<NodeSnapshot> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        let index = mount.node_index(id).expect("live mounted node");
        let retained = &mount.bundle.nodes[index];
        let children = tree.children(id);
        out.push(NodeSnapshot {
            tag: retained.tag.to_string(),
            text: tree.text_content(id).map(|t| t.as_str().to_owned()),
            key: tree.key(id).map(str::to_owned),
            opacity_bits: tree.style(id).map_or(0, |s| s.opacity.to_bits()),
            frame_id: mount.bundle.instances[retained.instance].identity,
            node_id: retained.identity(&mount.bundle),
            child_count: children.len(),
        });
        stack.extend(children.iter().rev().copied());
    }
    out
}

fn int_list(ids: &[i64]) -> UiValue {
    UiValue::List(ids.iter().copied().map(UiValue::I64).collect())
}

fn reconcile_step(
    mount: &mut MountedBundle,
    tree: &mut UiTree,
    store: &mut DataStore,
    force: bool,
) -> (bool, PriorCounters) {
    reset_counters();
    let prepared = mount
        .prepare_structure(
            tree,
            store,
            None,
            None,
            BundleReconcile {
                force,
                ..Default::default()
            },
        )
        .unwrap()
        .expect("structural update expected");
    let scoped = prepared.plan.scoped.is_some();
    let counters = read_counters();
    mount
        .publish_reconciliation(*prepared, tree, store)
        .unwrap();
    (scoped, counters)
}

#[test]
fn if_else_if_else_large_page_switches_bypass_prior_indices_with_oracle_parity() {
    const N: i64 = 3_000;
    let source = r#"@fret(1)
extern readonly page: Int
extern readonly items: List<Int>

component OrderItem(order: Int) {
    row(w: 100%, h: 48px) {
        text(f"Order {order}", selectable: false)
        row {
            text(order % 2 == 0 ? "Paid" : "Open", selectable: false)
        }
        text(f"${order}", selectable: false)
    }
}

component MessageCard(msg: Int) {
    row(w: 100%, pad_y: 12px) {
        col(w: 1fr) {
            text(f"Author {msg}", selectable: false)
            text(f"Body for message {msg}", w: 100%, wrap: true, selectable: false)
        }
    }
}

component AuditEntry(entry: Int) {
    row(w: 100%) {
        text(f"Audit #{entry}", selectable: false)
    }
}

export component Main() {
    col &container {
        if page == 0 {
            col {
                for n in items key n {
                    OrderItem(order: n)
                }
            }
        } else if page == 1 {
            col {
                for n in items key n + 10000 {
                    MessageCard(msg: n)
                }
            }
        } else {
            col {
                for n in items key n + 20000 {
                    AuditEntry(entry: n)
                }
            }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let ids: Vec<i64> = (1..=N).collect();

    let setup = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let page = store.path("page");
        let items = store.path("items");
        assert!(store.set(page, 0i64.into()));
        assert!(store.set(items, int_list(&ids)));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[page, items]),
            )
            .unwrap();
        (mount, tree, store, page)
    };

    let (mut fast, mut fast_tree, mut fast_store, fast_page) = setup();
    let (mut oracle, mut oracle_tree, mut oracle_store, oracle_page) = setup();

    for next_page in [1i64, 2, 0, 2, 1, 0] {
        assert!(fast_store.set(fast_page, next_page.into()));
        assert!(oracle_store.set(oracle_page, next_page.into()));

        let (fast_scoped, fast_counts) =
            reconcile_step(&mut fast, &mut fast_tree, &mut fast_store, false);
        let (oracle_scoped, oracle_counts) =
            reconcile_step(&mut oracle, &mut oracle_tree, &mut oracle_store, true);

        assert!(
            fast_scoped,
            "disjoint switch to page {next_page} must stay scoped"
        );
        assert!(!oracle_scoped);
        assert_eq!(
            fast_counts,
            PriorCounters {
                prior_nodes: 0,
                prior_frames: 0,
                new_nodes: 0,
                probes: 0,
                loop_builds: 0,
            },
            "page {next_page} switch must perform zero PriorIndices / new_indices work"
        );
        assert!(
            oracle_counts.prior_nodes >= N as usize,
            "oracle should index outgoing rows, got {oracle_counts:?}"
        );
        assert!(
            oracle_counts.prior_frames >= (2 * N) as usize,
            "oracle should index outgoing frames, got {oracle_counts:?}"
        );
        assert!(
            oracle_counts.probes >= (2 * N) as usize,
            "oracle should probe PriorIndices across deferred rows, got {oracle_counts:?}"
        );

        let fast_root = fast.named_node("container").unwrap();
        let oracle_root = oracle.named_node("container").unwrap();
        assert_eq!(
            snapshot_tree(&fast, &fast_tree, fast_root),
            snapshot_tree(&oracle, &oracle_tree, oracle_root),
            "tree parity mismatch on page {next_page}"
        );
    }
}

#[test]
fn match_arm_switches_bypass_prior_indices_and_match_oracle() {
    let source = r#"@fret(1)
extern readonly tab: Int
extern readonly items: List<Int>

component RowA(v: Int) { row { text(f"A-{v}", selectable: false) } }
component RowB(v: Int) { row { text(f"B-{v}", selectable: false) } }
component RowC(v: Int) { row { text(f"C-{v}", selectable: false) } }

export component Main() {
    col &root {
        match tab {
            0 => { col { for n in items key n { RowA(v: n) } } }
            1 => { col { for n in items key n { RowB(v: n) } } }
            2 => { col { for n in items key n { RowC(v: n) } } }
            _ => { col { text("Fallback", selectable: false) } }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let ids: Vec<i64> = (0..128).collect();

    let setup = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let tab = store.path("tab");
        let items = store.path("items");
        assert!(store.set(tab, 0i64.into()));
        assert!(store.set(items, int_list(&ids)));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[tab, items]),
            )
            .unwrap();
        (mount, tree, store, tab)
    };

    let (mut fast, mut fast_tree, mut fast_store, fast_tab) = setup();
    let (mut oracle, mut oracle_tree, mut oracle_store, oracle_tab) = setup();

    for next_tab in [1i64, 2, 99, 0, 2, 0] {
        assert!(fast_store.set(fast_tab, next_tab.into()));
        assert!(oracle_store.set(oracle_tab, next_tab.into()));

        let (fast_scoped, fast_counts) =
            reconcile_step(&mut fast, &mut fast_tree, &mut fast_store, false);
        let (_, _) = reconcile_step(&mut oracle, &mut oracle_tree, &mut oracle_store, true);

        assert!(fast_scoped);
        assert_eq!(
            fast_counts,
            PriorCounters {
                prior_nodes: 0,
                prior_frames: 0,
                new_nodes: 0,
                probes: 0,
                loop_builds: 0,
            },
            "match arm switch to {next_tab} must skip PriorIndices"
        );
        let fast_root = fast.named_node("root").unwrap();
        let oracle_root = oracle.named_node("root").unwrap();
        assert_eq!(
            snapshot_tree(&fast, &fast_tree, fast_root),
            snapshot_tree(&oracle, &oracle_tree, oracle_root),
        );
    }
}

#[test]
fn explicit_node_keys_on_both_arms_match_oracle_without_cross_arm_reuse() {
    let source = r#"@fret(1)
extern readonly branch: Bool
export component Main() {
    col &root {
        if branch {
            row(key: "same-key") {
                text("Left", key: "leaf", selectable: false)
            }
        } else {
            row(key: "same-key") {
                text("Right", key: "leaf", selectable: false)
            }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();

    let setup = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let branch = store.path("branch");
        assert!(store.set(branch, true.into()));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[branch]),
            )
            .unwrap();
        (mount, tree, store, branch)
    };

    let (mut fast, mut fast_tree, mut fast_store, fast_branch) = setup();
    let (mut oracle, mut oracle_tree, mut oracle_store, oracle_branch) = setup();

    let fast_before = fast_tree.children(fast.named_node("root").unwrap())[0];
    let oracle_before = oracle_tree.children(oracle.named_node("root").unwrap())[0];

    assert!(fast_store.set(fast_branch, false.into()));
    assert!(oracle_store.set(oracle_branch, false.into()));

    let (fast_scoped, fast_counts) =
        reconcile_step(&mut fast, &mut fast_tree, &mut fast_store, false);
    let (_, _) = reconcile_step(&mut oracle, &mut oracle_tree, &mut oracle_store, true);

    assert!(fast_scoped);
    assert_eq!(
        fast_counts,
        PriorCounters {
            prior_nodes: 0,
            prior_frames: 0,
            new_nodes: 0,
            probes: 0,
            loop_builds: 0,
        }
    );

    let fast_after = fast_tree.children(fast.named_node("root").unwrap())[0];
    let oracle_after = oracle_tree.children(oracle.named_node("root").unwrap())[0];
    // Explicit `key:` does not bridge distinct anonymous ROM sites even in full reconciliation.
    assert_ne!(fast_before, fast_after);
    assert_ne!(oracle_before, oracle_after);
    assert_eq!(
        snapshot_tree(&fast, &fast_tree, fast.named_node("root").unwrap()),
        snapshot_tree(&oracle, &oracle_tree, oracle.named_node("root").unwrap()),
    );
}

#[test]
fn frame_handles_fall_back_conservatively_while_loop_handles_stay_disjoint() {
    let handled_arms_source = r#"@fret(1)
extern readonly branch: Bool

component Counter(label: String) {
    state count: Int = 7
    row {
        text(f"{label}:{count}", selectable: false)
    }
}

export component Main() {
    col &root {
        if branch {
            row &left_box(key: "k") {
                text("A", selectable: false)
            }
            Counter &left_comp(label: "A")
        } else {
            row &right_box(key: "k") {
                text("B", selectable: false)
            }
            Counter &right_comp(label: "B")
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(handled_arms_source).unwrap();
    let setup = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let branch = store.path("branch");
        assert!(store.set(branch, true.into()));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[branch]),
            )
            .unwrap();
        (mount, tree, store, branch)
    };

    let (mut fast, mut fast_tree, mut fast_store, fast_branch) = setup();
    let (mut oracle, mut oracle_tree, mut oracle_store, oracle_branch) = setup();

    assert!(fast.named_node("left_box").is_some());
    assert!(fast_store.set(fast_branch, false.into()));
    assert!(oracle_store.set(oracle_branch, false.into()));

    let (fast_scoped, fast_counts) =
        reconcile_step(&mut fast, &mut fast_tree, &mut fast_store, false);
    let (_, _) = reconcile_step(&mut oracle, &mut oracle_tree, &mut oracle_store, true);

    assert!(fast_scoped);
    assert!(
        fast_counts.prior_nodes > 0,
        "arms with frame-level &handle must conservatively populate PriorIndices"
    );
    assert!(fast.named_node("left_box").is_none());
    assert!(fast.named_node("right_box").is_some());
    assert_eq!(
        snapshot_tree(&fast, &fast_tree, fast.named_node("root").unwrap()),
        snapshot_tree(&oracle, &oracle_tree, oracle.named_node("root").unwrap()),
    );

    // Handles inside `for` loops live in row-scoped frames keyed by distinct loop identities.
    let loop_handle_source = r#"@fret(1)
extern readonly branch: Bool
extern readonly items: List<Int>
export component Main() {
    col &root {
        if branch {
            for n in items key n {
                row &left_row { text(f"L{n}", selectable: false) }
            }
        } else {
            for n in items key n {
                row &right_row { text(f"R{n}", selectable: false) }
            }
        }
    }
}"#;
    let loop_bundle = FretBundle::compile_single_module(loop_handle_source).unwrap();
    let ids = [1, 2, 3, 4];
    let setup_loop = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let branch = store.path("branch");
        let items = store.path("items");
        assert!(store.set(branch, true.into()));
        assert!(store.set(items, int_list(&ids)));
        let mount = loop_bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[branch, items]),
            )
            .unwrap();
        (mount, tree, store, branch)
    };
    let (mut lf, mut lft, mut lfs, lfb) = setup_loop();
    let (mut lo, mut lot, mut los, lob) = setup_loop();
    assert!(lfs.set(lfb, false.into()));
    assert!(los.set(lob, false.into()));
    let (lf_scoped, lf_counts) = reconcile_step(&mut lf, &mut lft, &mut lfs, false);
    let (_, _) = reconcile_step(&mut lo, &mut lot, &mut los, true);
    assert!(lf_scoped);
    assert_eq!(
        lf_counts,
        PriorCounters {
            prior_nodes: 0,
            prior_frames: 0,
            new_nodes: 0,
            probes: 0,
            loop_builds: 0,
        }
    );
    assert_eq!(
        snapshot_tree(&lf, &lft, lf.named_node("root").unwrap()),
        snapshot_tree(&lo, &lot, lo.named_node("root").unwrap()),
    );

    // Same-arm (`outgoing == incoming`) is never reported disjoint by the ROM predicate.
    let owner_id = lf.bundle.instances[0].owner;
    let owner = &lf.bundle.rom.owners[&owner_id];
    let branch = lf.bundle.branches[0];
    let branch_record = branch.selection_key(&lf).1;
    assert!(!owner.has_disjoint_branch_arms(branch_record, branch.selected, branch.selected));
    assert!(owner.has_disjoint_branch_arms(branch_record, branch.selected, rom::NO_REF));
}

#[test]
fn branch_switch_with_row_exit_animation_starts_and_reopens_identically_to_oracle() {
    let source = r#"@fret(1)
extern readonly shown: Bool
keyframes fade_out { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Main() {
    col &root {
        if shown {
            row(w: 100px, h: 40px, bg: #123456)
                @animation(frames: fade_out, track: "leave", duration: 1s, curve: .linear, phase: .exit) {
                text("Exiting", selectable: false)
            }
        } else {
            row(w: 100px, h: 40px, bg: #654321) {
                text("Replacement", selectable: false)
            }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let setup = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let shown = store.path("shown");
        assert!(store.set(shown, true.into()));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[shown]),
            )
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])));
        (mount, tree, store, shown)
    };

    let (mut fast, mut fast_tree, mut fast_store, fast_shown) = setup();
    let (mut oracle, mut oracle_tree, mut oracle_store, oracle_shown) = setup();

    let fast_leaving = fast_tree.children(fast.named_node("root").unwrap())[0];
    let oracle_leaving = oracle_tree.children(oracle.named_node("root").unwrap())[0];

    // Switch true -> false: must start RowExit snapshot on both paths while bypassing PriorIndices.
    assert!(fast_store.set(fast_shown, false.into()));
    assert!(oracle_store.set(oracle_shown, false.into()));
    let (fast_scoped, fast_counts) =
        reconcile_step(&mut fast, &mut fast_tree, &mut fast_store, false);
    let (_, _) = reconcile_step(&mut oracle, &mut oracle_tree, &mut oracle_store, true);
    assert!(fast_scoped);
    assert_eq!(
        fast_counts,
        PriorCounters {
            prior_nodes: 0,
            prior_frames: 0,
            new_nodes: 0,
            probes: 0,
            loop_builds: 0,
        },
        "disjoint exit start must still bypass PriorIndices while detecting live exit motion"
    );
    assert!(fast_tree.is_exiting_snapshot(fast_leaving));
    assert!(oracle_tree.is_exiting_snapshot(oracle_leaving));
    assert_eq!(fast.scratch.row_exits.len(), 1);
    assert_eq!(oracle.scratch.row_exits.len(), 1);

    // Switch false -> true while exit animation is still running: must fall back and reopen exact NodeId.
    assert!(fast_store.set(fast_shown, true.into()));
    assert!(oracle_store.set(oracle_shown, true.into()));
    let (fast_scoped_back, fast_back_counts) =
        reconcile_step(&mut fast, &mut fast_tree, &mut fast_store, false);
    let (_, _) = reconcile_step(&mut oracle, &mut oracle_tree, &mut oracle_store, true);
    assert!(fast_scoped_back);
    assert!(
        fast_back_counts.new_nodes > 0,
        "active row_exits must build new_indices to reopen exiting snapshots"
    );
    assert!(fast.scratch.row_exits.is_empty());
    assert!(oracle.scratch.row_exits.is_empty());
    assert_eq!(
        fast_tree.children(fast.named_node("root").unwrap())[0],
        fast_leaving
    );
    assert_eq!(
        oracle_tree.children(oracle.named_node("root").unwrap())[0],
        oracle_leaving
    );
    assert_eq!(
        snapshot_tree(&fast, &fast_tree, fast.named_node("root").unwrap()),
        snapshot_tree(&oracle, &oracle_tree, oracle.named_node("root").unwrap()),
    );
}

#[test]
fn branch_switches_with_theme_portal_and_focus_match_oracle() {
    // 1. @theme scopes on both arms.
    let theme_source = r#"@fret(1)
tokens Palette as ui { alpha: Ratio = 100% }
extern readonly alt: Bool
export component Main() {
    col &root {
        if alt {
            col @theme(patch: { $ui.alpha: 25% }) {
                text("Alt", opacity: $ui.alpha, selectable: false)
            }
        } else {
            col @theme(patch: { $ui.alpha: 75% }) {
                text("Base", opacity: $ui.alpha, selectable: false)
            }
        }
    }
}"#;
    let theme_bundle = FretBundle::compile_single_module(theme_source).unwrap();
    let setup_theme = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let alt = store.path("alt");
        assert!(store.set(alt, false.into()));
        let mount = theme_bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[alt]),
            )
            .unwrap();
        (mount, tree, store, alt)
    };
    let (mut tf, mut tft, mut tfs, tfa) = setup_theme();
    let (mut to, mut tot, mut tos, toa) = setup_theme();
    for next in [true, false, true] {
        assert!(tfs.set(tfa, next.into()));
        assert!(tos.set(toa, next.into()));
        let (scoped, counts) = reconcile_step(&mut tf, &mut tft, &mut tfs, false);
        let (_, _) = reconcile_step(&mut to, &mut tot, &mut tos, true);
        assert!(
            !scoped,
            "@theme nodes carry lexical styles and must fall back to full reconciliation"
        );
        assert!(counts.prior_nodes > 0);
        assert!(counts.new_nodes > 0);
        assert_eq!(
            snapshot_tree(&tf, &tft, tf.named_node("root").unwrap()),
            snapshot_tree(&to, &tot, to.named_node("root").unwrap()),
        );
    }

    // 2. @portal inside branches (must fall back safely and preserve portal parity).
    let portal_source = r#"@fret(1)
extern readonly alt: Bool
export component Main() {
    stack &host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        if alt {
            frame(w: 20px, h: 20px, open: true) @portal(to: &host)
        } else {
            text("Closed", selectable: false)
        }
    }
}"#;
    let portal_bundle = FretBundle::compile_single_module(portal_source).unwrap();
    let setup_portal = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let alt = store.path("alt");
        assert!(store.set(alt, false.into()));
        let mount = portal_bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[alt]),
            )
            .unwrap();
        (mount, tree, store, alt)
    };
    let (mut pf, mut pft, mut pfs, pfa) = setup_portal();
    let (mut po, mut pot, mut pos, poa) = setup_portal();
    for next in [true, false] {
        assert!(pfs.set(pfa, next.into()));
        assert!(pos.set(poa, next.into()));
        let (scoped, counts) = reconcile_step(&mut pf, &mut pft, &mut pfs, false);
        let (_, _) = reconcile_step(&mut po, &mut pot, &mut pos, true);
        assert!(
            !scoped,
            "@portal branch transitions must fall back to full reconciliation"
        );
        assert!(counts.prior_nodes > 0);
        assert!(counts.new_nodes > 0);
        assert_eq!(
            pft.layers().paint_order().count(),
            pot.layers().paint_order().count()
        );
        assert_eq!(
            snapshot_tree(&pf, &pft, pf.named_node("host").unwrap()),
            snapshot_tree(&po, &pot, po.named_node("host").unwrap()),
        );
    }

    // 3. Focusable control in outgoing arm switches to disjoint arm.
    let focus_source = r#"@fret(1)
extern readonly alt: Bool
export component Main() {
    col &root {
        if alt {
            text_input(w: 120px, h: 28px)
        } else {
            row(focusable: true) {
                text("Inactive", selectable: false)
            }
        }
    }
}"#;
    let focus_bundle = FretBundle::compile_single_module(focus_source).unwrap();
    let setup_focus = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let alt = store.path("alt");
        assert!(store.set(alt, true.into()));
        let mount = focus_bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[alt]),
            )
            .unwrap();
        let input = tree.children(mount.named_node("root").unwrap())[0];
        assert!(tree.set_focus_in(mount.root(), input));
        (mount, tree, store, alt)
    };
    let (mut ff, mut fft, mut ffs, ffa) = setup_focus();
    let (mut fo, mut fot, mut fos, foa) = setup_focus();
    assert!(ffs.set(ffa, false.into()));
    assert!(fos.set(foa, false.into()));
    let (f_scoped, f_counts) = reconcile_step(&mut ff, &mut fft, &mut ffs, false);
    let (_, _) = reconcile_step(&mut fo, &mut fot, &mut fos, true);
    assert!(f_scoped);
    assert_eq!(
        f_counts,
        PriorCounters {
            prior_nodes: 0,
            prior_frames: 0,
            new_nodes: 0,
            probes: 0,
            loop_builds: 0,
        }
    );
    assert_eq!(fft.focused_seats().count(), fot.focused_seats().count());
    assert_eq!(
        snapshot_tree(&ff, &fft, ff.named_node("root").unwrap()),
        snapshot_tree(&fo, &fot, fo.named_node("root").unwrap()),
    );
}

#[test]
fn multi_scope_update_skips_disjoint_branch_while_preserving_sibling_survivors() {
    const N: i64 = 300;
    let source = r#"@fret(1)
extern readonly page: Int
extern readonly header_flag: Bool
extern readonly items: List<Int>
extern readonly badges: List<Int>

component PageRowA(v: Int) { row { text(f"RowA-{v}", selectable: false) } }
component PageRowB(v: Int) { row { text(f"RowB-{v}", selectable: false) } }

export component Main() {
    col &root {
        row &header {
            if header_flag {
                row &banner_a { text("Banner-1", selectable: false) }
            } else {
                row &banner_b { text("Banner-2", selectable: false) }
            }
            for b in badges key b {
                text(f"Badge-{b}", selectable: false)
            }
        }
        col &body {
            if page == 0 {
                col { for n in items key n { PageRowA(v: n) } }
            } else {
                col { for n in items key n + 1000 { PageRowB(v: n) } }
            }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let ids: Vec<i64> = (0..N).collect();
    let setup = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let page = store.path("page");
        let header_flag = store.path("header_flag");
        let items = store.path("items");
        let badges = store.path("badges");
        assert!(store.set(page, 0i64.into()));
        assert!(store.set(header_flag, true.into()));
        assert!(store.set(items, int_list(&ids)));
        assert!(store.set(badges, int_list(&[1, 2, 3])));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[
                    page,
                    header_flag,
                    items,
                    badges,
                ]),
            )
            .unwrap();
        (mount, tree, store, page, header_flag, badges)
    };

    let (mut fast, mut fast_tree, mut fast_store, f_page, f_flag, f_badges) = setup();
    let (mut oracle, mut oracle_tree, mut oracle_store, o_page, o_flag, o_badges) = setup();

    let fast_header = fast.named_node("header").unwrap();
    let fast_badge2_before = fast_tree.children(fast_header)[2];
    let fast_badge3_before = fast_tree.children(fast_header)[3];

    // Mutate all three scopes in one flush:
    // - `page` (300-row disjoint branch) -> must NOT be indexed in PriorIndices
    // - `header_flag` (frame-level handles) -> falls back conservatively
    // - `badges` (non-disjoint keyed loop `[1, 2, 3] -> [2, 3, 4]`) -> [2, 3] MUST survive
    assert!(fast_store.set(f_page, 1i64.into()));
    assert!(fast_store.set(f_flag, false.into()));
    assert!(fast_store.set(f_badges, int_list(&[2, 3, 4])));
    assert!(oracle_store.set(o_page, 1i64.into()));
    assert!(oracle_store.set(o_flag, false.into()));
    assert!(oracle_store.set(o_badges, int_list(&[2, 3, 4])));

    let (fast_scoped, fast_counts) =
        reconcile_step(&mut fast, &mut fast_tree, &mut fast_store, false);
    let (_, oracle_counts) = reconcile_step(&mut oracle, &mut oracle_tree, &mut oracle_store, true);

    assert!(fast_scoped);
    // Sibling non-disjoint loop preserved its surviving row NodeIds and swapped handles cleanly.
    assert!(fast.named_node("banner_a").is_none());
    assert!(fast.named_node("banner_b").is_some());
    let fast_header_children = fast_tree.children(fast_header);
    assert_eq!(fast_header_children[1], fast_badge2_before);
    assert_eq!(fast_header_children[2], fast_badge3_before);

    // Only the tiny sibling scopes (2 banner nodes + 3 badge nodes, 3 badge frames)
    // were indexed in PriorIndices — the 300-row (601-node, 600-frame) disjoint branch
    // was completely skipped!
    assert!(
        fast_counts.prior_nodes <= 10,
        "disjoint branch rows must not enter PriorIndices: {fast_counts:?}"
    );
    assert!(
        fast_counts.prior_frames <= 5,
        "disjoint branch frames must not enter PriorIndices: {fast_counts:?}"
    );
    assert!(
        oracle_counts.prior_nodes >= (2 * N) as usize,
        "oracle indexes full tree: {oracle_counts:?}"
    );
    assert_eq!(
        snapshot_tree(&fast, &fast_tree, fast.named_node("root").unwrap()),
        snapshot_tree(&oracle, &oracle_tree, oracle.named_node("root").unwrap()),
    );
}

#[test]
fn non_deferred_interactive_rows_bypass_prior_and_new_indices_with_oracle_parity() {
    const N: i64 = 1_000;
    let source = r#"@fret(1)
extern readonly page: Int
extern readonly items: List<Int>

export component Main() {
    state picked: Int = 0
    col &root {
        if page == 0 {
            col {
                for n in items key n {
                    row(focusable: true) {
                        on click => set picked = n
                        text(f"Order-{n}", selectable: false)
                    }
                }
            }
        } else {
            col {
                for n in items key n + 5000 {
                    row(focusable: true) {
                        on click => set picked = n
                        text(f"Message-{n}", selectable: false)
                    }
                }
            }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let ids: Vec<i64> = (1..=N).collect();
    let setup = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let page = store.path("page");
        let items = store.path("items");
        assert!(store.set(page, 0i64.into()));
        assert!(store.set(items, int_list(&ids)));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[page, items]),
            )
            .unwrap();
        (mount, tree, store, page)
    };

    let (mut fast, mut fast_tree, mut fast_store, f_page) = setup();
    let (mut oracle, mut oracle_tree, mut oracle_store, o_page) = setup();

    for next_page in [1i64, 0] {
        assert!(fast_store.set(f_page, next_page.into()));
        assert!(oracle_store.set(o_page, next_page.into()));

        let (fast_scoped, fast_counts) =
            reconcile_step(&mut fast, &mut fast_tree, &mut fast_store, false);
        let (_, oracle_counts) =
            reconcile_step(&mut oracle, &mut oracle_tree, &mut oracle_store, true);

        assert!(fast_scoped);
        assert_eq!(
            fast_counts,
            PriorCounters {
                prior_nodes: 0,
                prior_frames: 0,
                new_nodes: 0,
                probes: 0,
                loop_builds: 0,
            },
            "non-deferred interactive disjoint switch must do zero PriorIndices/new_indices work"
        );
        // Oracle materializes and indexes outgoing nodes/frames and probes incoming rows.
        assert!(
            oracle_counts.prior_nodes >= (2 * N) as usize,
            "{oracle_counts:?}"
        );
        assert!(
            oracle_counts.prior_frames >= N as usize,
            "{oracle_counts:?}"
        );
        assert!(oracle_counts.new_nodes >= N as usize, "{oracle_counts:?}");
        assert!(
            oracle_counts.probes >= (2 * N) as usize,
            "{oracle_counts:?}"
        );
        assert_eq!(
            snapshot_tree(&fast, &fast_tree, fast.named_node("root").unwrap()),
            snapshot_tree(&oracle, &oracle_tree, oracle.named_node("root").unwrap()),
        );
    }
}

#[test]
fn duplicate_handle_ancestor_frames_preserve_cross_scope_survivor_state_and_focus() {
    let source = r#"@fret(1)
extern readonly a: Bool
extern readonly b: Bool
extern readonly x1: Bool
extern readonly x2: Bool

component Leaf() {
    state count: Int = 1
    row(focusable: true) {
        on click => set count = count + 1
        text(f"Leaf-{count}", selectable: false)
    }
}

component Inner(x: Bool) {
    col {
        if x {
            Leaf()
        }
    }
}

component Pane(flag: Bool, x: Bool) {
    col {
        if flag {
            Inner(x: x)
        }
    }
}

export component Main() {
    col &root {
        col &left { Pane &dup(flag: a, x: x1) }
        col &right { Pane &dup(flag: b, x: x2) }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let setup = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let a = store.path("a");
        let b = store.path("b");
        let x1 = store.path("x1");
        let x2 = store.path("x2");
        assert!(store.set(a, false.into()));
        assert!(store.set(b, true.into()));
        assert!(store.set(x1, true.into()));
        assert!(store.set(x2, true.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[a, b, x1, x2]),
            )
            .unwrap();
        // Locate Leaf's focusable row inside `right -> Pane -> Inner -> Leaf`.
        let right = mount.named_node("right").unwrap();
        let pane_col = tree.children(right)[0];
        let inner_col = tree.children(pane_col)[0];
        let leaf_row = tree.children(inner_col)[0];
        // Mutate Leaf's local `state count` from 1 -> 2 and focus its row.
        assert!(tree.trigger(
            leaf_row,
            &fret_core::EventKind::Click,
            fret_core::ChangeSource::Mouse,
        ));
        store.publish_frame(&mut tree, [&mut mount]).unwrap();
        assert_eq!(
            tree.text_content(tree.children(leaf_row)[0])
                .map(|t| t.as_str()),
            Some("Leaf-2")
        );
        assert!(tree.set_focus_in(mount.root(), leaf_row));
        (mount, tree, store, a, x2, leaf_row)
    };

    let (mut fast, mut fast_tree, mut fast_store, f_a, f_x2, fast_leaf_before) = setup();
    let (mut oracle, mut oracle_tree, mut oracle_store, o_a, o_x2, oracle_leaf_before) = setup();

    // In one flush, open `a` on left `Pane &dup` while closing `x2` on right `Pane &dup -> Inner`.
    // Both `Pane &dup` ancestor frames share the exact same reload identity, so Leaf transfers
    // its NodeId, mutated `state count == 2`, and focus across scopes.
    assert!(fast_store.set(f_a, true.into()));
    assert!(fast_store.set(f_x2, false.into()));
    assert!(oracle_store.set(o_a, true.into()));
    assert!(oracle_store.set(o_x2, false.into()));

    let (fast_scoped, fast_counts) =
        reconcile_step(&mut fast, &mut fast_tree, &mut fast_store, false);
    let (_, _) = reconcile_step(&mut oracle, &mut oracle_tree, &mut oracle_store, true);

    assert!(fast_scoped);
    assert!(
        fast_counts.prior_nodes > 0,
        "duplicate ancestor context frame identities must disable disjoint bypass"
    );

    let fast_left = fast.named_node("left").unwrap();
    let fast_leaf_after =
        fast_tree.children(fast_tree.children(fast_tree.children(fast_left)[0])[0])[0];
    let oracle_left = oracle.named_node("left").unwrap();
    let oracle_leaf_after =
        oracle_tree.children(oracle_tree.children(oracle_tree.children(oracle_left)[0])[0])[0];

    assert_eq!(fast_leaf_after, fast_leaf_before);
    assert_eq!(oracle_leaf_after, oracle_leaf_before);
    assert_eq!(
        fast_tree
            .text_content(fast_tree.children(fast_leaf_after)[0])
            .map(|t| t.as_str()),
        Some("Leaf-2")
    );
    assert_eq!(
        oracle_tree
            .text_content(oracle_tree.children(oracle_leaf_after)[0])
            .map(|t| t.as_str()),
        Some("Leaf-2")
    );
    assert_eq!(
        fast_tree
            .focused_seats()
            .map(|(_, id)| id)
            .collect::<Vec<_>>(),
        vec![fast_leaf_after]
    );
    assert_eq!(
        oracle_tree
            .focused_seats()
            .map(|(_, id)| id)
            .collect::<Vec<_>>(),
        vec![oracle_leaf_after]
    );
    assert_eq!(
        snapshot_tree(&fast, &fast_tree, fast.named_node("root").unwrap()),
        snapshot_tree(&oracle, &oracle_tree, oracle.named_node("root").unwrap()),
    );
}

#[test]
fn many_independent_row_scopes_toggle_disjointly_in_linear_time() {
    const N: i64 = 128;
    let source = r#"@fret(1)
extern readonly compact: Bool
extern readonly items: List<Int>

component ToggleRow(v: Int, compact: Bool) {
    row {
        if compact {
            text(f"S-{v}", selectable: false)
        } else {
            row {
                text(f"Full-{v}", selectable: false)
                text("details", selectable: false)
            }
        }
    }
}

export component Main() {
    col &root {
        for n in items key n {
            ToggleRow(v: n, compact: compact)
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let ids: Vec<i64> = (0..N).collect();
    let setup = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let compact = store.path("compact");
        let items = store.path("items");
        assert!(store.set(compact, false.into()));
        assert!(store.set(items, int_list(&ids)));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[compact, items]),
            )
            .unwrap();
        (mount, tree, store, compact)
    };

    let (mut fast, mut fast_tree, mut fast_store, f_compact) = setup();
    let (mut oracle, mut oracle_tree, mut oracle_store, o_compact) = setup();

    for next in [true, false, true] {
        assert!(fast_store.set(f_compact, next.into()));
        assert!(oracle_store.set(o_compact, next.into()));
        let (fast_scoped, fast_counts) =
            reconcile_step(&mut fast, &mut fast_tree, &mut fast_store, false);
        let (_, oracle_counts) =
            reconcile_step(&mut oracle, &mut oracle_tree, &mut oracle_store, true);
        assert!(fast_scoped);
        assert_eq!(
            fast_counts,
            PriorCounters {
                prior_nodes: 0,
                prior_frames: 0,
                new_nodes: 0,
                probes: 0,
                loop_builds: 0,
            },
            "128 independent row-level disjoint scopes must bypass PriorIndices"
        );
        assert!(oracle_counts.prior_nodes >= (2 * N) as usize);
        assert_eq!(
            snapshot_tree(&fast, &fast_tree, fast.named_node("root").unwrap()),
            snapshot_tree(&oracle, &oracle_tree, oracle.named_node("root").unwrap()),
        );
    }
}

#[test]
fn disjoint_branch_retiring_host_slot_child_theme_scopes_respects_quota() {
    let parent_source = r#"@fret(1)
extern readonly page: Int
export component Main() {
    col &root {
        if page == 0 {
            col {
                host_slot(key: "child")
            }
        } else {
            col {
                text("Empty", selectable: false)
            }
        }
    }
}"#;
    let child_source = r#"@fret(1)
tokens Palette as ui { alpha: Ratio = 100% }
export component Child() {
    col &themed @theme(patch: { $ui.alpha: 40% }) {
        text("Nested", opacity: $ui.alpha, selectable: false)
    }
}"#;
    let parent_bundle = FretBundle::compile_single_module(parent_source).unwrap();
    let child_bundle = FretBundle::compile_single_module(child_source).unwrap();

    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let page = store.path("page");
    assert!(store.set(page, 0i64.into()));
    let mut parent = parent_bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[page]),
        )
        .unwrap();
    let slot = parent.host_slots("child")[0];
    let child = child_bundle
        .mount(
            "Child",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with(|o| o.parent = Some(slot)),
        )
        .unwrap();
    let child_themed = child.named_node("themed").unwrap();
    assert!(tree.node_theme_scope(child_themed).is_some());

    // Exhaust remaining theme-scope capacity so reserving 1 new scope can succeed
    // ONLY if `retiring_theme_anchors` discovers `child_themed` via `RetiringNodes::Subtrees`.
    while tree.reserve_theme_scope_replacement(1, |_| false) {
        let filler = tree.spawn(fret_core::NodeKind::Box, Default::default());
        assert!(
            tree.mount_theme_scope(filler, fret_core::runtime::ThemeContextId(0), [0; 4])
                .is_some()
        );
    }
    assert!(!tree.reserve_theme_scope_replacement(1, |_| false));

    assert!(store.set(page, 1i64.into()));
    reset_counters();
    let prepared = parent
        .prepare_structure(
            &mut tree,
            &mut store,
            None,
            None,
            BundleReconcile::default(),
        )
        .unwrap()
        .expect("disjoint switch expected");
    assert!(prepared.plan.scoped.is_some());
    assert!(prepared.plan.all_retiring_subtrees);
    assert!(prepared.plan.retiring_nodes.is_empty());
    assert_eq!(
        read_counters(),
        PriorCounters {
            prior_nodes: 0,
            prior_frames: 0,
            new_nodes: 0,
            probes: 0,
            loop_builds: 0,
        }
    );

    let topology = ThemeTopology::default();
    let retiring: BTreeSet<_> = prepared
        .retiring_theme_anchors(&topology, &tree, 0)
        .collect();
    assert!(
        retiring.contains(&child_themed),
        "RetiringNodes::Subtrees must yield child-mount theme anchors under retiring_roots"
    );
    assert!(
        tree.reserve_theme_scope_replacement(1, |node| retiring.contains(&node)),
        "retiring child theme anchor must satisfy quota replacement reservation"
    );

    parent
        .publish_reconciliation(*prepared, &mut tree, &mut store)
        .unwrap();
    assert!(tree.kind(child_themed).is_none());
    assert!(tree.reserve_theme_scope_replacement(1, |_| false));
}

#[test]
fn host_reparented_node_disables_all_retiring_subtrees_and_matches_oracle() {
    let source = r#"@fret(1)
extern readonly page: Int
export component Main() {
    col &root {
        if page == 0 {
            col {
                row {
                    text("Moved", selectable: false)
                }
            }
        } else {
            col {
                text("Replacement", selectable: false)
            }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let setup = || {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let page = store.path("page");
        assert!(store.set(page, 0i64.into()));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[page]),
            )
            .unwrap();
        let root = mount.named_node("root").unwrap();
        let branch_col = tree.children(root)[0];
        let inner_row = tree.children(branch_col)[0];
        // Dynamically reparent a retiring descendant onto an external host container.
        let detached_host = tree.spawn(fret_core::NodeKind::Box, Default::default());
        tree.append_child(detached_host, inner_row).unwrap();
        (mount, tree, store, page, inner_row)
    };

    let (mut fast, mut fast_tree, mut fast_store, f_page, fast_moved) = setup();
    let (mut oracle, mut oracle_tree, mut oracle_store, o_page, oracle_moved) = setup();

    assert!(fast_store.set(f_page, 1i64.into()));
    assert!(oracle_store.set(o_page, 1i64.into()));

    let fast_prepared = fast
        .prepare_structure(
            &mut fast_tree,
            &mut fast_store,
            None,
            None,
            BundleReconcile::default(),
        )
        .unwrap()
        .expect("scoped update expected");
    assert!(fast_prepared.plan.scoped.is_some());
    assert!(
        !fast_prepared.plan.all_retiring_subtrees,
        "host-reparented node must disable all_retiring_subtrees fast path"
    );
    fast.publish_reconciliation(*fast_prepared, &mut fast_tree, &mut fast_store)
        .unwrap();

    let (_, _) = reconcile_step(&mut oracle, &mut oracle_tree, &mut oracle_store, true);

    assert!(fast_tree.kind(fast_moved).is_none());
    assert!(oracle_tree.kind(oracle_moved).is_none());
    assert_eq!(
        snapshot_tree(&fast, &fast_tree, fast.named_node("root").unwrap()),
        snapshot_tree(&oracle, &oracle_tree, oracle.named_node("root").unwrap()),
    );
}
