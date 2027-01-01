use fret_core::{
    NodeId, PseudoState, UiTree, UiValue,
    behaviors::{BehindPolicy, OffscreenPolicy, PlacementPipeline, PlacementStep},
    layout::{LayoutPass, RootSizing, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment,
    patch::TagSpec,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
    schema::PartSpec,
};
use std::collections::BTreeMap;

const CONTROLS: &[TagSpec] = &[
    TagSpec::new("switch", &[])
        .with_wire_id(7)
        .with_parts(&[PartSpec::required("trigger"), PartSpec::optional("track")]),
    TagSpec::new("menu", &[]).with_wire_id(27).with_parts(&[
        PartSpec::optional("trigger"),
        PartSpec::optional("menu_sub_trigger"),
        PartSpec::required("content"),
    ]),
];

const DASHBOARD: &str = r#"@fret(1)
struct Order { id: Int, title: String }
extern readonly page_kind: Int
extern readonly compare: Bool
extern readonly bars: List<Int>
extern readonly orders: List<Order>
extern readonly checked: Bool
extern readonly expanded: Bool
component Switch() wraps headless::Switch {
    out enabled: Bool = checked
    row &trigger(w: 40px, h: 24px) @wire(headless::Switch::Trigger) {
        frame &track(opacity: 0.25) @wire(headless::Switch::Track) @visual_from(&trigger, .checked) {
            when .checked { opacity: 1.0 }
        }
    }
}
component ExportMenu() wraps headless::Menu {
    col &panel(w: 200px, h: 100px) @portal_host(space: .local, clip: .panel, modal: .local) {
        row &button(w: 40px, h: 20px) @wire(headless::Menu::Trigger)
        frame &popup(w: 60px, h: 20px, open: expanded) @wire(headless::Menu::Content)
            @portal(to: &panel) @anchor_to(&button, placement: .bottom_start, gap: 2vw)
    }
}
component OrderItem(order: Order) {
    row(opacity: order.id % 2 == 0 ? 1.0 : 0.5) { text(order.title) }
}
component Pair(bar: Int) { row { text(f"Pair {bar}") } }
component ChartCard() {
    col {
        for bar in bars key bar {
            if !compare { text(f"Solo {bar}") } else { Pair(bar: bar) }
        }
    }
}
export component Main() {
    col {
        if page_kind == 0 {
            ChartCard &chart()
            col &table { for order in orders key order.id { OrderItem(order: order) } }
        } else { text &other("Archived") }
        Switch &toggle()
        text &status(&toggle.enabled ? "On" : "Off")
        ExportMenu &exporter()
    }
}
"#;

fn order(id: i64, title: UiValue) -> UiValue {
    UiValue::Object(
        BTreeMap::from([("id".into(), UiValue::I64(id)), ("title".into(), title)]).into(),
    )
}

fn orders(ids: impl Iterator<Item = i64>) -> UiValue {
    ids.map(|id| order(id, format!("Order {id}").into()))
        .collect::<Vec<_>>()
        .into()
}

fn dashboard() -> (MountedBundle, UiTree, DataStore) {
    mount_dashboard(DASHBOARD)
}

fn mount_dashboard(source: &str) -> (MountedBundle, UiTree, DataStore) {
    dashboard_with_orders(source, orders(0..100))
}

fn dashboard_with_orders(source: &str, initial: UiValue) -> (MountedBundle, UiTree, DataStore) {
    let bundle = FretBundle::compile_single_module_with_tags(source, CONTROLS).unwrap();
    let order = (fret_loader::FIRST_NOMINAL_TYPE_ID..fret_loader::NULLABLE_TYPE_BIT)
        .find(|&ty| bundle.nominal_kind(ty) == Some(fret_loader::NominalTypeKind::Struct))
        .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let paths = [
        "page_kind",
        "compare",
        "bars",
        "orders",
        "checked",
        "expanded",
    ]
    .map(|name| store.path(name));
    for (path, value) in paths.into_iter().zip([
        0.into(),
        false.into(),
        UiValue::from(vec![1.into(), 2.into(), 3.into()]),
        initial,
        false.into(),
        false.into(),
    ]) {
        assert!(store.set(path, value));
    }
    let mount = bundle
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_tags(CONTROLS)
                .with_extern_paths(&paths)
                .with_record_fields(&[(order, &["id", "title"])]),
        )
        .unwrap();
    (mount, tree, store)
}

