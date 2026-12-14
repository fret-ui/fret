use fret_core::{
    NodeId, Transform2d, UiTree,
    behaviors::{PlacementSide, PlacementStatus},
    layout::{LayoutPass, RootSizing, ViewportMetrics},
};
use fret_data::{
    DataStore,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::Rect;

fn layout(tree: &mut UiTree, mount: &MountedBundle) {
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([200.0, 150.0]))
            .for_root(mount.root(), RootSizing::Surface),
    );
}

fn mount(tree: &mut UiTree, store: &mut DataStore) -> MountedBundle {
    let path = store.path("popup_open");
    assert!(store.set(path, true.into()));
    FretBundle::from_fretb(
        include_bytes!("fixtures/anchored_placement.fretb"),
        &Default::default(),
    )
    .unwrap()
    .mount(
        "Main",
        tree,
        store,
        BundleMountOptions {
            extern_paths: &[path],
            ..Default::default()
        },
    )
    .unwrap()
}

#[test]
fn rom_anchor_options_change_geometric_placement_and_measured_size() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mount = mount(&mut tree, &mut store);
    layout(&mut tree, &mount);
    let placed = |name| {
        tree.layer_placement(mount.named_node(name).unwrap())
            .unwrap()
    };
    assert_eq!(placed("offset").bounds, Rect::new(83.0, 95.0, 20.0, 10.0));
    for (name, size) in [
        ("matched", [40.0, 10.0]),
        ("minimum", [40.0, 10.0]),
        ("intrinsic", [20.0, 10.0]),
        ("main", [30.0, 15.0]),
        ("cross", [200.0, 10.0]),
        ("both", [200.0, 15.0]),
        ("combined", [10.0, 15.0]),
    ] {
        let bounds = placed(name).local_bounds();
        assert_eq!([bounds.width, bounds.height], size, "{name}");
    }
    assert_eq!(placed("opposite").side, PlacementSide::Above);
    assert_eq!(placed("unflipped").side, PlacementSide::Below);
    let best = placed("best");
    assert!(matches!(
        best.side,
        PlacementSide::Left | PlacementSide::Right
    ));
    assert!(!best.overflowed_viewport());
    assert_eq!(placed("shifted").bounds.x, 130.0);
    assert_eq!(placed("tethered").bounds.x, 155.0);
}

#[test]
fn rom_anchor_visibility_policies_distinguish_clipping_and_retirement() {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = mount(&mut tree, &mut store);
    let [kept, reported, suspended, retired]: [NodeId; 4] =
        ["kept", "reported", "suspended", "retired"].map(|name| mount.named_node(name).unwrap());
    let [keep_id, report_id, suspend_id, retire_id] =
        [kept, reported, suspended, retired].map(|node| tree.opening_id(node).unwrap());
    layout(&mut tree, &mount);
    assert!(
        !tree
            .layer_placement(reported)
            .unwrap()
            .visibility()
            .reference_hidden
    );

    let reference = mount.named_node("reference").unwrap();
    let set_reference_y = |tree: &mut UiTree, y| {
        tree.node_mut(reference)
            .unwrap()
            .set_transform(Transform2d {
                translate: [0.0, y],
                ..Default::default()
            })
            .unwrap();
    };
    set_reference_y(&mut tree, 25.0);
    layout(&mut tree, &mount);
    assert_eq!(tree.opening_id(kept), Some(keep_id));
    assert!(
        !tree
            .layer_placement(kept)
            .unwrap()
            .visibility()
            .reference_hidden
    );
    assert_eq!(tree.opening_id(reported), Some(report_id));
    assert!(
        tree.layer_placement(reported)
            .unwrap()
            .visibility()
            .reference_hidden
    );
    assert_eq!(tree.retained_opening_id(suspended), Some(suspend_id));
    assert_eq!(
        tree.placement_status(suspended),
        Some(PlacementStatus::Hidden)
    );
    assert!(tree.retained_opening_id(retired).is_none());

    set_reference_y(&mut tree, 0.0);
    mount.flush(&mut tree, &mut store).unwrap();
    layout(&mut tree, &mount);
    assert_eq!(tree.opening_id(suspended), Some(suspend_id));
    assert!(tree.layer_placement(suspended).is_some());
    assert!(tree.retained_opening_id(retired).is_none());

    let open = store.path("popup_open");
    for value in [false, true] {
        assert!(store.set(open, value.into()));
        mount.flush(&mut tree, &mut store).unwrap();
    }
    layout(&mut tree, &mount);
    assert_ne!(tree.opening_id(retired).unwrap(), retire_id);
    assert!(tree.layer_placement(retired).is_some());
}
