//! Reconciliation and publication regressions.

use super::prior::{GLOBAL_PROBES, INDEX_BUILDS, SLOT_COMPARISONS};
use super::*;

mod disjoint_branch;
mod initial;
mod relink;

#[test]
fn vertical_text_and_projective_transform_mount() {
    use fret_core::text::{TextOrientation, WritingMode};
    let source = r#"@fret(1)
export component Main() {
    text &title("Title", writing_mode: .vertical_rl, text_orientation: .upright,
        transform: { skew_x: -12deg, skew_y: 0.1rad, rotate_x: 5deg, rotate_y: 15deg, perspective: 600dp })
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let id = mount.named_node("title").unwrap();
    let style = tree.text_style(id).unwrap();
    assert_eq!(style.writing_mode, WritingMode::VerticalRl);
    assert_eq!(style.text_orientation, TextOrientation::Upright);
    let t = tree.transform(id).unwrap();
    assert_eq!(t.skew, [(-12_f64).to_radians() as f32, 0.1]);
    assert_eq!(t.rotate_x, 5_f64.to_radians() as f32);
    assert_eq!(t.rotate_y, 15_f64.to_radians() as f32);
    assert_eq!(t.perspective, 600.0);
}

#[test]
fn cold_and_staged_projection_settle_lexical_arguments_and_live_bindings() {
    let source = r#"@fret(1)
tokens Palette as ui { amount: Ratio = 100% }
component Child(rtl: Bool, amount: Ratio) {
    let local: Bool = $view.is_rtl
    let alpha: Ratio = $ui.amount
    row {
        text(rtl ? "rtl" : "ltr", opacity: amount)
        text(local ? "rtl" : "ltr", opacity: alpha)
    }
}
export component Main() {
    col &parent(direction: .rtl) @theme(patch: { $ui.amount: 50% }) {
        Child(rtl: $view.is_rtl, amount: $ui.amount)
        text_input(w: 120px, h: 24px)
    }
}"#;
    for rtl in [false, true] {
        let source = if rtl {
            source.to_owned()
        } else {
            source.replace("(direction: .rtl)", "")
        };
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let check = |mount: &MountedBundle, tree: &UiTree| {
            let parent = mount.named_node("parent").unwrap();
            let row = tree.children(parent)[0];
            assert_eq!(tree.children(row).len(), 2);
            for &child in tree.children(row) {
                assert_eq!(
                    tree.style(child).unwrap().opacity.to_bits(),
                    0.5_f32.to_bits()
                );
                assert_eq!(
                    tree.text_content(child).unwrap().as_str(),
                    if rtl { "rtl" } else { "ltr" }
                );
            }
        };
        check(&mount, &tree);
        assert_eq!(mount.scratch.full_projections, if rtl { 2 } else { 1 });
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
        let ReloadPayload::Staged { candidate, staging } = &prepared.payload else {
            panic!("expected a staged tree")
        };
        check(candidate, staging);
        assert_eq!(candidate.scratch.full_projections, if rtl { 2 } else { 1 });
        mount
            .publish_reconciliation(*prepared, &mut tree, &mut store)
            .unwrap();
        check(&mount, &tree);
    }
}

#[test]
fn admission_buffers_survive_reentry_cancellation_and_unwinding() {
    #[derive(Default)]
    struct Buffer(Vec<u32>);
    impl super::super::ScratchBuffer for Buffer {
        fn clear_on_return(&mut self) {
            self.0.clear();
        }
    }
    let pool = super::super::ScratchPool::<Buffer>::default();
    let mut outer = pool.checkout();
    outer.buffer.as_deref_mut().unwrap().0.push(1);
    let failed = std::panic::catch_unwind(|| {
        let mut nested = pool.checkout();
        nested.buffer.as_deref_mut().unwrap().0.push(2);
        panic!("interrupted admission");
    });
    assert!(failed.is_err());
    assert_eq!(outer.buffer.as_deref().unwrap().0, [1]);
    let buffer = outer.buffer.as_deref().unwrap().0.as_ptr();
    let mut nested = pool.checkout();
    nested.buffer.as_deref_mut().unwrap().0.push(3);
    drop(nested);
    drop(outer);
    let measured = allocation_counter::measure(|| {
        for _ in 0..16 {
            let lease = pool.checkout();
            assert_eq!(lease.buffer.as_deref().unwrap().0.as_ptr(), buffer);
            let nested = pool.checkout();
            assert!(nested.buffer.as_deref().unwrap().0.is_empty());
        }
    });
    assert_eq!(measured.bytes_total, 0, "{measured:?}");
    drop([pool.checkout(), pool.checkout(), pool.checkout()]);
    assert_eq!(pool.buffers.get().unwrap().lock().unwrap().len(), 2);
}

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
    let port = mount.entry_ports()[0].port_id();
    assert!(
        (0..)
            .map_while(|id| bundle.dag(id).map(|_| id))
            .any(|id| mount.bundle.rom.split_lets(&bundle, id).len() >= 6)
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
    for parameter in ["inout checked: Bool = state(false)", "inout checked: Bool"] {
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
        let port = mount.entry_ports()[0].port_id();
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
            mount
                .bundle
                .lifecycle
                .tables
                .focus_observations
                .get(&target),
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
        assert!(
            !mount
                .bundle
                .lifecycle
                .tables
                .focus_observations
                .contains_key(&target)
        );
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
        assert!(mount.set_instance_clock_domain(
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
        let reveal = if secret {
            ", secret: true, reveal: allow_reveal"
        } else {
            ""
        };
        let bundle = FretBundle::compile_single_module(&format!(
            r#"@fret(1)
extern readonly items: List<Int>
extern readonly allow_reveal: Bool
extern draft: String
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
        let mut mount = image()
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        assert_eq!(mount.bundle.rom.global_owners.len(), count);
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
        mount.unmount_with_delta(&mut tree, &mut store).unwrap();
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
        assert_eq!(mount.bundle.structure_direction, Direction::Rtl, "{mode}");
        let target = mount.named_node("target").unwrap();
        assert!(
            mount
                .bundle
                .lifecycle
                .tables
                .focus_observations
                .contains_key(&target),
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
        assert!(mount.bundle.lifecycle.tables.drag.contains_key(&drag));
        let slot = mount.named_node("tools").unwrap();
        let exiting = tree.spawn(NodeKind::Box, Default::default());
        let empty = mount.named_node("empty").unwrap();
        tree.append_child(empty, exiting).unwrap();
        mount.scratch.exit_removals.push(exiting);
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
        assert!(!mount.bundle.lifecycle.tables.drag.contains_key(&drag));
        assert!(tree.kind(exiting).is_none());
        assert!(!mount.scratch.exit_removals.contains(&exiting));
        let removed = mount.take_delta(&mut store).removed;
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
            assert_eq!(mount.bundle.structure_direction, Direction::Rtl);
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
    assert_eq!(mount.bundle.lifecycle.tables.scroll_reveals.len(), 2);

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
    assert!(
        !mount
            .bundle
            .lifecycle
            .tables
            .scroll_reveals
            .contains_key(&outgoing)
    );
    assert!(
        mount
            .bundle
            .lifecycle
            .tables
            .scroll_reveals
            .contains_key(&kept)
    );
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
        let _ = mount.take_delta(&mut store);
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
        let delta = mount.take_delta(&mut store);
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
        let tables = &mut mount.bundle.lifecycle.tables;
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
            mount
                .bundle
                .lifecycle
                .control_changes
                .pending()
                .changed_parts
                .insert(id);
            mount
                .bundle
                .lifecycle
                .control_changes
                .pending()
                .changed_properties
                .insert(id);
            mount
                .bundle
                .lifecycle
                .control_changes
                .pending()
                .reset_sessions
                .insert(id);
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
        let leaked: Vec<_> = mount
            .bundle
            .lifecycle
            .tables
            .entries_for(outgoing)
            .collect();
        assert!(leaked.is_empty(), "force={force}, leaked={leaked:?}");
        assert!(
            !mount
                .bundle
                .lifecycle
                .control_changes
                .pending()
                .changed_properties
                .contains(&outgoing)
        );
        assert!(
            !mount
                .bundle
                .lifecycle
                .control_changes
                .pending()
                .changed_parts
                .contains(&outgoing)
        );
        assert!(
            !mount
                .bundle
                .lifecycle
                .control_changes
                .pending()
                .reset_sessions
                .contains(&outgoing)
        );
        assert!(mount.bundle.lifecycle.tables.properties.contains_key(&kept));
        assert!(
            mount
                .bundle
                .lifecycle
                .tables
                .scroll_reveals
                .contains_key(&kept)
        );
        assert!(
            mount
                .bundle
                .lifecycle
                .tables
                .transition_values
                .contains_key(&kept)
        );
        assert_eq!(
            mount.bundle.lifecycle.tables.focus_observations.get(&kept),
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
            mount.bundle.rom.owners[&mount.bundle.instances[0].owner]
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
                mount.scoped_state_path(Some(node), "note", None).unwrap(),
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
                assert_eq!(
                    mount.scoped_state_path(Some(node), "note", None),
                    Some(path)
                );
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
            &[ControlPortSpec::value(PortKind::Bool)
                .with_default_prop(None)
                .with_request_action(None)],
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

#[test]
fn keyed_loop_reorders_and_filters_three_thousand_rows() {
    let source = r#"@fret(1)
extern readonly orders: List<Int>
extern readonly levels: KeyedTable<Int, Number>
action sort() = "sort"
skin Choice { bg: #22334b
    when .hover { bg: #365787 } }
export component Main() {
    col {
        row &sorter { on click => emit sort() }
        scroll_view &table(axis: .y) {
            for order in orders key order {
                row(skin: Choice, h: 72px, opacity: lookup(levels,order) ?? 1.0) {
                    col { text(f"ID {order}")
                        text("Web store") }
                    row { text(order % 2 == 0 ? "Open" : "Sent") }
                    text(f"Order {order}")
                }
            }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let orders = store.path("orders");
    let levels = store.path("levels");
    let table = store.create_keyed_table();
    store.set_keyed_table(levels, table).unwrap();
    let list = |it: Vec<i64>| UiValue::from(it.into_iter().map(UiValue::I64).collect::<Vec<_>>());
    let all = list((0..3000).collect());
    let reverse = list((0..3000).rev().collect());
    assert!(store.set(orders, all.clone()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[orders, levels])
                .with_actions(&["sort"])
                .with(|o| o.capture_properties = true),
        )
        .unwrap();
    let parent = mount.named_node("table").unwrap();
    let sorter = mount.named_node("sorter").unwrap();
    let old = tree.children(parent).to_vec();
    assert_eq!(old.len(), 3000);
    let owner = mount.publication_owner();
    assert_eq!(mount.bundle.loop_dags.len(), 2);
    assert_eq!(mount.bundle.nodes.live_len(), 21_003);
    let survivor = mount.node_index(old[102]).unwrap();
    let survivor_address = std::ptr::from_ref(&mount.bundle.nodes[survivor]);
    let _ = mount.take_delta(&mut store);
    for (i, next) in [reverse.clone(), all.clone(), reverse, all.clone()]
        .into_iter()
        .enumerate()
    {
        assert!(store.set(orders, next));
        let measured = allocation_counter::measure(|| {
            mount
                .flush_with_controllers(&mut tree, &mut store, false, &|_, _| None, |_, _, _| {
                    panic!("no row controllers")
                })
                .unwrap();
            let delta = mount.take_delta(&mut store);
            assert_eq!(delta.reordered, [parent]);
            assert!(
                delta.props_changed.is_empty()
                    && delta.spawned.is_empty()
                    && delta.removed.is_empty()
            );
        });
        assert_eq!(mount.last_flush_node_count(), 0);
        assert!(
            tree.children(parent)
                .iter()
                .copied()
                .eq((0..3000).map(|j| old[if i % 2 == 0 { 2999 - j } else { j }]))
        );
        if i >= 2 {
            eprintln!("warm sort: {measured:?}");
            assert!(
                measured.bytes_total < 4096 && measured.count_total <= 16,
                "{measured:?}"
            );
        }
    }
    for (ids, projected) in [
        ((0..3000).step_by(2).collect::<Vec<_>>(), 0),
        ((0..3000).collect(), 10500),
        ((100..200).collect(), 0),
        ((101..201).collect(), 7),
    ] {
        assert!(store.set(orders, list(ids.clone())));
        if ids.len() == 1500 {
            let start = std::time::Instant::now();
            let allocations =
                allocation_counter::measure(|| mount.flush(&mut tree, &mut store).unwrap());
            eprintln!("shrink 3000 to 1500: {:?} {allocations:?}", start.elapsed());
            // Two temporary vectors per departing row would exhaust this budget alone.
            assert!(allocations.count_total < 3000, "{allocations:?}");
        } else {
            mount.flush(&mut tree, &mut store).unwrap();
        }
        assert_eq!(mount.last_flush_node_count(), projected);
        assert_eq!(ids.len(), tree.children(parent).len());
        for (i, &id) in ids.iter().enumerate() {
            if id % 2 == 0 && id != 200 {
                assert_eq!(tree.children(parent)[i], old[id as usize]);
            }
        }
        assert_eq!(mount.publication_owner(), owner);
        assert_eq!(mount.node_index(old[102]), Some(survivor));
        assert_eq!(
            std::ptr::from_ref(&mount.bundle.nodes[survivor]),
            survivor_address
        );
        assert!(mount.has_authored_event(sorter, "click"));
        assert!(tree.trigger(
            sorter,
            &fret_core::EventKind::Click,
            fret_core::ChangeSource::Mouse
        ));
        assert_eq!(store.drain_actions(&mut tree).len(), 1);
    }
    for key in [102i64, 200] {
        store
            .upsert_keyed_entry(table, key.into(), UiValue::F64(0.5))
            .unwrap();
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.style(tree.children(parent)[key as usize - 101])
                .unwrap()
                .opacity,
            0.5
        );
        assert!(mount.last_flush_node_count() < 100);
    }
}

#[test]
fn keyed_duplicate_ordinals_and_event_frames_survive_slot_reuse() {
    let source = r#"@fret(1)
extern readonly orders: List<Int>
export component Main() {
    state selected: Int = 0
    col {
        text &result(f"{selected}")
        col &table {
            for item, index in orders key item % 10 {
                row {
                    on click => set selected = item * 10 + index
                    text(f"{item} at {index}")
                }
            }
        }
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let orders = store.path("orders");
    let list = |values: &[i64]| {
        UiValue::from(values.iter().copied().map(UiValue::I64).collect::<Vec<_>>())
    };
    assert!(store.set(orders, list(&[1, 2, 11])));
    let paths = [orders];
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let parent = mount.named_node("table").unwrap();
    let result = mount.named_node("result").unwrap();
    let old = tree.children(parent).to_vec();
    for (items, expected) in [
        (&[12, 1, 21][..], 3),
        (&[12, 1], 0),
        (&[12, 1, 3], 2),
        (&[1, 3], 2),
        (&[], 0),
        (&[4, 5, 6, 7], 8),
    ] {
        assert!(store.set(orders, list(items)));
        store.publish_frame(&mut tree, [&mut mount]).unwrap();
        assert_eq!(mount.last_flush_node_count(), expected, "{items:?}");
        if items == [12, 1, 21] {
            assert_eq!(tree.children(parent), [old[1], old[0], old[2]]);
        }
        for (i, &item) in items.iter().enumerate() {
            let row = tree.children(parent)[i];
            let label = tree.children(row)[0];
            assert_eq!(
                tree.text_content(label).unwrap().as_str(),
                format!("{item} at {i}")
            );
            assert!(tree.trigger(
                row,
                &fret_core::EventKind::Click,
                fret_core::ChangeSource::Mouse
            ));
            store.publish_frame(&mut tree, [&mut mount]).unwrap();
            assert_eq!(
                tree.text_content(result).unwrap().as_str(),
                (item * 10 + i as i64).to_string()
            );
        }
    }
    assert!(store.set(orders, list(&[7])));
    mount.flush(&mut tree, &mut store).unwrap();
    let survivor = tree.children(parent)[0];
    let replacement = FretBundle::compile_single_module(&source.replace(" at ", " now ")).unwrap();
    mount
        .reload(&replacement, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(tree.children(parent), [survivor]);
    assert_eq!(
        tree.text_content(tree.children(survivor)[0])
            .unwrap()
            .as_str(),
        "7 now 0"
    );
    assert!(store.set(orders, list(&[7, 8])));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(parent)[0], survivor);
    assert_eq!(mount.last_flush_node_count(), 2);
}

#[test]
fn independent_keyed_loops_recycle_slots_in_parent_first_order() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly first: List<Int>
extern readonly second: List<Int>
extern readonly shown: Bool
export component Main() {
    col {
        col &left { for item in first key item { text(f"{item}") } }
        col &right(visible: shown) {
            for item in second key item { row { text(f"{item}") } }
        }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [first, second, shown] = ["first", "second", "shown"].map(|p| store.path(p));
    let items = |n: i64| UiValue::from((0..n).map(UiValue::I64).collect::<Vec<_>>());
    assert!(store.set(first, items(8)));
    assert!(store.set(second, items(0)));
    assert!(store.set(shown, true.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[first, second, shown]),
        )
        .unwrap();
    let right = mount.named_node("right").unwrap();
    for (path, count, projected) in [
        (first, 0, 0),
        (second, 4, 8),
        (second, 1, 0),
        (first, 6, 6),
        (second, 4, 6),
    ] {
        assert!(store.set(path, items(count)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.last_flush_node_count(), projected);
    }
    for visible in [false, true] {
        assert!(store.set(shown, visible.into()));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.last_flush_node_count(), 9);
        for &row in tree.children(right) {
            let label = tree.children(row)[0];
            assert_eq!(
                mount.bundle.nodes[mount.node_index(label).unwrap()].visible,
                visible
            );
        }
    }
}

fn int_items(values: &[i64]) -> UiValue {
    UiValue::from(values.iter().copied().map(UiValue::I64).collect::<Vec<_>>())
}

#[test]
fn keyed_outer_reorder_and_nonlocal_inner_edits_preserve_nested_rows() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly groups: List<Int>
extern readonly entries: List<Int>
export component Main() {
    col &table {
        for group in groups key group {
            row { for entry in entries key entry { text(f"{group}/{entry}") } }
        }
    }
}"#,
    )
    .unwrap();
    for reorder in [true, false] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let [groups, entries] = ["groups", "entries"].map(|p| store.path(p));
        assert!(store.set(groups, int_items(&[1, 2])));
        assert!(store.set(entries, int_items(&[3])));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[groups, entries]),
            )
            .unwrap();
        let parent = mount.named_node("table").unwrap();
        let order = if reorder {
            assert!(store.set(groups, int_items(&[2, 1])));
            [2, 1]
        } else {
            // Force the enclosing loop to own the inner loops' invalidation.
            for scope in mount.bundle.scopes.iter_mut().skip(1) {
                scope.local = false;
            }
            [1, 2]
        };
        assert!(store.set(entries, int_items(&[4, 5])));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.children(parent).len(), 2);
        for (&row, group) in tree.children(parent).iter().zip(order) {
            assert_eq!(tree.children(row).len(), 2, "reorder={reorder}");
            for (&label, entry) in tree.children(row).iter().zip([4, 5]) {
                assert_eq!(
                    tree.text_content(label).unwrap().as_str(),
                    format!("{group}/{entry}")
                );
            }
        }
    }
}

#[test]
fn keyed_table_watches_each_row_key() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
extern readonly row_keys: KeyedTable<Int, Int>
export component Main() {
    col &table { for item in items key (lookup(row_keys, item) ?? item) { text(f"{item}") } }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [items, keys] = ["items", "row_keys"].map(|p| store.path(p));
    let table = store.create_keyed_table();
    store.set_keyed_table(keys, table).unwrap();
    assert!(store.set(items, int_items(&[1, 2, 3])));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[items, keys]),
        )
        .unwrap();
    let parent = mount.named_node("table").unwrap();
    let before = tree.children(parent).to_vec();
    store
        .upsert_keyed_entry(table, 2i64.into(), UiValue::I64(42))
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    let after = tree.children(parent);
    assert_eq!(after[0], before[0]);
    assert_ne!(after[1], before[1]);
    assert_eq!(after[2], before[2]);
    assert_eq!(tree.text_content(after[1]).unwrap().as_str(), "2");
}

#[test]
fn keyed_table_list_follows_the_new_selection() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly lists: KeyedTable<Int, List<Int>>
extern readonly active_key: Int
export component Main() {
    col &table { for item in (lookup(lists, active_key) ?? []) key item { text(f"{item}") } }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let [lists, active] = ["lists", "active_key"].map(|p| store.path(p));
    let table = store.create_keyed_table();
    store.set_keyed_table(lists, table).unwrap();
    for i in [1i64, 2] {
        store
            .upsert_keyed_entry(table, i.into(), int_items(&[i]))
            .unwrap();
    }
    assert!(store.set(active, UiValue::I64(1)));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[lists, active]),
        )
        .unwrap();
    let parent = mount.named_node("table").unwrap();
    assert!(store.set(active, UiValue::I64(2)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        tree.text_content(tree.children(parent)[0])
            .unwrap()
            .as_str(),
        "2"
    );
    store
        .upsert_keyed_entry(table, 2i64.into(), int_items(&[2, 9]))
        .unwrap();
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(parent).len(), 2);
    assert_eq!(
        tree.text_content(tree.children(parent)[1])
            .unwrap()
            .as_str(),
        "9"
    );
}

#[test]
fn keyed_host_slot_reports_retired_attachments() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
export component Main() { col { for item in items key item { host_slot(key: "editor") } } }
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let items = store.path("items");
    assert!(store.set(items, int_items(&[1, 2])));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[items]),
        )
        .unwrap();
    let slot = mount.host_slots("editor")[1];
    let host = tree.spawn(fret_core::NodeKind::Box, Default::default());
    tree.append_child(slot, host).unwrap();
    let nested = crate::store::MountToken(crate::store::next_id());
    store
        .register_mount(tree.id(), nested, &crate::MountId("nested".into()))
        .unwrap();
    store.set_mount_root(nested, host);
    assert_eq!(store.mount_at_root(tree.id(), host), Some(nested));
    let _ = mount.take_delta(&mut store);
    assert!(store.set(items, int_items(&[1])));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(mount.take_delta(&mut store).removed, vec![slot]);
    assert!(tree.kind(host).is_none());
    assert!(store.mount_at_root(tree.id(), host).is_none());
    assert!(store.mount_changes(nested).is_none());
}

#[test]
fn keyed_row_replaces_nodes_when_their_own_key_changes() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
export component Main() {
    col &table { for item in items key item % 10 { row(key: f"{item}") { text("editor") } } }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let items = store.path("items");
    assert!(store.set(items, int_items(&[1, 2])));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[items]),
        )
        .unwrap();
    let parent = mount.named_node("table").unwrap();
    let before = tree.children(parent).to_vec();
    let child = tree.children(before[1])[0];
    assert!(store.set(items, int_items(&[1, 12])));
    mount.flush(&mut tree, &mut store).unwrap();
    let after = tree.children(parent);
    assert_eq!(after[0], before[0]);
    assert_ne!(after[1], before[1]);
    assert_eq!(tree.key(after[1]), Some("12"));
    assert!(tree.kind(child).is_none());
}

#[test]
fn keyed_publication_rejects_stale_siblings_and_missing_event_scope_before_retirement() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
action choose() = "choose"
export component Main() {
    col &table { for item in items key item { row { on click => emit choose() } } }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let items = store.path("items");
    assert!(store.set(items, int_items(&[1, 2])));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_extern_paths(&[items])
                .with_actions(&["choose"]),
        )
        .unwrap();
    let parent = mount.named_node("table").unwrap();
    let before = tree.children(parent).to_vec();
    let generation = mount.structure_generation();
    let _ = mount.take_delta(&mut store);
    assert!(store.set(items, int_items(&[2, 3])));
    for disable_events in [false, true] {
        let plan = mount
            .prepare_structure(&mut tree, &mut store, None, None, Default::default())
            .unwrap()
            .unwrap();
        assert!(matches!(plan.payload, ReloadPayload::KeyedLoops(_)));
        let events = if disable_events {
            mount.bundle.lifecycle.events.event_scope.take()
        } else {
            tree.reorder_children(parent, &[before[1], before[0]])
                .unwrap();
            None
        };
        let expected = tree.children(parent).to_vec();
        assert!(
            mount
                .publish_reconciliation(*plan, &mut tree, &mut store)
                .is_err()
        );
        assert_eq!(tree.children(parent), expected);
        assert_eq!(mount.structure_generation(), generation);
        assert!(
            mount.bundle.scopes[0].keyed.is_some() && mount.bundle.lifecycle.invalidation.is_some()
        );
        assert_eq!(mount.bundle.nodes.live_len(), 3);
        assert_eq!(mount.bundle.instances.live_len(), 3);
        assert!(mount.take_delta(&mut store).removed.is_empty());
        if disable_events {
            mount.bundle.lifecycle.events.event_scope = events;
        } else {
            tree.reorder_children(parent, &before).unwrap();
        }
    }
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.children(parent)[0], before[1]);
    assert!(tree.kind(before[0]).is_none());
    assert!(mount.has_authored_event(tree.children(parent)[1], "click"));
}

