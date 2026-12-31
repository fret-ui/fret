use fret_core::UiTree;
use fret_data::{
    DataStore, MountId, SandboxPolicy,
    runtime::{
        BundleError, BundleMountOptions, DEFAULT_MAX_MOUNT_NODES, FretBundle,
        MAX_CONFIGURABLE_MOUNT_NODES, MountLimitResource,
    },
};

fn assert_limit(error: BundleError, expected: MountLimitResource, count: usize, max: usize) {
    assert_eq!(error.diagnostic_code(), "W603");
    let message = error.to_string();
    let BundleError::MountLimit {
        resource,
        attempted,
        limit,
    } = error
    else {
        panic!("{message}");
    };
    assert_eq!((resource, attempted, limit), (expected, count, max));
    assert!(message.starts_with("W603:"));
    if resource == MountLimitResource::VirtualCapacity {
        assert!(message.contains(&format!("@virtual capacity {count}")));
        assert!(message.contains(&format!("1..={max}")));
    } else {
        assert!(message.contains(&format!("({count} > {max})")), "{message}");
    }
    if matches!(
        resource,
        MountLimitResource::Nodes | MountLimitResource::Frames
    ) {
        assert!(message.contains("BundleMountOptions::max_mount_nodes"));
        assert!(message.contains("@virtual"));
    }
    if resource == MountLimitResource::BoundedLoopItems {
        assert!(message.contains("loop exceeds its @bounded maximum"));
    }
}

#[test]
fn node_budget_is_monotone_in_both_host_and_sandbox_limits() {
    let options = BundleMountOptions::default();
    assert_eq!(options.max_mount_nodes, None);
    assert_eq!(options.effective_max_mount_nodes(), DEFAULT_MAX_MOUNT_NODES);
    assert_eq!(DEFAULT_MAX_MOUNT_NODES, 262_144);
    let unlimited = options.with_max_mount_nodes(usize::MAX);
    assert_eq!(
        unlimited.effective_max_mount_nodes(),
        MAX_CONFIGURABLE_MOUNT_NODES
    );
    let namespace = MountId("mod.budget".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    assert_eq!(
        unlimited
            .with(|o| o.sandbox = Some(&policy))
            .effective_max_mount_nodes(),
        4096
    );
    let caps = [usize::MAX, 262_145, 32_769, 4096, 100, 2, 1, 0];
    let mut previous = [usize::MAX; 8];
    let bundle = FretBundle::from_fretb(
        include_bytes!("fixtures/journal.fretb"),
        &Default::default(),
    )
    .unwrap();
    for sandbox_max in caps {
        policy.limits.max_nodes = sandbox_max;
        let mut looser = usize::MAX;
        for (prior, host_max) in previous.iter_mut().zip(caps) {
            let restricted = options.with_max_mount_nodes(host_max).with(|o| {
                o.sandbox = Some(&policy);
                o.namespace = Some(&namespace);
            });
            let limit = restricted.effective_max_mount_nodes();
            assert_eq!(limit, host_max.min(sandbox_max).min(32_768));
            assert!(limit <= *prior && limit <= looser);
            *prior = limit;
            looser = limit;
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            let result = bundle.mount("Main", &mut tree, &mut store, restricted);
            assert_eq!(result.is_ok(), limit >= 1, "{result:?}");
            if result.is_err() {
                assert_eq!(tree.len(), 0);
            }
        }
    }
}

#[test]
fn zero_rejects_the_root_and_presentation_reload_cannot_skip_a_tighter_cap() {
    let bundle = FretBundle::from_fretb(super::mount::IMAGE, &Default::default()).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let options = BundleMountOptions::default();
    let error = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            options.with_max_mount_nodes(0),
        )
        .unwrap_err();
    assert_limit(error, MountLimitResource::Nodes, 1, 0);
    assert_eq!(tree.len(), 0);
    let mut mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            options.with_max_mount_nodes(2),
        )
        .unwrap();
    let detail = mount.named_node("detail").unwrap();
    let count = tree.len();
    let error = mount
        .reload(
            &bundle,
            "Main",
            &mut tree,
            &mut store,
            options.with_max_mount_nodes(1),
        )
        .unwrap_err();
    assert_limit(error, MountLimitResource::Nodes, 2, 1);
    assert_eq!(tree.len(), count);
    assert_eq!(mount.named_node("detail"), Some(detail));
}

