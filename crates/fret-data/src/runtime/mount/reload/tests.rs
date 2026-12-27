//! Reconciliation and publication regressions.

use super::prior::{GLOBAL_PROBES, INDEX_BUILDS, SLOT_COMPARISONS};
use super::*;

#[test]
fn split_let_chain_reuses_scratch_across_changing_inputs() {
    use std::fmt::Write as _;
    let mut source = String::from(
        "@fret(1)\nextern readonly seed: Int\nexport component Main() {\n    out result: Int {\n        let step_0 = seed + 1\n",
    );
    for step in 1..=768 {
        writeln!(source, "        let step_{step} = step_{} + 1", step - 1).unwrap();
    }
    source.push_str("        step_768\n    }\n    row\n}");
    let bundle = FretBundle::compile_single_module(&source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let seed = store.path("seed");
    assert!(store.set(seed, 0.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[seed]),
        )
        .unwrap();
    let port = mount.entry_ports()[0].port_id;
    assert!(
        (0..)
            .map_while(|id| bundle.dag(id).map(|_| id))
            .any(|id| mount.rom.split_lets(&bundle, id).len() >= 6)
    );
    let mut update = |n: i64| {
        assert!(store.set(seed, n.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.output(port), Some(&UiValue::I64(n + 769)));
    };
    update(1);
    update(2);
    let measured = allocation_counter::measure(|| {
        for n in 3..=18 {
            update(n);
        }
    });
    assert_eq!(measured.bytes_total, 0, "{measured:?}");
}

#[test]
fn supplied_inout_seeds_only_cold_mount_and_reset() {
    use crate::HostBindableMount;
    for parameter in ["inout checked: Bool = state(false)", "inout! checked: Bool"] {
        let source = format!(
            r#"@fret(1)
export component Main({parameter}) {{
    computed visible: Bool = checked
    col {{
        if visible {{ text &status("on") }}
        text("stable")
    }}
}}"#
        );
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let next = FretBundle::compile_single_module(&source.replace("stable", "updated")).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let params = [("checked", false.into())];
        let options = BundleMountOptions::default().with_parameters(&params);
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        let port = mount.entry_ports()[0].port_id;
        let path = mount.entry_port_path(&tree, &store, port).unwrap();
        assert_eq!(store.get(path), Some(&UiValue::Bool(false)));
        assert!(mount.named_node("status").is_none());
        crate::settle::write_extern_subpath(&mut store, path, &[], true.into()).unwrap();
        for reset in [false, true] {
            let prepared = mount
                .prepare_structure(
                    &mut tree,
                    &mut store,
                    None,
                    None,
                    BundleReconcile {
                        force: true,
                        reset,
                        ..Default::default()
                    },
                )
                .unwrap()
                .unwrap();
            assert!(prepared.plan.scoped.is_none());
            mount
                .publish_reconciliation(*prepared, &mut tree, &mut store)
                .unwrap();
            assert_eq!(mount.named_node("status").is_some(), !reset, "{parameter}");
            assert_eq!(store.get(path), Some(&UiValue::Bool(!reset)));
            if !reset {
                mount
                    .reload(&next, "Main", &mut tree, &mut store, options)
                    .unwrap();
                assert_eq!(mount.entry_port_path(&tree, &store, port), Some(path));
                assert_eq!(store.get(path), Some(&UiValue::Bool(true)));
                assert!(mount.named_node("status").is_some(), "{parameter}");
            }
        }
    }
}

#[test]
fn cold_full_and_scoped_publication_rebind_routes_parts_and_focus_reads() {
    let bundle = FretBundle::compile_single_module(r#"@fret(1)
extern readonly shown: Bool
extern readonly request: Int
state clicked: Bool = false
export component Main() {
    col {
        if shown {
            button &target(focusable: true, w: 32px, h: 16px) @focus(request: request) as part trigger {
                on click => { set clicked = true }
            }
        }
        text("stable")
        stack &host(w: 32px, h: 16px) @portal_host(space: .local, clip: .panel, modal: .local) {
            frame &popup(w: 8px, h: 8px, open: true) @portal(to: &host)
        }
    }
}"#).unwrap();
    for mode in ["cold", "scoped", "full"] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let [shown, request] = ["shown", "request"].map(|name| store.path(name));
        assert!(store.set(shown, (mode == "cold").into()));
        assert!(store.set(request, 0.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[shown, request]),
            )
            .unwrap();
        let popup = mount.named_node("popup").unwrap();
        let opening = tree.opening_id(popup).unwrap();
        if mode != "cold" {
            assert!(store.set(shown, true.into()));
            let prepared = mount
                .prepare_structure(
                    &mut tree,
                    &mut store,
                    None,
                    None,
                    BundleReconcile {
                        force: mode == "full",
                        ..Default::default()
                    },
                )
                .unwrap()
                .unwrap();
            assert_eq!(prepared.plan.scoped.is_some(), mode == "scoped");
            mount
                .publish_reconciliation(*prepared, &mut tree, &mut store)
                .unwrap();
        }
        let target = mount.named_node("target").unwrap();
        assert_eq!(mount.named_node("popup"), Some(popup));
        assert_eq!(tree.opening_id(popup), Some(opening));
        assert_eq!(mount.part(target), Some("trigger"));
        assert!(store.bundle_route_fingerprints(tree.id(), target).is_some());
        assert_eq!(
            mount.tables.focus_observations.get(&target),
            Some(&UiValue::I64(0))
        );
        tree.layout(fret_core::layout::LayoutPass::new(
            fret_core::layout::ViewportMetrics::new([120., 60.]),
        ));
        assert!(store.set(request, 1.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        store.settle_focus_requests(&mut tree, None);
        assert_eq!(tree.focused(), Some(target), "{mode}");
        assert!(store.set(shown, false.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(store.bundle_route_fingerprints(tree.id(), target).is_none());
        assert!(!mount.tables.focus_observations.contains_key(&target));
    }
}

#[test]
fn choreography_and_portals_survive_structural_fallback() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
state running: Bool = false
keyframes fade { from { opacity: 0.75 } to { opacity: 0.25 } }
export component Main() {
    choreography flow(running) {
        from false -> true { &card { play fade duration: 100ms curve: .linear } }
    }
    stack &host(w: 100px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        if shown { text("extra") }
        frame &card(opacity: 0.75)
        frame &popup(w: 20px, h: 20px, open: true) @portal(to: &host)
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, false.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[shown]),
        )
        .unwrap();
    let popup = mount.named_node("popup").unwrap();
    let opening = tree.opening_id(popup).unwrap();
    let root = crate::InstanceId(1);
    for change in [None, Some(true), Some(false)] {
        if let Some(value) = change {
            assert!(store.set(shown, value.into()));
            let prepared = mount
                .prepare_structure(
                    &mut tree,
                    &mut store,
                    None,
                    None,
                    BundleReconcile::default(),
                )
                .unwrap()
                .unwrap();
            assert!(prepared.plan.scoped.is_none());
            mount
                .publish_reconciliation(*prepared, &mut tree, &mut store)
                .unwrap();
        }
        assert_eq!(mount.named_node("popup"), Some(popup));
        assert_eq!(tree.opening_id(popup), Some(opening));
        assert!(mount.set_choreography_clock_domain(
            &tree,
            &mut store,
            root,
            root,
            "flow",
            fret_core::ClockDomain::Sim
        ));
    }
}

#[test]
fn keyed_editor_preserves_draft_selection_and_ime_when_reveal_changes() {
    use fret_core::{InputEvent, Utf16Range};
    for secret in [false, true] {
        let privacy = if secret { "secret " } else { "" };
        let reveal = if secret {
            ", secret: true, reveal: allow_reveal"
        } else {
            ""
        };
        let bundle = FretBundle::compile_single_module(&format!(
            r#"@fret(1)
extern readonly items: List<Int>
extern readonly allow_reveal: Bool
extern {privacy}draft: String
export component Main() {{
    col &panel {{
        for item in items key item {{
            text_input(value <=> draft using .enter, w: 120px, h: 24px{reveal})
        }}
    }}
}}"#
        ))
        .unwrap();
        for force in [false, true] {
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            let [items, allow, draft] =
                ["items", "allow_reveal", "draft"].map(|name| store.path(name));
            assert!(store.set(items, vec![7_i64.into()].into()));
            assert!(store.set(allow, false.into()));
            assert!(store.set(draft, "initial".into()));
            if secret {
                assert!(store.set_privacy(draft, crate::PathPrivacy::Secret));
            }
            let mut mount = bundle
                .mount(
                    "Main",
                    &mut tree,
                    &mut store,
                    BundleMountOptions::default().with_extern_paths(&[items, allow, draft]),
                )
                .unwrap();
            let panel = mount.named_node("panel").unwrap();
            let editor = tree.children(panel)[0];
            let epoch = tree.occupant_epoch(editor).unwrap();
            assert!(tree.set_focus_in(mount.root(), editor));
            assert!(
                tree.dispatch(
                    mount.root(),
                    InputEvent::TextCommit("draft".into()),
                    Default::default()
                )
                .consumed
            );
            assert!(tree.set_text_selection_utf16(editor, [1, 3]));
            for visible in [true, false] {
                if !visible {
                    assert!(
                        tree.dispatch(
                            mount.root(),
                            InputEvent::ImePreedit {
                                text: "compose".into(),
                                selection_utf16: Some(Utf16Range::new(1, 3)),
                            },
                            Default::default()
                        )
                        .consumed
                    );
                }
                let edit = tree.text_edit(editor).unwrap();
                let saved = edit.draft().to_owned();
                let selection = edit.selection();
                let marked = tree.marked_range_utf16(editor);
                assert_eq!(marked.is_some(), !visible);
                assert_eq!(edit.config().unwrap().reveal_masked, secret && !visible);
                let keys: Vec<UiValue> = if visible {
                    vec![9_i64.into(), 7_i64.into()]
                } else {
                    vec![7_i64.into()]
                };
                assert!(store.set(items, UiValue::from(keys)));
                assert!(store.set(allow, visible.into()));
                let prepared = mount
                    .prepare_structure(
                        &mut tree,
                        &mut store,
                        None,
                        None,
                        BundleReconcile {
                            force,
                            ..Default::default()
                        },
                    )
                    .unwrap()
                    .unwrap();
                assert_eq!(prepared.plan.scoped.is_none(), force);
                assert!(prepared.plan.reset_sessions.is_empty());
                mount
                    .publish_reconciliation(*prepared, &mut tree, &mut store)
                    .unwrap();
                assert_eq!(tree.children(panel).last(), Some(&editor));
                assert_eq!(tree.occupant_epoch(editor), Some(epoch));
                assert_eq!(tree.focused(), Some(editor));
                let edit = tree.text_edit(editor).unwrap();
                assert_eq!(edit.config().unwrap().reveal_masked, secret && visible);
                assert_eq!(edit.draft(), saved);
                assert_eq!(edit.selection(), selection);
                assert_eq!(tree.marked_range_utf16(editor), marked);
            }
        }
    }
}

#[test]
fn global_survivors_build_one_index_and_probe_linearly() {
    use std::fmt::Write;
    for count in [128, 256, 512] {
        let mut source = String::from("@fret(1)\n");
        for n in 0..count {
            writeln!(source, "state value{n}: Int = {n}").unwrap();
        }
        source.push_str("export component Main(){row(value <=> value0)}");
        let image = || FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let options = BundleMountOptions::default();
        let mount = image()
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        assert_eq!(mount.rom.global_owners.len(), count);
        INDEX_BUILDS.set(0);
        GLOBAL_PROBES.set(0);
        SLOT_COMPARISONS.set(0);
        let next = image();
        let prepared = mount
            .prepare_reconciliation(
                &next,
                "Main",
                (&mut tree, &mut store),
                options,
                BundleReconcile {
                    mode: super::ReconcileMode::Reload,
                    ..Default::default()
                },
            )
            .unwrap();
        for _ in 0..count {
            let prior = prepared.prior(&mount);
            assert!(Arc::ptr_eq(&prior.indices, &prepared.plan.indices));
        }
        assert_eq!(INDEX_BUILDS.get(), 1);
        assert!((count..=count * 4).contains(&GLOBAL_PROBES.get()));
        assert!((count..=count * 4).contains(&SLOT_COMPARISONS.get()));
        mount.unmount(&mut tree, &mut store).unwrap();
    }
}

#[test]
fn cold_full_and_scoped_commits_publish_the_same_structure() {
    use fret_core::{
        Direction, NodeKind,
        layout::{LayoutPass, ViewportMetrics},
    };
    let source = r#"@fret(1)
extern readonly open: Bool
extern readonly spacing: Duration
keyframes pulse { from {opacity:0} to {opacity:1} }
component Receiver() { row { slot body } }
export component Main() { col &panel {
    if open {
        button &target(focusable:true,w:32px,h:16px) @focus(request: 1)
        frame &drag(draggable:true,drag_kind:17,drag_handle:1)
        row &animated @animation(track:"pulse",frames:pulse,duration:100ms,delay:59901ms + spacing,curve:.linear);
        Receiver &receiver() { fill body { row &projected() } }
        host_slot &tools(key:"slot")
        host_slot &empty(key:"empty")
    }
    text("stable")
} }
"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    for mode in ["cold", "full", "scoped"] {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let parent = tree.spawn(NodeKind::Box, Default::default());
        tree.layout(
            LayoutPass::new(ViewportMetrics::new([200., 100.]))
                .for_root(parent, fret_core::layout::RootSizing::Surface)
                .with_direction(Direction::Rtl),
        );
        assert_eq!(tree.root_direction(), Direction::Ltr);
        let open = store.path("open");
        let spacing = store.path("spacing");
        assert!(store.set(open, (mode == "cold").into()));
        assert!(store.set(spacing, UiValue::F64(0.)));
        let paths = [open, spacing];
        let options = BundleMountOptions::default()
            .with_extern_paths(&paths)
            .with(|opts| opts.parent = Some(parent));
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        let change =
            |mount: &mut MountedBundle, tree: &mut UiTree, store: &mut DataStore, open_now| {
                assert!(store.set(open, UiValue::Bool(open_now)));
                let prepared = mount
                    .prepare_structure(
                        tree,
                        store,
                        None,
                        None,
                        BundleReconcile {
                            force: mode != "scoped",
                            ..Default::default()
                        },
                    )
                    .unwrap()
                    .unwrap();
                assert_eq!(prepared.plan.scoped.is_some(), mode == "scoped", "{mode}");
                mount
                    .publish_reconciliation(*prepared, tree, store)
                    .unwrap();
            };
        if mode != "cold" {
            change(&mut mount, &mut tree, &mut store, true);
        }
        assert_eq!(mount.structure_direction, Direction::Rtl, "{mode}");
        let target = mount.named_node("target").unwrap();
        assert!(
            mount.tables.focus_observations.contains_key(&target),
            "{mode}"
        );
        assert_eq!(
            store.evaluation_faults().animation_delay_out_of_range,
            1,
            "{mode}"
        );
        assert!(!tree.set_node_theme_parent(target, None));
        let projected = mount.named_node("projected").unwrap();
        let panel = mount.named_node("panel").unwrap();
        assert_ne!(tree.parent(projected), Some(panel));
        assert!(
            !tree.set_node_theme_parent(projected, Some(panel)),
            "{mode}"
        );
        let drag = mount.named_node("drag").unwrap();
        assert!(mount.tables.drag.contains_key(&drag));
        let slot = mount.named_node("tools").unwrap();
        let exiting = tree.spawn(NodeKind::Box, Default::default());
        let empty = mount.named_node("empty").unwrap();
        tree.append_child(empty, exiting).unwrap();
        mount.exit_removals.push(exiting);
        let host = tree.spawn(NodeKind::Box, Default::default());
        tree.append_child(slot, host).unwrap();
        let attachments = PriorOwnershipSnapshot::new(&mount).host_attachments(
            &tree,
            [empty, slot]
                .into_iter()
                .map(|node| mount.node_index(node).unwrap()),
        );
        assert_eq!(attachments, BTreeSet::from([slot]));
        change(&mut mount, &mut tree, &mut store, false);
        assert!(!mount.tables.drag.contains_key(&drag));
        assert!(tree.kind(exiting).is_none());
        assert!(!mount.exit_removals.contains(&exiting));
        let removed = mount.take_control_membership().2;
        assert!(removed.contains(&slot));
        assert!(!removed.contains(&empty));
    }
}

#[test]
fn sandboxed_cold_staging_uses_the_parent_direction_and_catalog_locale() {
    use crate::{GpuAdmissionLimits, MountId, SandboxPolicy};
    use fret_core::{
        Direction, NodeKind,
        layout::{LayoutPass, RootSizing, ViewportMetrics},
    };

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
export component Main() {
    if $view.is_rtl { text &rtl("RTL") } else { text &ltr("LTR") }
}"#,
    )
    .unwrap();
    let namespace = MountId("mod.language".into());
    let policy = SandboxPolicy::for_mount(namespace.clone());
    for use_parent in [false, true] {
        for sandboxed in [false, true] {
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            tree.set_root_language(Direction::Ltr, Some("en".into()));
            let parent = use_parent.then(|| {
                let parent = tree.spawn(NodeKind::Box, Default::default());
                tree.layout(
                    LayoutPass::new(ViewportMetrics::new([200.0, 100.0]))
                        .for_root(parent, RootSizing::Surface)
                        .with_direction(Direction::Rtl),
                );
                parent
            });
            let locale_direction = if use_parent {
                Direction::Ltr
            } else {
                Direction::Rtl
            };
            store.set_system_locale(Some("ar"), locale_direction);
            assert_eq!(tree.root_locale(), Some("en"));
            let mut staging = UiTree::new();
            MountCommitPipeline::stage_for_root(
                &tree,
                &store,
                parent.unwrap_or_default(),
                &mut staging,
            );
            assert_eq!(staging.root_locale(), Some("ar"));
            assert_eq!(staging.root_direction(), Direction::Rtl);

            if sandboxed {
                store
                    .set_gpu_device_limits(GpuAdmissionLimits::default())
                    .unwrap();
            } else {
                store.sync_tree_language(&mut tree);
            }
            let options = BundleMountOptions::default().with(|options| {
                options.parent = parent;
                options.sandbox = sandboxed.then_some(&policy);
                options.namespace = sandboxed.then_some(&namespace);
            });
            let mount = bundle
                .mount("Main", &mut tree, &mut store, options)
                .unwrap();
            assert_eq!(mount.sandbox_policy().is_some(), sandboxed);
            assert_eq!(mount.structure_direction, Direction::Rtl);
            assert!(
                mount.named_node("rtl").is_some(),
                "sandboxed={sandboxed}, parent={use_parent}"
            );
            assert!(
                mount.named_node("ltr").is_none(),
                "sandboxed={sandboxed}, parent={use_parent}"
            );
        }
    }
}

#[test]
fn full_reconciliation_drops_scroll_reveals_while_retaining_exit_paint() {
    use fret_core::layout::{LayoutPass, ViewportMetrics};

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
keyframes leave { from { opacity: 1.0 } to { opacity: 0.0 } }
export component Main() {
    col {
        scroll_view &kept(w: 100px, h: 40px, ensure_visible_key: "pending")
        if shown {
            scroll_view &outgoing(w: 100px, h: 40px, ensure_visible_key: "pending", bg: #123456)
                @animation(frames: leave, track: "leave", duration: 1s, curve: .linear, phase: .exit)
        }
    }
}"#,
    ).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let shown = store.path("shown");
    assert!(store.set(shown, true.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[shown]),
        )
        .unwrap();
    let kept = mount.named_node("kept").unwrap();
    let outgoing = mount.named_node("outgoing").unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])));
    assert_eq!(mount.tables.scroll_reveals.len(), 2);

    assert!(store.set(shown, false.into()));
    let prepared = mount
        .prepare_structure(
            &mut tree,
            &mut store,
            None,
            None,
            BundleReconcile {
                force: true,
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert!(prepared.plan.scoped.is_none());
    mount
        .publish_reconciliation(*prepared, &mut tree, &mut store)
        .unwrap();
    assert!(tree.is_exiting_snapshot(outgoing));
    assert!(!mount.tables.scroll_reveals.contains_key(&outgoing));
    assert!(mount.tables.scroll_reveals.contains_key(&kept));
}

#[test]
fn full_and_scoped_removals_distinguish_host_exits_from_authored_children() {
    use fret_core::{
        NodeKind,
        layout::{LayoutPass, ViewportMetrics},
    };

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    col &parent {
        if shown {
            host_slot &attached(key: "attached") { frame &authored }
            host_slot &authored_only(key: "authored_only") {
                frame &a
                frame &b
                frame &c
                frame &d
            }
        }
    }
}"#,
    )
    .unwrap();
    let deltas = [true, false].map(|force| {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let shown = store.path("shown");
        assert!(store.set(shown, false.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[shown]),
            )
            .unwrap();
        let _ = mount.take_delta();
        let reconcile =
            |mount: &mut MountedBundle, tree: &mut UiTree, store: &mut DataStore, open| {
                assert!(store.set(shown, UiValue::Bool(open)));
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
                    .unwrap();
                assert_eq!(prepared.plan.scoped.is_none(), force);
                mount
                    .publish_reconciliation(*prepared, tree, store)
                    .unwrap();
            };
        reconcile(&mut mount, &mut tree, &mut store, true);
        let slot = mount.named_node("attached").unwrap();
        let authored_only = mount.named_node("authored_only").unwrap();
        let child = tree
            .spawn_child(slot, NodeKind::Box, Default::default())
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([200.0, 100.0])));
        assert!(tree.reserve_exit_snapshots(1));
        assert!(tree.begin_exit_snapshot(child, 1).is_some());
        assert!(tree.is_exiting_snapshot(child));
        assert_eq!(tree.parent(child), Some(slot));
        assert_eq!(tree.children(authored_only).len(), 4);

        // A host attachment makes the slot observable even before a spawn delta is drained.
        reconcile(&mut mount, &mut tree, &mut store, false);
        assert!(tree.kind(child).is_none());
        assert!(tree.kind(authored_only).is_none());
        let delta = mount.take_delta();
        assert_eq!(delta.removed, [slot]);
        assert!(delta.spawned.is_empty());
        delta
    });
    assert_eq!(deltas[0], deltas[1]);
}