#[test]
fn empty_keyed_range_reanchors_after_host_children() {
    let source = r#"@fret(1)
extern readonly items: List<Int>
export component Main() {
    host_slot &panel(key: "panel") {
        for item in items key item { text(f"{item}") }
        text &footer("footer")
    }
}"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let items = store.path("items");
    assert!(store.set(items, int_items(&[])));
    let paths = [items];
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let footer = mount.named_node("footer").unwrap();
    let host = tree.spawn(fret_core::NodeKind::Box, Default::default());
    tree.append_child(panel, host).unwrap();
    tree.reorder_children(panel, &[host, footer]).unwrap();
    let updated =
        FretBundle::compile_single_module(&source.replace(r#""footer""#, r#""summary""#)).unwrap();
    mount
        .reload(&updated, "Main", &mut tree, &mut store, options)
        .unwrap();
    assert_eq!(tree.children(panel), [host, footer]);
    assert!(store.set(items, int_items(&[7])));
    mount.flush(&mut tree, &mut store).unwrap();
    let children = tree.children(panel);
    assert_eq!(children[0], host);
    assert_eq!(children[2], footer);
    assert_eq!(tree.text_content(children[1]).unwrap().as_str(), "7");
}

#[test]
fn warmed_keyed_permutation_and_retirement_publish_without_allocating() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: List<Int>
extern readonly faded: Bool
skin Card { bg: #123456
    when .hover { bg: #234567 } }
export component Main() {
    col &list { for row in rows key row { frame(skin: Card, w: 10px, opacity: faded ? 0.5 : 1.0) } }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let rows = store.path("rows");
    let faded = store.path("faded");
    assert!(store.set(faded, false.into()));
    let list =
        |items: &[i64]| UiValue::from(items.iter().copied().map(UiValue::I64).collect::<Vec<_>>());
    assert!(store.set(rows, list(&[1, 2, 3, 4])));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[rows, faded]),
        )
        .unwrap();
    let parent = mount.named_node("list").unwrap();
    let _ = mount.take_delta(&mut store);
    for round in 0..6 {
        for items in [
            &[4, 3, 2, 1][..],
            &[4, 3],
            &[1, 2, 3, 4],
            &[],
            &[1, 2, 3, 4],
        ] {
            let before = tree.children(parent).len();
            assert!(store.set(rows, list(items)));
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
            let ReloadPayload::KeyedLoops(keyed) = &prepared.payload else {
                panic!("expected keyed update")
            };
            // The cold walk has already proved the shape before the first sort.
            assert!(keyed.reuses_shape(&mount), "{items:?}");
            let measured = allocation_counter::measure(|| {
                mount
                    .publish_reconciliation(*prepared, &mut tree, &mut store)
                    .unwrap();
            });
            assert_eq!(tree.children(parent).len(), items.len());
            let delta = mount.take_delta(&mut store);
            if round >= 2 && items.len() <= before {
                assert_eq!(delta.removed.len(), before - items.len());
                assert_eq!(measured.count_total, 0, "{items:?} {measured:?}");
                assert_eq!(measured.bytes_total, 0, "{items:?} {measured:?}");
            }
        }
    }
}

fn inactive_rows(revision: u64) -> crate::patch::VirtualAdapterSnapshot {
    crate::patch::VirtualAdapterSnapshot::new(
        1,
        revision,
        vec![(crate::ValueKey::U64(1), 1.into())],
        0..1,
        crate::patch::VirtualRowSize::Fixed(20.0),
    )
    .unwrap()
}

#[test]
fn in_place_structure_commits_inactive_adapter_changes() {
    for keyed in [true, false] {
        let source = if keyed {
            r#"@fret(1)
extern readonly items: List<Int>
export component Main() { col { for item in items key item { text(f"{item}") } } }"#
        } else {
            r#"@fret(1)
extern readonly shown: Bool
export component Main() { col { if shown { row &entry } text("stable") } }"#
        };
        let bundle = FretBundle::compile_single_module(source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let input = store.path(if keyed { "items" } else { "shown" });
        assert!(store.set(
            input,
            if keyed {
                int_items(&[1, 2])
            } else {
                false.into()
            }
        ));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[input]),
            )
            .unwrap();
        for attach in [true, false] {
            if attach {
                mount
                    .stage_virtual_adapter("inactive", inactive_rows(1))
                    .unwrap();
            } else {
                assert!(mount.remove_virtual_adapter("inactive"));
            }
            let next = if keyed {
                int_items(if attach { &[2, 3] } else { &[1, 2] })
            } else {
                attach.into()
            };
            assert!(store.set(input, next));
            let plan = mount
                .prepare_structure(
                    &mut tree,
                    &mut store,
                    Some(mount.requested_adapters()),
                    None,
                    Default::default(),
                )
                .unwrap()
                .unwrap();
            assert_eq!(matches!(plan.payload, ReloadPayload::KeyedLoops(_)), keyed);
            assert_eq!(plan.plan.scoped.is_some(), !keyed);
            mount
                .publish_update(
                    &mut tree,
                    &mut store,
                    Some(PreparedBundleUpdate::Structure(plan)),
                )
                .unwrap();
            assert_eq!(
                mount.host.virtual_adapters.get("inactive").is_some(),
                attach
            );
            assert!(!mount.host.staged_virtual.dirty);
        }
    }
}

#[test]
fn presentation_releases_outstanding_preview_leases() {
    use fret_core::behaviors::MotionProperty;
    let image =
        FretBundle::compile_single_module("@fret(1)\nexport component Main() { row &panel }")
            .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = image
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let generation = mount.structure_generation();
    mount.scratch.preview_paint.push(
        tree.lease_motion_sample(panel, MotionProperty::Opacity)
            .unwrap(),
    );
    assert!(tree.motion_sample_leased(panel, MotionProperty::Opacity));
    mount
        .reload(&image, "Main", &mut tree, &mut store, Default::default())
        .unwrap();
    assert_eq!(mount.structure_generation(), generation);
    assert!(!tree.motion_sample_leased(panel, MotionProperty::Opacity));
    assert!(mount.scratch.preview_paint.is_empty());
}

#[test]
fn presentation_updates_commit_staging_but_raw_replacements_supersede_it() {
    let image =
        FretBundle::compile_single_module("@fret(1)\nexport component Main() { row &panel }")
            .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = image
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    mount
        .stage_virtual_adapter("inactive", inactive_rows(1))
        .unwrap();
    let prepared = mount
        .prepare_replacement(
            &image,
            "Main",
            &mut tree,
            &mut store,
            Default::default(),
            Default::default(),
        )
        .unwrap();
    assert!(matches!(prepared, PreparedBundleUpdate::Presentation(_)));
    mount
        .publish_update(&mut tree, &mut store, Some(prepared))
        .unwrap();
    assert_eq!(
        mount.virtual_adapter_revision("inactive").unwrap().revision,
        1
    );
    mount
        .stage_virtual_adapter("inactive", inactive_rows(2))
        .unwrap();
    mount.scratch.children_dirty = true;
    let mut replacement = crate::patch::VirtualAdapters::default();
    replacement.insert("inactive", inactive_rows(3)).unwrap();
    let generation = mount.structure_generation();
    mount
        .reload(
            &image,
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&replacement),
        )
        .unwrap();
    assert_eq!(mount.structure_generation(), generation);
    assert!(!mount.host.staged_virtual.dirty && !mount.scratch.children_dirty);
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(
        mount.virtual_adapter_revision("inactive").unwrap().revision,
        3
    );
}