#[cfg(feature = "source")]
mod source {
    use super::*;
    use fret_data::UiValue;

    const LIST: &str = r#"@fret(1)
extern readonly items: List<Int>
export component Main() {
    col &list {
        for item in items key item { row }
    }
}"#;

    #[test]
    fn explicit_trust_matches_default_without_relaxing_a_restricted_mount() {
        let bundle = FretBundle::compile_single_module(LIST).unwrap();
        let trusted = SandboxPolicy::trusted();
        let namespace = MountId("mod.budget".into());
        let mut restricted = SandboxPolicy::for_mount(namespace.clone());
        restricted.limits.max_nodes = 2;
        let small =
            FretBundle::compile_single_module("@fret(1)\nexport component Main() { row &kept }")
                .unwrap();
        let large = FretBundle::compile_single_module(
            "@fret(1)\nexport component Main() { col { row; row } }",
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths = [store.path("items")];
        assert!(store.set(paths[0], rows(4097)));
        for sandbox in [None, Some(&trusted)] {
            let options = BundleMountOptions::default()
                .with_extern_paths(&paths)
                .with(|o| o.sandbox = sandbox);
            assert_eq!(options.effective_max_mount_nodes(), DEFAULT_MAX_MOUNT_NODES);
            let mut mount = bundle
                .mount("Main", &mut tree, &mut store, options)
                .unwrap();
            assert_eq!(tree.children(mount.named_node("list").unwrap()).len(), 4097);
            assert!(mount.sandbox_policy().is_none());
            mount
                .reload(&bundle, "Main", &mut tree, &mut store, options)
                .unwrap();
        }
        let options = BundleMountOptions::default().with(|o| {
            o.namespace = Some(&namespace);
            o.sandbox = Some(&restricted);
        });
        assert_eq!(options.effective_max_mount_nodes(), 2);
        let mut mount = small.mount("Main", &mut tree, &mut store, options).unwrap();
        let kept = mount.named_node("kept").unwrap();
        let replacement = options.with(|o| o.sandbox = Some(&trusted));
        mount
            .reload(&small, "Main", &mut tree, &mut store, replacement)
            .unwrap();
        assert_eq!(mount.sandbox_policy().unwrap().limits.max_nodes, 2);
        let error = mount
            .reload(&large, "Main", &mut tree, &mut store, replacement)
            .unwrap_err();
        assert!(
            matches!(error,BundleError::Sandbox(issue) if issue.kind() == &fret_data::ValidationKind::Limit(fret_data::SandboxLimit::Nodes))
        );
        assert_eq!(mount.named_node("kept"), Some(kept));
    }

    #[test]
    fn loop_frames_and_emitted_nodes_have_independent_limits() {
        for (body, count, expected) in [
            ("if item == 0 { row }", 2, 2),
            ("if item < 0 { row }", 2, 1),
            ("row; row", 0, 1),
            ("row; row", 1, 3),
        ] {
            let source = LIST.replace(
                "for item in items key item { row }",
                &format!("row; for item in items key item {{ {body} }}"),
            );
            let bundle = FretBundle::compile_single_module(&source).unwrap();
            let (mut tree, mut store) = (UiTree::new(), DataStore::new());
            let paths = [store.path("items")];
            assert!(store.set(paths[0], rows(count)));
            let result = bundle.mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&paths)
                    .with_max_mount_nodes(3),
            );
            if expected + 1 > 3 {
                assert_limit(result.unwrap_err(), MountLimitResource::Nodes, 4, 3);
                assert_eq!(tree.len(), 0);
            } else {
                let mount = result.unwrap();
                assert_eq!(
                    tree.children(mount.named_node("list").unwrap()).len(),
                    expected
                );
            }
        }
    }

    const ORDERS: &str = r#"@fret(1)