#[test]
fn global_state_writebacks_preserve_sessions_across_structural_reloads() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
state draft: String = "hello"
export component Main() {
    col {
        text_input &editor(value <=> draft, w: 120px, h: 24px)
        if shown {
            text("extra")
        }
    }
}"#,
    )
    .unwrap();
    for force in [false, true] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let shown = store.path("shown");
        assert!(store.set(shown, false.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[shown]),
            )
            .unwrap();
        let editor = mount.named_node("editor").unwrap();
        let epoch = tree.occupant_epoch(editor).unwrap();

        assert!(store.set(shown, true.into()));
        let prepared = mount
            .prepare_structure(
                &mut tree,
                &mut store,
                None,
                None,
                BundleReconcile {
                    force,
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(prepared.plan.scoped.is_none(), force);
        assert!(
            prepared.plan.reset_sessions.is_empty(),
            "global state writeback must not trigger reset_sessions (force={force})"
        );
        mount
            .publish_reconciliation(*prepared, &mut tree, &mut store)
            .unwrap();
        assert_eq!(tree.occupant_epoch(editor), Some(epoch));
    }
}

#[test]
fn full_and_scoped_retirement_remove_every_node_table() {
    use fret_core::{
        PseudoState,
        layout::{LayoutPass, ViewportMetrics},
    };

    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly shown: Bool
export component Main() {
    col {
        scroll_view &kept(w: 100px, h: 40px, ensure_visible_key: "pending")
        if shown {
            scroll_view &outgoing(w: 100% - 16px, h: 40px, ensure_visible_key: "pending",
                draggable: true, drag_kind: 17, drag_handle: 1)
        }
    }
}"#,
    )
    .unwrap();
    for force in [false, true] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let shown = store.path("shown");
        assert!(store.set(shown, true.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[shown])
                    .with(|options| options.capture_properties = true),
            )
            .unwrap();
        tree.layout(LayoutPass::new(ViewportMetrics::new([240.0, 100.0])));
        let kept = mount.named_node("kept").unwrap();
        let outgoing = mount.named_node("outgoing").unwrap();
        let occupant = tree.occupant_id(outgoing).unwrap();

        // Seed the projections whose authored features require different node kinds.
        let tables = &mut mount.tables;
        tables.control_properties.entry(outgoing).or_default();
        tables.preview_properties.entry(outgoing).or_default();
        tables.published_textures.entry(outgoing).or_default();
        tables.node_cursors.insert(outgoing, [0; 16]);
        tables.virtual_placements.entry(outgoing).or_default();
        tables.virtual_scrolls.entry(outgoing).or_default();
        tables.portal_bindings.entry(outgoing).or_default();
        tables
            .pseudo_previews
            .insert(outgoing, (occupant, PseudoState::HOVERED));
        tables.inspected_node = Some(occupant);
        tables.frozen_bindings.insert(outgoing);
        for id in [kept, outgoing] {
            tables.focus_observations.insert(id, 9_i64.into());
            tables.transition_values.entry(id).or_default();
            mount.changed_parts.insert(id);
            mount.changed_properties.insert(id);
            mount.reset_sessions.insert(id);
        }
        let entries: Vec<_> = tables.entries_for(outgoing).collect();
        assert_eq!(entries.len(), 16, "{entries:?}");

        assert!(store.set(shown, false.into()));
        let prepared = mount
            .prepare_structure(
                &mut tree,
                &mut store,
                None,
                None,
                BundleReconcile {
                    force,
                    ..Default::default()
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(prepared.plan.scoped.is_none(), force);
        mount
            .publish_reconciliation(*prepared, &mut tree, &mut store)
            .unwrap();

        assert_eq!(mount.named_node("kept"), Some(kept));
        assert!(tree.kind(outgoing).is_none());
        let leaked: Vec<_> = mount.tables.entries_for(outgoing).collect();
        assert!(leaked.is_empty(), "force={force}, leaked={leaked:?}");
        assert!(!mount.changed_properties.contains(&outgoing));
        assert!(!mount.changed_parts.contains(&outgoing));
        assert!(!mount.reset_sessions.contains(&outgoing));
        assert!(mount.tables.properties.contains_key(&kept));
        assert!(mount.tables.scroll_reveals.contains_key(&kept));
        assert!(mount.tables.transition_values.contains_key(&kept));
        assert_eq!(
            mount.tables.focus_observations.get(&kept),
            Some(&9_i64.into())
        );
    }
}