#[test]
fn full_and_presentation_reload_keep_host_assets_and_observations() {
    use fret_core::{CursorIcon, SeatId, layout::ViewportMetrics};
    use fret_render::{Icon, TextureId};
    let compile = |body: &str| {
        FretBundle::compile_single_module(&format!(
            "@fret(1)\nexport component Main() {{ {body} }}"
        ))
        .unwrap()
    };
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let environment = crate::SurfaceEnvironment::new(ViewportMetrics::new([320., 240.]), 2., 1.5);
    let icon =
        Icon::from_svg_bytes(br#"<svg viewBox="0 0 12 12"><path d="M0 0H10V10Z"/></svg>"#).unwrap();
    let icons = [([4; 16], icon.clone())];
    let named = [("logo", icon)];
    let textures = [([7; 16], TextureId(42))];
    let cursors = [([9; 16], CursorIcon::Crosshair)];
    let roles = [("player".into(), SeatId(2))];
    let options = BundleMountOptions::default()
        .with_input_roles(&roles)
        .with_named_icons(&named)
        .with_textures(&textures)
        .with_cursors(&cursors)
        .with_environment(environment)
        .with(|options| {
            options.icons = &icons;
            options.presentation_seat = SeatId(3);
            options.capture_properties = true;
        });
    let mut mount = compile("row")
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let lifetime = Arc::downgrade(&mount.host.lifetime);
    let generation = mount.structure_generation();
    let role_generations = mount.host.inputs.role_generations.clone();
    let seats = mount.host.inputs.seat_generations.clone();
    let presentation = mount.host.inputs.presentation_seat_generation;
    let current = std::ptr::from_ref(mount.bundle.as_ref());
    mount
        .stage_virtual_adapter("inactive", inactive_rows(1))
        .unwrap();
    let invalid = compile("row @input_seat(.unbound)");
    assert!(matches!(
        mount.reload(&invalid, "Main", &mut tree, &mut store, Default::default()),
        Err(BundleError::UnknownInputSeatRole)
    ));
    assert!(std::ptr::eq(current, mount.bundle.as_ref()));
    assert!(lifetime.ptr_eq(&Arc::downgrade(&mount.host.lifetime)));
    assert_eq!(mount.host.environment, Some(environment));
    assert_eq!(mount.host.host_environment, Some(environment));
    assert_eq!(mount.host.inputs.textures[&textures[0].0], textures[0].1);
    assert_eq!(mount.host.inputs.icons[&icons[0].0], icons[0].1);
    assert_eq!(mount.host.inputs.named_icons["logo"], named[0].1);
    assert_eq!(mount.host.inputs.cursors[&cursors[0].0], cursors[0].1);
    assert_eq!(mount.host.inputs.role_generations, role_generations);
    assert_eq!(mount.host.inputs.seat_generations, seats);
    assert_eq!(mount.host.inputs.presentation_seat_generation, presentation);
    assert!(mount.host.inputs.capture_properties && mount.has_staged_adapters());
    assert!(mount.host.virtual_adapters.get("inactive").is_none());
    for (revision, body) in [
        (1, "col { row(bg: #000000) }"),
        (2, "col { row(bg: #ffffff) }"),
    ] {
        if revision > 1 {
            mount
                .stage_virtual_adapter("inactive", inactive_rows(revision))
                .unwrap();
        }
        mount
            .reload(&compile(body), "Main", &mut tree, &mut store, options)
            .unwrap();
        assert_eq!(mount.structure_generation(), generation + 1);
        assert!(lifetime.ptr_eq(&Arc::downgrade(&mount.host.lifetime)));
        assert_eq!(mount.host.environment, Some(environment));
        assert_eq!(mount.host.host_environment, Some(environment));
        assert!(mount.host.inputs.capture_properties);
        assert!(!mount.host.staged_virtual.dirty && !mount.scratch.children_dirty);
        assert_eq!(
            mount
                .host
                .virtual_adapters
                .last_revision("inactive")
                .unwrap()
                .revision,
            revision
        );
        let inputs = &mount.host.inputs;
        assert_eq!(inputs.input_roles, roles);
        assert_eq!(inputs.role_generations, role_generations);
        assert_eq!(inputs.seat_generations, seats);
        assert_eq!(inputs.presentation_seat, SeatId(3));
        assert_eq!(inputs.presentation_seat_generation, presentation);
        assert_eq!(inputs.icons[&icons[0].0], icons[0].1);
        assert_eq!(inputs.named_icons["logo"], named[0].1);
        assert_eq!(inputs.textures[&textures[0].0], textures[0].1);
        assert_eq!(inputs.cursors[&cursors[0].0], cursors[0].1);
    }
}

#[test]
fn controller_reload_admits_paths_watched_by_the_binding_owner() {
    use crate::{
        MountId,
        patch::MountPublication,
        store::{MountToken, next_id},
    };
    struct Stage(crate::PathId);
    impl MountPublication for Stage {
        fn stage(
            &mut self,
            _: &UiTree,
            store: &mut DataStore,
            _: &MountedBundle,
            _: &[crate::frame::EditSettlement],
        ) {
            assert!(store.set(self.0, true.into()));
        }
    }
    let image = FretBundle::compile_single_module("@fret(1)\nextern readonly shown: Bool\nexport component Main() { if shown { row &entry } }").unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [store.path("shown")];
    assert!(store.set(paths[0], false.into()));
    let options = BundleMountOptions::default().with_extern_paths(&paths);
    let mut mount = image.mount("Main", &mut tree, &mut store, options).unwrap();
    let token = MountToken(next_id());
    store
        .register_mount(tree.id(), token, &MountId("binding-owner".into()))
        .unwrap();
    store.set_mount_root(token, mount.root());
    mount.bind_event_input(&mut tree, &mut store, token);
    store.watch(token, mount.structural_paths().collect());
    assert_ne!(mount.publication_owner(), Some(token));
    assert!(store.mount_reads_for_admission(tree.id(), token, paths[0]));
    store
        .reload_bundle_with(
            &mut tree,
            &mut mount,
            &image,
            "Main",
            options,
            &mut Stage(paths[0]),
        )
        .unwrap();
    assert!(mount.named_node("entry").is_some());
    assert_eq!(mount.host.binding_mount, Some(token));
    assert!(store.mount_reads_for_admission(tree.id(), token, paths[0]));
}

#[test]
fn keyed_replacement_reuses_unpinned_rows_and_renews_handlers() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
export component Main() {
    state chosen: Int = 0
    col {
        text &result(f"{chosen}")
        col &list { for item, index in items key item {
            row { button(focusable: true) { on click => set chosen = item + index }
                text(f"{item}:{index}") }
        } }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let items = store.path("items");
    assert!(store.set(items, int_items(&[1, 2, 3])));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[items]),
        )
        .unwrap();
    let parent = mount.named_node("list").unwrap();
    let [one, two, three] = tree.children(parent).try_into().unwrap();
    let button = tree.children(one)[0];
    let old = tree.occupant_id(button).unwrap();
    let _ = mount.take_delta(&mut store);
    assert!(store.set(items, int_items(&[2, 4, 5])));
    let plan = mount
        .prepare_structure(&mut tree, &mut store, None, None, Default::default())
        .unwrap()
        .unwrap();
    let ReloadPayload::KeyedLoops(keyed) = &plan.payload else {
        panic!("expected keyed update")
    };
    assert_eq!(keyed.staged_nodes(), 0);
    assert_eq!(keyed.recycled_nodes().count(), 6);
    mount
        .publish_reconciliation(*plan, &mut tree, &mut store)
        .unwrap();
    assert!(mount.take_delta(&mut store).spawned.is_empty());
    assert_eq!(tree.children(parent), [two, one, three]);
    assert!(!old.is_live_in(&tree));
    assert_eq!(
        tree.text_content(tree.children(one)[1]).unwrap().as_str(),
        "4:1"
    );
    assert!(tree.trigger(
        button,
        &fret_core::EventKind::Click,
        fret_core::ChangeSource::Mouse
    ));
    store.publish_frame(&mut tree, [&mut mount]).unwrap();
    assert_eq!(
        tree.text_content(mount.named_node("result").unwrap())
            .unwrap()
            .as_str(),
        "5"
    );
    tree.set_focus(Some(button));
    assert_eq!(tree.focused(), Some(button));
    assert!(store.set(items, int_items(&[2, 6, 7])));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(tree.kind(one).is_none());
    assert_eq!(tree.children(parent)[1], three);
    assert_eq!(
        tree.text_content(tree.children(three)[1]).unwrap().as_str(),
        "6:1"
    );
}

