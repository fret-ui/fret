use super::*;

#[test]
fn measured_rows_keep_the_reading_anchor_through_prepend_and_resize() {
    let mut scene = Scene::new();
    let rows = || (0..12).map(|index| TreeRow::new(row_key(index), "Specimen"));
    scene.set_rows(rows());
    scene.install_skin(8, None);
    let first = row_key(0);
    let _ = scene.tree.set_scroll_offset(scene.viewport, [0.0, 47.0]);
    scene.refresh();
    scene
        .runtime
        .set_tree_row_height(
            &mut scene.tree,
            &mut scene.store,
            scene.id,
            &first,
            Some(34.0),
        )
        .unwrap();
    assert_eq!(scene.tree.scroll_offset(scene.viewport)[1], 61.0);

    scene.set_rows([TreeRow::new("prepended", "New")].into_iter().chain(rows()));
    scene.layout();
    scene.refresh();
    scene.layout();
    assert_eq!(scene.tree.scroll_offset(scene.viewport)[1], 81.0);
    let key = row_key(2);
    let root = scene.view().row_mount(&key).unwrap().root();
    assert_eq!(scene.tree.local_bounds(root).unwrap().y, 74.0);
}

fn with_viewport_header() -> String {
    SCENE.replace(
        r#"host_slot &drawers(key: "drawers", w: .fill, h: .fit) @wire(headless::TreeView::Content) as export part content"#,
        r#"row(key: "header", h: 20px)
            host_slot &drawers(key: "drawers", w: .fill, h: .fit) @wire(headless::TreeView::Content) as export part content"#,
    )
}

#[test]
fn tree_window_counts_only_the_rows_below_the_viewport_header() {
    let mut scene = Scene::from_source(&with_viewport_header());
    scene.layout();
    scene.set_rows((0..8).map(|index| TreeRow::new(row_key(index), "Specimen")));
    scene.install_skin(3, None);
    assert_eq!(scene.view().mounted_rows().count(), 3);
    assert!(scene.view().row_node(&row_key(0)).is_some());
    assert!(scene.view().row_node(&row_key(2)).is_some());
    assert!(scene.view().row_node(&row_key(3)).is_none());

    let _ = scene.tree.set_scroll_offset(scene.viewport, [0.0, 20.0]);
    assert!(matches!(
        scene
            .runtime
            .refresh_tree_view(&mut scene.tree, &mut scene.store, scene.id),
        Err(TreeViewError::Pool(
            fret_data::VirtualRowPoolError::Capacity(3)
        ))
    ));
}

#[test]
fn a_short_tree_below_a_header_settles_an_unreachable_reading_anchor() {
    let mut scene = Scene::from_source(&with_viewport_header());
    scene.set_rows([TreeRow::new("oak", "Oak")]);
    scene.install_skin(1, None);
    let token = scene.view().slot_token(&"oak".into()).unwrap();
    assert_eq!(scene.tree.scroll_limit(scene.viewport)[1], 0.0);
    scene.set_rows([TreeRow::new("oak", "White oak")]);

    for _ in 0..2 {
        assert!(!scene.frame());
        assert_eq!(
            scene
                .tree
                .surface_wake_demand(scene.mount.root(), 0)
                .demand(),
            fret_core::WakeDemand::Parked
        );
        assert_eq!(scene.tree.scroll_offset(scene.viewport)[1], 0.0);
        assert!(scene.view().accepts_slot_token(token));
    }
}

#[test]
fn only_branches_expose_expansion_semantics() {
    let mut scene = Scene::new();
    let branch = TreeRow::new("branch", "Branch");
    let child = TreeRow::new("child", "Child").with_parent(Some(branch.key().clone()));
    scene.set_rows([branch, child, TreeRow::new("leaf", "Leaf")]);
    scene.install_skin(4, None);
    let flags = |key| {
        scene
            .tree
            .semantic_node(scene.view().row_node(key).unwrap())
            .unwrap()
            .flags
    };
    assert!(flags("branch").contains(SemanticsFlags::COLLAPSED));
    assert!(!flags("leaf").intersects(SemanticsFlags::EXPANDED | SemanticsFlags::COLLAPSED));
}