#[test]
fn repeated_loop_headers_keep_nested_row_paths_and_edit_sessions() {
    use fret_core::InputEvent;

    let row = |prefix: &str| {
        format!(
            r#"for item in items key item {{
                for field in [0] key field {{
                    row {{
                        Draft(initial: f"{prefix}{{item}}")
                        if hint {{ text("hint") }}
                    }}
                }}
            }}"#
        )
    };
    let source = format!(
        r#"@fret(1)
extern readonly items: List<Int>
extern readonly hint: Bool
component Draft(initial: String) {{
    state note: String = initial
    text_input(value <=> note using .enter, w: 120px, h: 24px)
}}
export component Main() {{ col &panel {{ {} {} }} }}"#,
        row("L"),
        row("R")
    );
    let bundle = FretBundle::compile_single_module(&source).unwrap();
    for force in [false, true] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let [items, hint] = ["items", "hint"].map(|name| store.path(name));
        assert!(store.set(items, vec![7_i64.into(), 9_i64.into()].into()));
        assert!(store.set(hint, false.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[items, hint]),
            )
            .unwrap();
        assert_eq!(
            mount.rom.owners[&mount.instances[0].owner]
                .records
                .iter()
                .filter(|record| record.tag == rom::FOR)
                .map(|record| record.loop_ordinal)
                .collect::<Vec<_>>(),
            [0, 0, 1, 0]
        );
        let panel = mount.named_node("panel").unwrap();
        let editors = |tree: &UiTree| {
            tree.children(panel)
                .iter()
                .map(|&row| tree.children(row)[0])
                .collect::<Vec<_>>()
        };
        let [left_7, left_9, right_7, right_9]: [NodeId; 4] = editors(&tree).try_into().unwrap();
        let saved = [left_7, left_9, right_7, right_9].map(|node| {
            (
                node,
                mount.state_path(Some(node), "note", None).unwrap(),
                tree.occupant_epoch(node).unwrap(),
            )
        });
        assert_eq!(
            saved
                .iter()
                .map(|&(_, path, _)| path)
                .collect::<FxHashSet<_>>()
                .len(),
            4
        );
        for ((_, path, _), initial) in saved.iter().zip(["L7", "L9", "R7", "R9"]) {
            assert_eq!(store.get(*path), Some(&initial.into()));
            assert!(store.set(*path, format!("edited {initial}").into()));
        }
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(tree.set_focus_in(mount.root(), right_7));
        assert!(
            tree.dispatch(
                mount.root(),
                InputEvent::ImePreedit {
                    text: "draft".into(),
                    selection_utf16: None
                },
                Default::default(),
            )
            .consumed
        );
        let mark = tree.marked_range_utf16(right_7).unwrap();

        for (path, value, expected) in [
            (hint, true.into(), [left_7, left_9, right_7, right_9]),
            (
                items,
                vec![9_i64.into(), 7_i64.into()].into(),
                [left_9, left_7, right_9, right_7],
            ),
        ] {
            assert!(store.set(path, value));
            let prepared = mount
                .prepare_structure(
                    &mut tree,
                    &mut store,
                    None,
                    None,
                    BundleReconcile {
                        force,
                        ..Default::default()
                    },
                )
                .unwrap()
                .unwrap();
            assert_eq!(prepared.plan.scoped.is_none(), force, "path={path:?}");
            assert!(prepared.plan.reset_sessions.is_empty());
            mount
                .publish_reconciliation(*prepared, &mut tree, &mut store)
                .unwrap();
            assert_eq!(editors(&tree), expected);
            for ((node, path, epoch), initial) in saved.into_iter().zip(["L7", "L9", "R7", "R9"]) {
                assert_eq!(mount.state_path(Some(node), "note", None), Some(path));
                assert_eq!(store.get(path), Some(&format!("edited {initial}").into()));
                assert_eq!(tree.occupant_epoch(node), Some(epoch));
            }
            assert_eq!(tree.focused(), Some(right_7));
            assert_eq!(tree.marked_range_utf16(right_7), Some(mark));
        }
    }
}