#[test]
fn unchanged_let_does_not_project_its_reader() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly seed: Int
export component Main() {
    let parity = seed % 2
    text &result(f"{parity}")
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let seed = store.path("seed");
    assert!(store.set(seed, 1.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[seed]),
        )
        .unwrap();
    for (value, projected) in [(2, 1), (4, 0), (5, 1)] {
        assert!(store.set(seed, UiValue::I64(value)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(mount.last_flush_node_count(), projected);
        assert_eq!(
            tree.text_content(mount.named_node("result").unwrap())
                .unwrap()
                .as_str(),
            (value % 2).to_string()
        );
    }
}

#[test]
fn warmed_window_alternates_cardinality_without_rebuilding() {
    use crate::patch::{VirtualAdapterSnapshot, VirtualRowSize};
    use fret_core::layout::{Display, LayoutPass, ViewportMetrics};
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly rows: VirtualAdapter<Int>
export component Main() {
    scroll_view &list(w: 100px, h: 800px) {
        for item in @virtual(rows, extent: 20px, capacity: 39, overscan: 0) {
            button(focusable: true, h: 20px) { text(f"{item}") }
        }
    }
}"#,
    )
    .unwrap();
    let snapshot = |revision, count, bad| {
        VirtualAdapterSnapshot::new(
            1,
            revision,
            (0..40)
                .map(|i| {
                    (
                        crate::ValueKey::U64(i),
                        if bad && i == 38 {
                            "bad".into()
                        } else {
                            UiValue::I64(i as i64)
                        },
                    )
                })
                .collect(),
            0..count,
            VirtualRowSize::Fixed(20.),
        )
        .unwrap()
        .with_order_revision(7)
    };
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 39, false)).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_virtual_adapters(&adapters),
        )
        .unwrap();
    let parent = mount.named_node("list").unwrap();
    let original = tree.children(parent).to_vec();
    let spare = original[38];
    let survivor = tree.occupant_id(original[37]).unwrap();
    let child = tree.children(spare)[0];
    mount.take_control_delta();
    let layout = || LayoutPass::new(ViewportMetrics::new([100., 800.]));
    tree.layout(layout());
    for (revision, count) in [(2, 38), (3, 39), (4, 38), (5, 39)] {
        let old = tree.occupant_id(spare).unwrap();
        let semantic = tree.semantics_id(spare);
        if count == 39 {
            assert!(
                mount
                    .set_virtual_adapter(
                        &mut tree,
                        &mut store,
                        "rows",
                        snapshot(revision, count, true)
                    )
                    .is_err()
            );
            assert!(old.is_live_in(&tree));
            assert!(!tree.is_painted(spare));
        }
        mount
            .stage_virtual_adapter("rows", snapshot(revision, count, false))
            .unwrap();
        let plan = mount
            .prepare_bundle_structure(
                &mut tree,
                &mut store,
                Some(mount.requested_adapters()),
                None,
                Default::default(),
            )
            .unwrap();
        let Some(PreparedBundleUpdate::Window(window)) = &plan else {
            panic!("unexpected structural rebuild")
        };
        assert!(window.reuses_geometry());
        mount.publish_update(&mut tree, &mut store, plan).unwrap();
        tree.layout(layout());
        assert_eq!(mount.bundle.virtual_windows["rows"][0].rows.len(), count);
        assert_eq!(tree.children(parent), original);
        assert!(survivor.is_live_in(&tree));
        assert!(!old.is_live_in(&tree));
        assert_eq!(tree.node_for_semantics_id(semantic), None);
        let delta = mount.take_control_delta();
        for node in [spare, child] {
            assert_eq!(mount.is_live_node(node), count == 39);
            assert_eq!(mount.live_nodes().any(|id| id == node), count == 39);
            assert_eq!(delta.removed.contains(&node), count == 38);
            assert_eq!(delta.spawned.contains(&node), count == 39);
        }
        if count == 38 {
            tree.set_control_hidden(spare, true);
            tree.set_control_hidden(spare, false);
        }
        let eligible = tree.eligibility(spare);
        assert_eq!(eligible.is_painted(), count == 39);
        assert_eq!(tree.is_painted(tree.children(spare)[0]), count == 39);
        assert_eq!(mount.virtual_row(&tree, spare).is_some(), count == 39);
        assert_eq!(eligible.is_a11y_projected(), count == 39);
        if count == 38 {
            assert_eq!(tree.effective_layout_display(spare), Some(Display::None));
            assert!(!eligible.is_pointer_hittable());
            assert_ne!(tree.hit_test(mount.root(), [5., 765.]), Some(spare));
            assert!(!tree.set_focus_in(mount.root(), spare));
            tree.tab_focus_from(mount.root(), original[37], false);
            assert_ne!(tree.focused(), Some(spare));
        }
    }
    mount
        .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(6, 38, false))
        .unwrap();
    assert!(mount.take_control_delta().removed.contains(&spare));
    let final_delta = mount.unmount_with_delta(&mut tree, &mut store).unwrap();
    assert!(!final_delta.removed.contains(&spare));
    assert!(tree.kind(spare).is_none());
}