// The controller preflight visits exactly the staged candidate. A full plan
// can preserve every NodeId, so identity checks alone would miss a regression.
fn flush(mount: &mut MountedBundle, tree: &mut UiTree, store: &mut DataStore) -> usize {
    let mut visited = 0;
    mount
        .flush_with_controllers(tree, store, false, &|_, _| None, |_, _, _| visited += 1)
        .unwrap();
    visited
}

fn rows(mount: &MountedBundle, tree: &UiTree) -> Vec<(NodeId, NodeId)> {
    tree.children(mount.named_node("table").unwrap())
        .iter()
        .map(|&node| (node, tree.children(node)[0]))
        .collect()
}

fn change(
    mount: &mut MountedBundle,
    tree: &mut UiTree,
    store: &mut DataStore,
    key: &str,
    value: UiValue,
) -> usize {
    let path = store.path(key);
    assert!(store.set(path, value));
    flush(mount, tree, store)
}

fn chart(mount: &MountedBundle, tree: &UiTree, compare: bool) {
    let bars = tree.children(mount.named_node("chart").unwrap());
    assert_eq!(bars.len(), 3);
    for (i, &bar) in bars.iter().enumerate() {
        let (label, kind) = if compare {
            (tree.children(bar)[0], "Pair")
        } else {
            (bar, "Solo")
        };
        assert_eq!(
            tree.text_content(label).unwrap().as_str(),
            format!("{kind} {}", i + 1)
        );
    }
}

fn controls(mount: &MountedBundle, tree: &UiTree) -> [NodeId; 5] {
    let toggle = mount.named_node("toggle").unwrap();
    let track = tree.children(toggle)[0];
    let menu = mount.named_node("exporter").unwrap();
    let [trigger, popup] = tree.children(menu) else {
        panic!("missing menu parts")
    };
    assert_eq!(mount.wire_owner(track), Some(toggle));
    assert_eq!(mount.wire_owner(*trigger), Some(menu));
    assert_eq!(mount.wire_owner(*popup), Some(menu));
    [toggle, track, menu, *trigger, *popup]
}

fn check_switch(
    mount: &mut MountedBundle,
    tree: &mut UiTree,
    store: &mut DataStore,
    checked: bool,
) {
    let [toggle, track, ..] = controls(mount, tree);
    tree.set_pseudo_state(toggle, PseudoState::CHECKED, checked);
    assert_eq!(change(mount, tree, store, "checked", checked.into()), 0);
    assert_eq!(
        tree.style(track).unwrap().opacity,
        if checked { 1.0 } else { 0.25 }
    );
    let status = mount.named_node("status").unwrap();
    assert_eq!(
        tree.text_content(status).unwrap().as_str(),
        if checked { "On" } else { "Off" }
    );
}

fn sort(mount: &mut MountedBundle, tree: &mut UiTree, store: &mut DataStore) {
    let before = rows(mount, tree);
    let _ = mount.take_delta(store);
    assert_eq!(
        change(mount, tree, store, "orders", orders((0..100).rev())),
        0
    );
    let delta = mount.take_delta(store);
    assert!(delta.spawned.is_empty() && delta.removed.is_empty());
    assert_eq!(delta.reordered, [mount.named_node("table").unwrap()]);
    assert_eq!(mount.last_flush_node_count(), 0);
    assert_eq!(
        rows(mount, tree),
        before.into_iter().rev().collect::<Vec<_>>()
    );
}