#[test]
fn reload_drops_external_handles_but_rows_require_complete_mappings() {
    let mut tree = UiTree::new();
    let [staged, live, external] =
        std::array::from_fn(|_| tree.spawn(fret_core::NodeKind::Box, Default::default()));
    let ids = [(staged, live)].into_iter().collect();
    for policy in [MissingHandle::Remove, MissingHandle::Error] {
        let mut frames = [Instance::default()];
        frames[0].bind_handle("child".into(), staged);
        frames[0].bind_handle("external".into(), external);
        let result = remap_handles(&mut frames, &ids, policy);
        match policy {
            MissingHandle::Remove => {
                result.unwrap();
                assert_eq!(frames[0].named_handle("child"), Some(live));
                assert_eq!(frames[0].named_handle("external"), None);
            }
            MissingHandle::Error => assert!(result.is_err()),
        }
    }
}

#[test]
fn prepare_controllers_converges_in_one_pass_when_native_output_is_unchanged() {
    use super::super::ControllerOutputs;
    use crate::{
        patch::CustomTagSpec,
        schema::{ControlPortSpec, PartSpec, PortKind, PropSpec, PropType},
    };
    const TOGGLE: CustomTagSpec = CustomTagSpec::new("toggle", &[])
        .with_properties(&[PropSpec::new("value", PropType::Bool)])
        .with_parts(&[PartSpec::required("trigger")])
        .with_control_metadata(
            &[ControlPortSpec {
                default_prop: None,
                request_action: None,
                ..ControlPortSpec::value(PortKind::Bool)
            }],
            &[],
        );
    let source = r#"@fret(1)
extern readonly panel: Bool
export component Main() {
    col {
        toggle &toggle(key: "toggle") {
            row @wire(headless::Toggle::Trigger) as export part trigger
        }
        row(key: "mirror", disabled: &toggle.value)
        if panel {
            text("extra")
        }
    }
}
"#;
    let bundle = FretBundle::compile_single_module_with_tags(source, &[TOGGLE]).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let panel = store.path("panel");
    assert!(store.set(panel, UiValue::Bool(false)));
    let paths = [panel];
    let options = BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with_tags(&[TOGGLE]);
    let mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let toggle = mount.named_node("toggle").unwrap();
    assert!(mount.publish_controller_output(&mut store, toggle, "value", &UiValue::Bool(true)));

    // Flip an unrelated structural branch while the controller emits the same value.
    assert!(store.set(panel, UiValue::Bool(true)));
    let prepared = mount
        .prepare_structure(
            &mut tree,
            &mut store,
            None,
            None,
            BundleReconcile::default(),
        )
        .unwrap()
        .unwrap();
    let empty = ControllerOutputs::default();
    let (dormancy, unchanged) =
        prepared.prepare_controllers(&mount, None, &mut store, &empty, |_, candidate, edits| {
            if candidate.tag() == "toggle" {
                edits.value("value", UiValue::Bool(true));
            }
        });
    assert!(dormancy.is_none());
    assert!(
        unchanged.is_none(),
        "matching native output must converge in pass 0 without forcing a second rebuild"
    );

    // Emitting a different value must still report changed samples so the caller re-converges.
    let (_, changed) =
        prepared.prepare_controllers(&mount, None, &mut store, &empty, |_, candidate, edits| {
            if candidate.tag() == "toggle" {
                edits.value("value", UiValue::Bool(false));
            }
        });
    let changed_outputs = changed.expect("changed native output must trigger re-convergence");
    assert_eq!(changed_outputs.len(), 1);

    // Dropping a previously staged key must also report changed samples so stale overrides clear.
    let (_, dropped) =
        prepared.prepare_controllers(&mount, None, &mut store, &changed_outputs, |_, _, _| {});
    assert!(
        dropped.is_some_and(|outputs| outputs.is_empty()),
        "dropping a previously staged controller output must clear prior overrides"
    );
}