mod display;
mod row_regressions;

#[test]
fn keyed_text_editor_never_inherits_a_departing_draft() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly items: List<Int>
extern draft: String
export component Main() {
    col &list { for item in items key item {
        text_input(value <=> draft using .enter, w: 120px, h: 24px)
    } }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let items = store.path("items");
    let draft = store.path("draft");
    assert!(store.set(items, int_items(&[1])));
    assert!(store.set(draft, "initial".into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[items, draft]),
        )
        .unwrap();
    let parent = mount.named_node("list").unwrap();
    let editor = tree.children(parent)[0];
    assert!(tree.set_focus_in(mount.root(), editor));
    assert!(
        tree.dispatch(
            mount.root(),
            fret_core::InputEvent::TextCommit("draft".into()),
            Default::default()
        )
        .consumed
    );
    assert_ne!(tree.text_edit(editor).unwrap().draft(), "initial");
    assert!(store.set(items, int_items(&[2])));
    mount.flush(&mut tree, &mut store).unwrap();
    let next = tree.children(parent)[0];
    assert_ne!(editor, next);
    assert!(tree.kind(editor).is_none());
    assert_eq!(tree.text_edit(next).unwrap().draft(), "initial");
}

#[test]
#[cfg(feature = "source")]
fn isolated_scopes_patch_only_their_own_slots_after_filtering() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly orders: List<Int>
extern readonly shown: Bool
extern readonly detail: Bool
state hits: Int = 0
component Label(value: Int) { text(f"{value}") }
export component Main() {
    col {
        row &header {
            text("start")
            if shown { text("a")
                if detail { text("b") } }
            if detail { text("c") }
            text("middle")
            if shown { text &tap("d") { on click => set hits = hits + 1 } }
            text("end")
        }
        col &table { for order in orders key order { Label(value: order) } }
        text &stable(f"{hits}") { on click => set hits = hits + 1 }
    }
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = ["orders", "shown", "detail"].map(|s| store.path(s));
    let items = |n: i64| UiValue::from((0..n).rev().map(UiValue::I64).collect::<Vec<_>>());
    assert!(store.set(paths[0], items(2000)));
    assert!(store.set(paths[1], false.into()));
    assert!(store.set(paths[2], false.into()));
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&paths),
        )
        .unwrap();
    let header = mount.named_node("header").unwrap();
    let table = mount.named_node("table").unwrap();
    let stable = mount.named_node("stable").unwrap();
    let token = mount.publication_owner().unwrap();
    let route = store.bundle_route_generations(tree.id(), stable);
    let id = tree.children(table)[1999];
    let slot = mount.node_index(id).unwrap();
    let frame = mount.bundle.nodes[slot].instance;
    let node_ptr = std::ptr::from_ref(&mount.bundle.nodes[slot]);
    let frame_ptr = std::ptr::from_ref(&mount.bundle.instances[frame]);
    let dirty = mount.bundle.lifecycle.invalidation.as_ref().unwrap();
    let argument = mount.bundle.instances[frame].actuals[0].slot;
    let graph = dirty.value_step_address(frame, argument);
    for (count, shown, detail, expected) in [
        (2000, true, true, "startabcmiddledend"),
        (2000, true, false, "startamiddledend"),
        (17, false, true, "startcmiddleend"),
        (17, true, true, "startabcmiddledend"),
        (17, false, false, "startmiddleend"),
        (850, true, false, "startamiddledend"),
    ] {
        if store.set(paths[0], items(count)) {
            mount.flush(&mut tree, &mut store).unwrap();
            assert!(mount.bundle.nodes.live_len() < mount.bundle.nodes.len());
        }
        let _ = store.set(paths[1], shown.into());
        let _ = store.set(paths[2], detail.into());
        let plan = mount
            .prepare_structure(
                &mut tree,
                &mut store,
                None,
                None,
                BundleReconcile::default(),
            )
            .unwrap()
            .unwrap();
        assert!(plan.candidate().unwrap().bundle.nodes.len() <= 4);
        mount
            .publish_reconciliation(*plan, &mut tree, &mut store)
            .unwrap();
        assert_eq!(
            tree.children(header)
                .iter()
                .map(|&id| tree.text_content(id).unwrap().as_str())
                .collect::<String>(),
            expected
        );
        assert_eq!(mount.node_index(id), Some(slot));
        assert!(std::ptr::eq(node_ptr, &mount.bundle.nodes[slot]));
        assert!(std::ptr::eq(frame_ptr, &mount.bundle.instances[frame]));
        let dirty = mount.bundle.lifecycle.invalidation.as_ref().unwrap();
        assert_eq!(graph, dirty.value_step_address(frame, argument));
        assert_eq!(mount.publication_owner(), Some(token));
        assert_eq!(store.bundle_route_generations(tree.id(), stable), route);
        assert_eq!(mount.named_node("tap").is_some(), shown);
        if shown {
            let tap = mount.named_node("tap").unwrap();
            assert!(mount.has_authored_event(tap, "click"));
            assert!(tree.trigger(
                tap,
                &fret_core::EventKind::Click,
                fret_core::ChangeSource::Mouse
            ));
            let _ = store.drain_actions(&mut tree);
            mount.flush(&mut tree, &mut store).unwrap();
        }
    }
    assert_eq!(tree.text_content(stable).unwrap().as_str(), "4");
}