#[test]
fn scoped_chart_and_nested_component_rows() {
    let (mut mount, mut tree, mut store) = dashboard();
    let original = rows(&mount, &tree);
    let outside = controls(&mount, &tree);
    assert_eq!(original.len(), 100);
    chart(&mount, &tree, false);
    assert_eq!(
        change(&mut mount, &mut tree, &mut store, "compare", true.into()),
        6
    );
    assert_eq!(rows(&mount, &tree), original);
    chart(&mount, &tree, true);
    assert_eq!(outside, controls(&mount, &tree));
    check_switch(&mut mount, &mut tree, &mut store, true);
    sort(&mut mount, &mut tree, &mut store);
    assert_eq!(
        change(
            &mut mount,
            &mut tree,
            &mut store,
            "orders",
            orders((0..100).step_by(2))
        ),
        0
    );
    assert_eq!(
        rows(&mount, &tree),
        original.iter().copied().step_by(2).collect::<Vec<_>>()
    );
    for &(root, child) in original.iter().skip(1).step_by(2) {
        assert!(tree.kind(root).is_none() && tree.kind(child).is_none());
    }
    assert_eq!(outside, controls(&mount, &tree));
    assert_eq!(
        change(&mut mount, &mut tree, &mut store, "orders", orders(0..100)),
        0
    );
    let restored = rows(&mount, &tree);
    assert_eq!(restored.len(), 100);
    for (i, &(root, label)) in restored.iter().enumerate() {
        if i % 2 == 0 {
            assert_eq!((root, label), original[i]);
        }
        assert_eq!(
            tree.text_content(label).unwrap().as_str(),
            format!("Order {i}")
        );
        assert_eq!(
            tree.style(root).unwrap().opacity,
            if i % 2 == 0 { 1.0 } else { 0.5 }
        );
    }
    assert_eq!(outside, controls(&mount, &tree));
    // Reused slots must still propagate a changed payload with the same key.
    let updated = (0..100)
        .map(|id| {
            order(
                id,
                if id == 51 {
                    "Shipped".into()
                } else {
                    format!("Order {id}").into()
                },
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        change(&mut mount, &mut tree, &mut store, "orders", updated.into()),
        0
    );
    assert_eq!(
        tree.text_content(restored[51].1).unwrap().as_str(),
        "Shipped"
    );
    assert_eq!(rows(&mount, &tree), restored);
    change(&mut mount, &mut tree, &mut store, "orders", orders(0..100));
    check_switch(&mut mount, &mut tree, &mut store, false);
    change(&mut mount, &mut tree, &mut store, "page_kind", 1.into());
    assert!(mount.named_node("table").is_none());
    assert!(mount.named_node("other").is_some());
    change(&mut mount, &mut tree, &mut store, "page_kind", 0.into());
    assert_eq!(outside, controls(&mount, &tree));
    sort(&mut mount, &mut tree, &mut store);
    let sorted = rows(&mount, &tree);
    assert_eq!(
        change(&mut mount, &mut tree, &mut store, "compare", false.into()),
        3
    );
    chart(&mount, &tree, false);
    assert_eq!(rows(&mount, &tree), sorted);
    check_switch(&mut mount, &mut tree, &mut store, true);
    change(&mut mount, &mut tree, &mut store, "expanded", true.into());
    assert!(tree.opening_id(outside[4]).is_some());
}

#[test]
fn placement_resizes_do_not_stage_closed_or_open_menus() {
    let (mut mount, mut tree, mut store) = dashboard();
    let [.., trigger, popup] = controls(&mount, &tree);
    for open in [false, true] {
        if open {
            assert!(change(&mut mount, &mut tree, &mut store, "expanded", true.into()) > 0);
            assert!(tree.opening_id(popup).is_some());
            flush(&mut mount, &mut tree, &mut store);
        }
        let generation = mount.structure_generation();
        let opening = tree.opening_id(popup);
        for width in [600., 701., 800., 901.] {
            let viewport = ViewportMetrics::new([width, 400.]);
            tree.layout(LayoutPass::new(viewport).for_root(mount.root(), RootSizing::Surface));
            if open || width >= 800. {
                mount.set_surface_environment(SurfaceEnvironment::new(viewport, 1., 1.));
            }
            assert_eq!(flush(&mut mount, &mut tree, &mut store), 0);
            assert_eq!(mount.structure_generation(), generation);
            assert_eq!(tree.opening_id(popup), opening);
            let spec = mount.portal_spec(popup, &tree, &store).unwrap();
            assert_eq!(spec.anchor(), tree.occupant_id(trigger));
            let expected = PlacementPipeline::try_from_steps(&[PlacementStep::Offset {
                main: width / 50.0,
                cross: 0.0,
            }])
            .unwrap()
            .with_anchor_projection(BehindPolicy::Hide, OffscreenPolicy::Visible);
            assert_eq!(spec.floating().unwrap().policy().pipeline, expected);
        }
    }
}

#[test]
fn forwarded_indices_follow_their_rows_across_slot_reuse_and_growth() {
    let source = DASHBOARD
        .replace(
            "OrderItem(order: Order)",
            "OrderItem(order: Order, position: Int)",
        )
        .replace("text(order.title)", r#"text(f"{position}: {order.title}")"#)
        .replace("for order in orders", "for order, position in orders")
        .replace(
            "OrderItem(order: order)",
            "OrderItem(order: order, position: position)",
        );
    let (mut mount, mut tree, mut store) = mount_dashboard(&source);
    let outside = controls(&mount, &tree);
    for ids in [
        (0..100).rev().collect::<Vec<_>>(),
        (20..70).collect(),
        (30..80).collect(),
        vec![],
        (0..100).collect(),
        (0..100).rev().collect(),
        (0..120).collect(),
        (0..120).rev().collect(),
    ] {
        assert_eq!(
            change(
                &mut mount,
                &mut tree,
                &mut store,
                "orders",
                orders(ids.iter().copied())
            ),
            0
        );
        let current = rows(&mount, &tree);
        assert_eq!(current.len(), ids.len());
        for (position, (id, (_, label))) in ids.into_iter().zip(current).enumerate() {
            assert_eq!(
                tree.text_content(label).unwrap().as_str(),
                format!("{position}: Order {id}")
            );
        }
        assert_eq!(outside, controls(&mount, &tree));
    }
}

#[test]
fn viewport_driven_opening_still_requires_admission() {
    let source = DASHBOARD.replace("open: expanded", "open: expanded || $view.w > 700px");
    let (mut mount, mut tree, mut store) = mount_dashboard(&source);
    let [.., popup] = controls(&mount, &tree);
    for width in [600., 800.] {
        let viewport = ViewportMetrics::new([width, 400.]);
        mount.set_surface_environment(SurfaceEnvironment::new(viewport, 1., 1.));
        let staged = flush(&mut mount, &mut tree, &mut store);
        if width > 700. {
            assert!(staged > 200);
            assert!(tree.opening_id(popup).is_some());
        } else {
            assert!(tree.opening_id(popup).is_none());
        }
    }
}

#[test]
fn viewport_effects_survive_keyed_and_presentation_relinks() {
    let source = DASHBOARD
        .replace(
            "component Switch()",
            "skin Badge { opacity: 0.25\n when .hover { opacity: 0.75 } }\ncomponent Switch()",
        )
        .replace(
            "Switch &toggle()",
            "frame &badge(skin: Badge)\n Switch &toggle()",
        );
    let next = FretBundle::compile_single_module_with_tags(
        &source.replace(".hover", ".checked"),
        CONTROLS,
    )
    .unwrap();
    let order = (fret_loader::FIRST_NOMINAL_TYPE_ID..fret_loader::NULLABLE_TYPE_BIT)
        .find(|&ty| next.nominal_kind(ty) == Some(fret_loader::NominalTypeKind::Struct))
        .unwrap();
    for open in [false, true] {
        let (mut mount, mut tree, mut store) = mount_dashboard(&source);
        let paths = [
            "page_kind",
            "compare",
            "bars",
            "orders",
            "checked",
            "expanded",
        ]
        .map(|name| store.path(name));
        let [.., trigger, popup] = controls(&mount, &tree);
        let resize = |tree: &mut UiTree, mount: &MountedBundle, width| {
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([width, 400.]))
                    .for_root(mount.root(), RootSizing::Surface),
            );
        };
        if open {
            change(&mut mount, &mut tree, &mut store, "expanded", true.into());
        }
        resize(&mut tree, &mount, 600.);
        flush(&mut mount, &mut tree, &mut store);
        let opening = tree.opening_id(popup);
        assert_eq!(opening.is_some(), open);
        for width in [700., 800.] {
            resize(&mut tree, &mount, width);
            if width == 700. {
                assert_eq!(
                    change(&mut mount, &mut tree, &mut store, "orders", orders(0..101)),
                    0
                );
                assert_eq!(rows(&mount, &tree).len(), 101);
            } else {
                let generation = mount.structure_generation();
                mount
                    .reload(
                        &next,
                        "Main",
                        &mut tree,
                        &mut store,
                        BundleMountOptions::default()
                            .with_tags(CONTROLS)
                            .with_extern_paths(&paths)
                            .with_record_fields(&[(order, &["id", "title"])]),
                    )
                    .unwrap();
                assert_eq!(mount.structure_generation(), generation);
                assert_eq!(mount.last_flush_node_count(), 1);
            }
            assert_eq!(tree.opening_id(popup), opening);
            let spec = mount.portal_spec(popup, &tree, &store).unwrap();
            assert_eq!(spec.anchor(), tree.occupant_id(trigger));
            let expected = PlacementPipeline::try_from_steps(&[PlacementStep::Offset {
                main: width / 50.,
                cross: 0.,
            }])
            .unwrap()
            .with_anchor_projection(BehindPolicy::Hide, OffscreenPolicy::Visible);
            assert_eq!(spec.floating().unwrap().policy().pipeline, expected);
        }
    }
}

#[test]
fn growing_forwarded_order_rows_match_cold_mounts_with_an_unrelated_port() {
    let source = DASHBOARD.replace("component OrderItem(order: Order) {", "component OrderItem(order: Order) { Detail(order: order) }\ncomponent Detail(order: Order) {");
    let (mut mount, mut tree, mut store) = dashboard_with_orders(&source, orders(0..10));
    let outside = controls(&mount, &tree);
    let first = rows(&mount, &tree)[0];
    for (count, inserted) in [(100, 90), (5, 0), (250, 245)] {
        let items = orders(0..count);
        assert_eq!(
            change(&mut mount, &mut tree, &mut store, "orders", items.clone()),
            0
        );
        assert_eq!(mount.last_flush_node_count(), 2 * inserted);
        assert_eq!(rows(&mount, &tree)[0], first);
        assert_eq!(controls(&mount, &tree), outside);
        // Update both a survivor and a new or reused slot, then reorder them.
        let updated: UiValue = (0..count)
            .rev()
            .map(|i| order(i, format!("Revision {count}-{i}").into()))
            .collect::<Vec<_>>()
            .into();
        assert_eq!(
            change(&mut mount, &mut tree, &mut store, "orders", updated.clone()),
            0
        );
        let (cold, cold_tree, _) = dashboard_with_orders(&source, updated);
        let current = rows(&mount, &tree);
        assert_eq!(current.len(), count as usize);
        assert_eq!(current.last(), Some(&first));
        for ((row, label), (reference, title)) in current.into_iter().zip(rows(&cold, &cold_tree)) {
            assert_eq!(tree.style(row), cold_tree.style(reference));
            assert_eq!(tree.style(label), cold_tree.style(title));
            assert_eq!(
                tree.text_content(label).unwrap().as_str(),
                cold_tree.text_content(title).unwrap().as_str()
            );
        }
        assert_eq!(
            change(&mut mount, &mut tree, &mut store, "orders", items),
            0
        );
    }
    check_switch(&mut mount, &mut tree, &mut store, true);
}