struct Order { id: Int, title: String }
extern readonly orders: List<Order>
export component Main() {
    col &list { for order in orders key order.id { text(order.title) } }
}"#;

    fn orders(count: i64) -> UiValue {
        (0..count)
            .map(|id| UiValue::List([UiValue::I64(id), UiValue::from("Order")].into()))
            .collect::<Vec<_>>()
            .into()
    }

    #[test]
    fn large_extern_records_mount_and_grow_without_expression_storage() {
        let bundle = FretBundle::compile_single_module(ORDERS).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths = [store.path("orders")];
        assert!(store.set(paths[0], orders(25_000)));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&paths),
            )
            .unwrap();
        let list = mount.named_node("list").unwrap();
        assert_eq!(tree.children(list).len(), 25_000);
        for count in [2, 25_001] {
            assert!(store.set(paths[0], orders(count)));
            mount.flush(&mut tree, &mut store).unwrap();
            let children = tree.children(list);
            assert_eq!(children.len(), count as usize);
            assert_eq!(
                tree.text_content(*children.last().unwrap())
                    .unwrap()
                    .as_str(),
                "Order"
            );
        }
    }

    #[test]
    fn computed_loop_bounds_error_preserves_previous_rows_and_recovers() {
        let source = ORDERS.replace("in orders key", "in (use_orders ? orders : other) key").replace("export component", "extern readonly use_orders: Bool\nextern readonly other: List<Order>\nexport component");
        let bundle = FretBundle::compile_single_module(&source).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let paths = ["orders", "use_orders", "other"].map(|name| store.path(name));
        assert!(store.set(paths[0], orders(1)));
        assert!(store.set(paths[1], true.into()));
        assert!(store.set(paths[2], orders(0)));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&paths),
            )
            .unwrap();
        let list = mount.named_node("list").unwrap();
        let prior = tree.children(list).to_vec();
        assert_eq!(prior.len(), 1);
        assert!(store.set(paths[0], orders(25_000)));
        let error = mount.flush(&mut tree, &mut store).unwrap_err();
        assert!(
            matches!(
                error,
                BundleError::Runtime {
                    message: "expression projection is out of bounds or uninitialized",
                    ..
                }
            ),
            "{error:?}"
        );
        assert_eq!(tree.children(list), prior);
        assert!(store.set(paths[0], orders(2)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.children(list).len(), 2);
    }

    fn rows(count: i64) -> UiValue {
        (0..count).map(UiValue::I64).collect::<Vec<_>>().into()
    }

    #[test]
    fn trusted_app_expands_past_the_old_ceiling_and_reports_custom_limits() {
        let bounded = LIST.replace("for item in items key item { row }", "for group in [0] key group { for item in items key item @bounded(max: 40000) { row } }");
        let bundle = FretBundle::compile_single_module(&bounded).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let items = store.path("items");
        let paths = [items];
        let options = BundleMountOptions::default().with_extern_paths(&paths);
        assert!(store.set(items, rows(70_000)));
        let error = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                options.with_max_mount_nodes(100),
            )
            .unwrap_err();
        assert_limit(error, MountLimitResource::BoundedLoopItems, 70_000, 40_000);
        assert!(store.set(items, rows(35_000)));
        let error = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                options.with_max_mount_nodes(100),
            )
            .unwrap_err();
        assert_limit(error, MountLimitResource::Frames, 35_002, 100);
        assert_eq!(tree.len(), 0);
        let mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        assert_eq!(
            tree.children(mount.named_node("list").unwrap()).len(),
            35_000
        );
    }

    #[test]
    fn keyed_growth_is_atomic_and_honors_reloaded_limits() {
        let bundle = FretBundle::compile_single_module(LIST).unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let items = store.path("items");
        let paths = [items];
        let options = BundleMountOptions::default().with_extern_paths(&paths);
        assert!(store.set(items, rows(2)));
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        mount
            .reload(
                &bundle,
                "Main",
                &mut tree,
                &mut store,
                options.with_max_mount_nodes(3),
            )
            .unwrap();
        let list = mount.named_node("list").unwrap();
        let live = tree.children(list).to_vec();
        let count = tree.len();
        assert!(store.set(items, rows(3)));
        let error = mount.flush(&mut tree, &mut store).unwrap_err();
        assert_limit(error, MountLimitResource::Nodes, 4, 3);
        assert_eq!(tree.len(), count);
        assert_eq!(tree.children(list), live);
        assert_eq!(mount.named_node("list"), Some(list));
        assert!(store.set(items, rows(1)));
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(tree.children(list), &live[..1]);
    }

    #[test]
    fn sandbox_reload_cannot_drop_or_raise_the_admitted_policy() {
        use fret_data::{SandboxLimit, ValidationKind};
        let original = FretBundle::compile_single_module(
            "@fret(1)
export component Main() { row &kept }",
        )
        .unwrap();
        let expanded = FretBundle::compile_single_module(
            "@fret(1)
export component Main() { for item in [1, 2, 3] key item { row } }",
        )
        .unwrap();
        let namespace = MountId("mod.budget".into());
        let mut policy = SandboxPolicy::for_mount(namespace.clone());
        policy.limits.max_nodes = 2;
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let options = BundleMountOptions::default().with_max_mount_nodes(usize::MAX);
        let mut mount = original
            .mount(
                "Main",
                &mut tree,
                &mut store,
                options.with(|o| {
                    o.namespace = Some(&namespace);
                    o.sandbox = Some(&policy);
                }),
            )
            .unwrap();
        let kept = mount.named_node("kept").unwrap();
        policy.limits.max_nodes = 100;
        for replacement in [options, options.with(|o| o.sandbox = Some(&policy))] {
            let error = mount
                .reload(&expanded, "Main", &mut tree, &mut store, replacement)
                .unwrap_err();
            assert!(
                matches!(error, BundleError::Sandbox(issue) if issue.kind() == &ValidationKind::Limit(SandboxLimit::Nodes))
            );
            assert_eq!(mount.sandbox_policy().unwrap().limits.max_nodes, 2);
            assert_eq!(mount.named_node("kept"), Some(kept));
        }
    }

    #[test]
    fn scoped_growth_counts_nodes_outside_the_changed_branch() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly show: Bool