#[test]
fn rejected_model_replacement_keeps_the_previous_rows_and_slot_tokens() {
    let mut scene = Scene::new();
    scene.set_rows((0..3).map(|index| TreeRow::new(row_key(index), "Original")));
    scene.install_skin(3, None);
    let token = scene.view().slot_token(&row_key(0)).unwrap();
    let node = scene.view().row_node(&row_key(0)).unwrap();
    let result = scene.runtime.set_tree_view_rows(
        &mut scene.tree,
        &mut scene.store,
        scene.id,
        (10..20).map(|index| TreeRow::new(row_key(index), "Replacement")),
    );
    assert!(matches!(
        result,
        Err(TreeViewError::Pool(
            fret_data::VirtualRowPoolError::Capacity(3)
        ))
    ));
    assert_eq!(
        scene.view().visible_keys().cloned().collect::<Vec<_>>(),
        (0..3).map(row_key).collect::<Vec<_>>()
    );
    assert_eq!(scene.view().row_node(&row_key(0)), Some(node));
    assert!(scene.view().accepts_slot_token(token));
}

#[test]
fn viewport_sync_retries_the_same_resize_after_an_offscreen_editor_unpins() {
    let mut scene = Scene::from_source(&SCENE.replace("h: 80px", "h: 100vh"));
    scene.height = 60.0;
    scene.layout();
    scene.set_rows((0..10).map(|index| TreeRow::new(row_key(index), "Specimen")));
    scene.install_skin(4, None);
    assert!(
        scene
            .tree
            .set_focus_for_seat(scene.mount.root(), SeatId::PRIMARY, scene.root)
    );
    assert!(scene.key(KeyCode::Function(2)).consumed);
    scene.scroll_row(4);
    assert!(scene.view().row_node(&row_key(0)).is_some());
    assert!(scene.view().row_node(&row_key(7)).is_none());

    scene.height = 80.0;
    scene.layout();
    let result = scene
        .runtime
        .refresh_tree_view(&mut scene.tree, &mut scene.store, scene.id);
    assert!(
        matches!(
            result,
            Err(TreeViewError::Pool(
                fret_data::patch::VirtualRowPoolError::Capacity(4)
            ))
        ),
        "{result:?}"
    );
    assert!(scene.key(KeyCode::Escape).consumed);
    scene.frame();
    assert!(scene.view().row_node(&row_key(0)).is_none());
    assert!(scene.view().row_node(&row_key(7)).is_some());
}

#[test]
fn segment_sums_recover_small_bands_and_virtual_plans_follow_the_end() {
    let mut tree = SegmentTree::new(vec![1e18, 1.0, 3.0]).unwrap();
    assert!(tree.resize(0, 1.0).is_some());
    assert_eq!(
        (tree.prefix(1), tree.prefix(2), tree.total()),
        (1.0, 2.0, 5.0)
    );
    assert_eq!(tree.lookup(2.0), 2);
    assert_eq!(tree.lookup(5.0), 3);
    assert!(tree.resize(1, f64::INFINITY).is_none());
    assert_eq!(tree.total(), 5.0);

    let mut axis = VirtualAxis::new(6, 2, SizeModel::Variable(tree)).unwrap();
    let frame = axis.begin_frame(3.0, 2.0, ScrollAnchor::End);
    axis.append(BandInsert::Variable(&[5.0])).unwrap();
    let plan = axis.plan(&frame, 1, &[2], &[0]);
    assert_eq!(plan.visible, 6..8);
    assert_eq!(plan.window, 4..8);
    assert_eq!(plan.pinned_indices, [0, 2]);
    assert_eq!((plan.scroll_offset, plan.scroll_delta), (8.0, 5.0));
}