export component Main() {
    col &list {
        row &kept
        if show { row }
    }
}"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let show = store.path("show");
        assert!(store.set(show, false.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_extern_paths(&[show])
                    .with_max_mount_nodes(2),
            )
            .unwrap();
        let list = mount.named_node("list").unwrap();
        let kept = mount.named_node("kept").unwrap();
        assert!(store.set(show, true.into()));
        let error = mount.flush(&mut tree, &mut store).unwrap_err();
        assert_limit(error, MountLimitResource::Nodes, 3, 2);
        assert_eq!(tree.children(list), &[kept]);
    }

    #[test]
    fn frame_and_virtual_capacity_failures_identify_the_resource() {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        for (source, resource, attempted) in [
            (
                r#"@fret(1)
component Child() { row }
export component Main() { Child() }"#,
                MountLimitResource::Frames,
                2,
            ),
            (
                r#"@fret(1)
extern readonly items: VirtualAdapter<Int>
export component Main() {
    scroll_view(w: 100px, h: 20px) {
        for item in @virtual(items, extent: 20px, capacity: 8, overscan: 0) { row }
    }
}"#,
                MountLimitResource::VirtualCapacity,
                8,
            ),
        ] {
            let bundle = FretBundle::compile_single_module(source).unwrap();
            let error = bundle
                .mount(
                    "Main",
                    &mut tree,
                    &mut store,
                    BundleMountOptions::default().with_max_mount_nodes(1),
                )
                .unwrap_err();
            assert_limit(error, resource, attempted, 1);
            assert_eq!(tree.len(), 0);
        }
    }
}
