use std::sync::Arc;

use fret_core::semantics::SemanticsRole;
use fret_core::{NodeKind, NodeStyle, PseudoState, RemovalLagged, UiTree, UiValue};
use fret_data::{
    DataStore,
    blueprint::parse_blueprint_with_tags,
    expr::CompiledExpr,
    patch::{MountDelta, MountOptions},
};
use fret_grid::{
    Cell, DATA_GRID_TAG, GridError, GridItem, GridMounts, GridOptions, GridSection, GridSlot,
    PoolChange, ScrollAnchor,
};

const SOURCE: &str = r#"@fret(1)

extern readonly tile: Length

component GridViewport() wraps headless::DataGrid {
    scroll_view &assets(
        tile_width: tile,
        tile_height: 20px,
        header_height: 8px,
        w: 90px,
        h: 60px,
        axis: .y,
    )
}

export component AssetGrid() {
    GridViewport()
}
"#;
fn track_changes() -> MountOptions {
    MountOptions::default().with(|options| options.track_changes = true)
}

#[test]
fn prune_retires_only_removed_grids_and_recovers_from_expired_history() {
    let source = r#"@fret(1)

component GridViewport() wraps headless::DataGrid {
    scroll_view(axis: .y, tile_width: 20px, tile_height: 20px)
}
export component Main() {
    GridViewport &first()
    GridViewport &second()
    GridViewport &survivor()
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = parse_blueprint_with_tags(source, &[DATA_GRID_TAG])
        .unwrap()
        .compile(&[DATA_GRID_TAG])
        .unwrap()
        .mount(&mut tree, &mut store, "Main", track_changes())
        .unwrap();
    let [first, second, survivor] = tree.children(mount.root()).try_into().unwrap();
    let delta = mount.take_delta(&mut store);
    let mut grids = GridMounts::default();
    assert!(
        grids
            .apply_delta(&mut tree, &store, Some(&mount), &delta, |_, _| {})
            .is_empty()
    );

    let [first_slot, second_slot, survivor_slot] = [first, second, survivor].map(|root| {
        let grid = grids.get_mut(root).unwrap();
        grid.set_viewport([60.0, 40.0]).unwrap();
        grid.set_sections(vec![GridSection::new(vec![GridItem::new(
            "asset".into(),
            UiValue::Null,
        )])])
        .unwrap();
        grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
        let slot = grid.node(&GridSlot::Item("asset".into())).unwrap();
        tree.detach_subtree(slot).unwrap();
        slot
    });
    let mut removed = Vec::new();
    assert!(tree.remove_subtree(first));
    grids.prune(&mut tree, |_, slot| removed.push(slot));
    assert!(grids.get(first).is_none());
    assert!(grids.get(second).is_some());
    assert_eq!(removed, [first_slot]);
    grids.prune(&mut tree, |_, slot| removed.push(slot));
    assert_eq!(removed, [first_slot]);

    let mut witness = tree.removal_cursor();
    assert!(tree.remove_subtree(second));
    // Advance the bounded removal log past the second grid before the next prune.
    for _ in 0..5000 {
        let unrelated = tree.spawn(NodeKind::Box, NodeStyle::default());
        assert!(tree.remove_subtree(unrelated));
    }
    assert!(matches!(
        tree.drain_removals(&mut witness),
        Err(RemovalLagged)
    ));
    grids.prune(&mut tree, |_, slot| removed.push(slot));
    assert!(grids.get(second).is_none());
    assert_eq!(removed, [first_slot, second_slot]);
    assert!(tree.kind(first_slot).is_none());
    assert!(tree.kind(second_slot).is_none());
    assert_eq!(
        grids
            .get(survivor)
            .unwrap()
            .node(&GridSlot::Item("asset".into())),
        Some(survivor_slot)
    );
    assert!(tree.kind(survivor_slot).is_some());

    assert!(tree.remove_subtree(survivor));
    grids.prune(&mut tree, |_, slot| removed.push(slot));
    grids.prune(&mut tree, |_, slot| removed.push(slot));
    assert_eq!(removed, [first_slot, second_slot, survivor_slot]);
    assert!(grids.get(survivor).is_none());
    assert!(tree.kind(survivor_slot).is_none());
}

#[test]
fn tag_delta_reconfigures_in_place_and_reclaims_slots_when_retagged() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let tile = store.path("tile");
    let _ = store.set(tile, fret_core::layout::Length::Px(30.0).into());
    let mut mounted = parse_blueprint_with_tags(SOURCE, &[DATA_GRID_TAG])
        .unwrap()
        .compile(&[DATA_GRID_TAG])
        .unwrap()
        .mount(&mut tree, &mut store, "AssetGrid", track_changes())
        .unwrap();
    let id = tree.children(mounted.root())[0];
    assert_eq!(mounted.tag(id), Some(DATA_GRID_TAG.tag));
    let mut runtime = GridMounts::default();
    let delta = mounted.take_delta(&mut store);
    let errors = runtime.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});
    assert!(errors.is_empty(), "{errors:?}");
    let sem = tree.semantic_node(id).unwrap();
    assert_eq!(
        (sem.role, sem.size_of_set),
        (SemanticsRole::ListBox, Some(0))
    );

    let grid = runtime.get_mut(id).unwrap();
    grid.set_viewport([90.0, 60.0]).unwrap();
    grid.set_sections(vec![GridSection::new(
        (0..12_i64)
            .map(|key| GridItem::new(key.to_string().into(), UiValue::I64(key)))
            .collect(),
    )])
    .unwrap();
    grid.select_marquee([0.0, 0.0], [20.0, 19.0], false);
    grid.scroll_to([0.0, 12.0]);
    grid.sync_nodes(&mut tree, id, &[], |tree, change| {
        if let PoolChange::Bind {
            key: GridSlot::Item(key),
            node,
            ..
        } = change
        {
            tree.node_mut(node)
                .and_then(|mut node| node.set_text(format!("Asset {}", key.as_str().unwrap())))
                .unwrap();
        }
    })
    .unwrap();
    let slot = grid.node(&GridSlot::Item("0".into())).unwrap();
    assert_eq!(grid.lanes(), 3);
    assert!(tree.pseudo_state(slot).contains(PseudoState::SELECTED));
    assert_eq!(tree.semantic_node(id).unwrap().size_of_set, Some(12));

    let invalid = SOURCE.replace("tile_height: 20px", "tile_height: missing_height");
    assert!(parse_blueprint_with_tags(&invalid, &[DATA_GRID_TAG]).is_err());
    assert!(mounted.take_delta(&mut store).props_changed.is_empty());

    let _ = store.set(tile, fret_core::layout::Length::Px(-1.0).into());
    mounted.flush(&mut tree, &mut store).unwrap();
    let delta = mounted.take_delta(&mut store);
    let errors = runtime.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});
    assert!(
        matches!(errors.as_slice(), [(node, GridError::InvalidProp("tile_width"))] if *node == id)
    );
    assert_eq!(runtime.get(id).unwrap().lanes(), 3);

    let _ = store.set(tile, fret_core::layout::Length::Px(44.5).into());
    mounted.flush(&mut tree, &mut store).unwrap();
    let changed = SOURCE.replace("tile_height: 20px", "tile_height: 25px");
    store
        .reload_mount_with(
            &mut tree,
            &mut mounted,
            parse_blueprint_with_tags(&changed, &[DATA_GRID_TAG]).unwrap(),
            &mut (),
        )
        .unwrap();
    let delta = mounted.take_delta(&mut store);
    assert_eq!(delta.props_changed, [id]);
    let errors = runtime.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});
    assert!(errors.is_empty(), "{errors:?}");
    let grid = runtime.get_mut(id).unwrap();
    assert_eq!(tree.children(mounted.root()), &[id]);
    assert_eq!(grid.lanes(), 2);
    assert_eq!(grid.scroll_offset(), [0.0, 12.0]);
    assert_eq!(grid.content_size(), [89.0, 150.0]);
    grid.sync_nodes(&mut tree, id, &[], |_, _| {}).unwrap();
    assert_eq!(grid.node(&GridSlot::Item("0".into())), Some(slot));
    assert_eq!(tree.kind(slot), Some(&NodeKind::Text("Asset 0".into())));
    assert!(grid.selected().contains(&"0".into()));

    let label = store.path("asset_label");
    let _ = store.set(label, UiValue::Str("Bound asset".into()));
    store.replace_bindings(
        &tree,
        slot,
        [("value".into(), Arc::new(CompiledExpr::Direct(label)), None)],
    );
    assert_eq!(store.flush(&mut tree).bindings_evaluated, 1);

    let retagged = r#"@fret(1)
extern readonly tile: Length
component GridViewport() {
    scroll_view(key: "assets", w: 90px, h: 60px, axis: .y)
}
export component AssetGrid() {
    GridViewport()
}
"#;
    store
        .reload_mount_with(
            &mut tree,
            &mut mounted,
            parse_blueprint_with_tags(retagged, &[DATA_GRID_TAG]).unwrap(),
            &mut (),
        )
        .unwrap();
    let delta = mounted.take_delta(&mut store);
    let mut retired_slots = Vec::new();
    let errors = runtime.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, node| {
        retired_slots.push(node);
    });
    assert!(errors.is_empty(), "{errors:?}");
    let replacement = tree.find_by_key(mounted.root(), "assets").unwrap();
    assert_eq!(tree.children(mounted.root()), &[replacement]);
    assert_ne!(replacement, id);
    assert!(retired_slots.contains(&slot));
    assert!(runtime.get(id).is_none());
    assert!(tree.kind(id).is_none());
    assert!(tree.children(replacement).is_empty());
    assert!(tree.kind(slot).is_none());
    let sem = tree.semantic_node(replacement).unwrap();
    assert_eq!(
        (sem.role, sem.size_of_set),
        (SemanticsRole::ScrollView, None)
    );
    let _ = store.set(label, UiValue::Str("Expired asset".into()));
    assert_eq!(store.flush(&mut tree).bindings_evaluated, 0);
}

#[test]
fn matrix_bindings_preserve_runtime_sizes_and_reject_shrinking_over_items() {
    let source = r#"@fret(1)

extern readonly rows: List<Number>
extern readonly columns: List<Number>
extern readonly overscan: Int

component MatrixViewport() wraps headless::DataGrid {
    scroll_view &inventory(
        row_heights: rows,
        column_widths: columns,
        w: 90px,
        anchor_end: true,
        overscan: overscan,
        axis: .y,
    )
}
export component Inventory() {
    MatrixViewport()
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let rows = store.path("rows");
    let columns = store.path("columns");
    let overscan = store.path("overscan");
    let _ = store.set(overscan, UiValue::I64(2));
    let _ = store.set(
        rows,
        UiValue::List(vec![UiValue::F64(5.5), UiValue::F64(10.0)].into()),
    );
    let authored_columns = UiValue::List(vec![UiValue::F64(10.0), UiValue::F64(30.0)].into());
    let _ = store.set(columns, authored_columns.clone());
    let mut mounted = parse_blueprint_with_tags(source, &[DATA_GRID_TAG])
        .unwrap()
        .compile(&[DATA_GRID_TAG])
        .unwrap()
        .mount(&mut tree, &mut store, "Inventory", track_changes())
        .unwrap();
    let id = tree.children(mounted.root())[0];
    let mut runtime = GridMounts::default();
    let delta = mounted.take_delta(&mut store);
    let errors = runtime.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});
    assert!(errors.is_empty(), "{errors:?}");
    let grid = runtime.get_mut(id).unwrap();
    let stored = Cell::new(1, 1);
    grid.insert_cell(stored, GridItem::new("10".into(), UiValue::Bool(true)))
        .unwrap();
    grid.resize_column(0, 12.0).unwrap();
    grid.resize_row(1, 13.5).unwrap();
    let options = GridOptions::default()
        .with_overscan(3)
        .with_sticky_headers(false)
        .with_anchors([ScrollAnchor::End, ScrollAnchor::Start]);
    grid.set_options(options);
    assert_eq!(grid.content_size(), [42.0, 19.0]);

    let changed = source.replace("w: 90px", "w: 100px");
    store
        .reload_mount_with(
            &mut tree,
            &mut mounted,
            parse_blueprint_with_tags(&changed, &[DATA_GRID_TAG]).unwrap(),
            &mut (),
        )
        .unwrap();
    let delta = mounted.take_delta(&mut store);
    assert_eq!(delta.props_changed, [id]);
    let errors = runtime.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});
    assert!(errors.is_empty(), "{errors:?}");
    let grid = runtime.get(id).unwrap();
    assert_eq!(grid.content_size(), [42.0, 19.0]);
    assert_eq!(grid.options(), options);

    let _ = store.set(
        rows,
        UiValue::List(vec![UiValue::F64(8.0), UiValue::F64(10.0)].into()),
    );
    let _ = store.set(overscan, UiValue::I64(7));
    mounted.flush(&mut tree, &mut store).unwrap();
    let delta = mounted.take_delta(&mut store);
    let errors = runtime.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});
    assert!(errors.is_empty(), "{errors:?}");
    let grid = runtime.get(id).unwrap();
    assert_eq!(grid.content_size(), [42.0, 18.0]);
    let updated_options = options.with_overscan(7);
    assert_eq!(grid.options(), updated_options);

    let _ = store.set(columns, UiValue::List(vec![UiValue::F64(9.0)].into()));
    let _ = store.set(
        rows,
        UiValue::List(vec![UiValue::F64(8.0), UiValue::F64(11.0)].into()),
    );
    let _ = store.set(overscan, UiValue::I64(2));
    mounted.flush(&mut tree, &mut store).unwrap();
    let delta = mounted.take_delta(&mut store);
    let errors = runtime.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});
    assert!(matches!(errors.as_slice(), [(node, GridError::OutOfBounds)] if *node == id));
    let grid = runtime.get(id).unwrap();
    assert_eq!(grid.content_size(), [42.0, 18.0]);
    assert_eq!(grid.options(), updated_options);
    assert_eq!(grid.item_at(stored).unwrap().key().as_str(), Some("10"));

    let _ = store.set(columns, authored_columns);
    mounted.flush(&mut tree, &mut store).unwrap();
    let delta = mounted.take_delta(&mut store);
    let errors = runtime.apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {});
    assert!(errors.is_empty(), "{errors:?}");
    let grid = runtime.get(id).unwrap();
    assert_eq!(grid.content_size(), [42.0, 19.0]);
    assert_eq!(grid.options(), options.with_overscan(2));

    runtime
        .get_mut(id)
        .unwrap()
        .set_viewport([42.0, 19.0])
        .unwrap();
    runtime
        .get_mut(id)
        .unwrap()
        .sync_nodes(&mut tree, id, &[], |_, _| {})
        .unwrap();
    let slot = runtime
        .get(id)
        .unwrap()
        .node(&GridSlot::Item("10".into()))
        .unwrap();
    let delta = mounted.unmount(&mut tree, &mut store);
    let mut retired = Vec::new();
    assert!(
        runtime
            .apply_delta(&mut tree, &store, None, &delta, |_, node| retired
                .push(node))
            .is_empty()
    );
    assert_eq!(retired.iter().filter(|&&node| node == slot).count(), 1);
    assert!(runtime.get(id).is_none());
}

#[test]
fn resetting_a_positional_grid_cancels_sessions_on_its_retained_slots() {
    use fret_core::{
        CommitPolicy, InputEvent, NodeStyle, WriteBinding,
        behaviors::FocusRecovery,
        input::{CueId, CueSpec, CueTrigger},
    };

    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let source = SOURCE
        .replace(" &assets", "")
        .replace("tile_width: tile", "tile_width: 30px")
        .replace(
            "    GridViewport()\n}",
            "    GridViewport()\n    frame &landing(focus_mode: .all)\n}",
        );
    let document = || parse_blueprint_with_tags(&source, &[DATA_GRID_TAG]).unwrap();
    let mut mount = document()
        .compile(&[DATA_GRID_TAG])
        .unwrap()
        .mount(&mut tree, &mut store, "AssetGrid", track_changes())
        .unwrap();
    let [id, landing]: [_; 2] = tree.children(mount.root()).try_into().unwrap();
    let mut grids = GridMounts::default();
    let delta = mount.take_delta(&mut store);
    assert!(
        grids
            .apply_delta(&mut tree, &store, Some(&mount), &delta, |_, _| {})
            .is_empty()
    );
    let grid = grids.get_mut(id).unwrap();
    grid.set_viewport([90.0, 60.0]).unwrap();
    grid.set_sections(vec![GridSection::new(
        [1_i64, 2]
            .map(|key| GridItem::new(key.to_string().into(), UiValue::I64(key)))
            .into(),
    )])
    .unwrap();
    grid.sync_nodes(&mut tree, id, &[], |_, _| {}).unwrap();
    let slots = ["1", "2"].map(|key| grid.node(&GridSlot::Item(key.into())).unwrap());
    let [first, second] = slots.map(|slot| {
        let editor = tree.spawn(
            NodeKind::Text("original".into()),
            NodeStyle::default().with(|style| {
                style.focus_mode = fret_core::FocusMode::All;
            }),
        );
        tree.append_child(slot, editor).unwrap();
        tree.set_text_input(editor, Some(Default::default()));
        tree.set_write_bindings(
            editor,
            &[(
                "value".into(),
                WriteBinding::new(store.path("draft"), CommitPolicy::Blur),
            )],
        );
        editor
    });
    tree.set_focus_recovery(first, FocusRecovery::new(Some(second)));
    tree.set_cue(
        second,
        CueTrigger::Focus,
        Some(CueSpec::new(CueId("bounce".into()))),
    );
    tree.set_focus(Some(first));
    let _ = tree.dispatch(
        mount.root(),
        InputEvent::TextCommit(" draft".into()),
        Default::default(),
    );
    assert_eq!(
        tree.kind(first),
        Some(&NodeKind::Text("original draft".into()))
    );
    store
        .reload_mount_with(&mut tree, &mut mount, document(), &mut ())
        .unwrap();
    let noop_delta = mount.take_delta(&mut store);
    assert!(noop_delta.sessions_reset.is_empty());
    assert_eq!(tree.focused(), Some(first));
    assert_eq!(
        tree.kind(first),
        Some(&NodeKind::Text("original draft".into()))
    );

    mount.hard_reset_state(&mut tree, &mut store).unwrap();
    let delta = mount.take_delta(&mut store);
    assert!(delta.sessions_reset.contains(&id));
    assert!(
        grids
            .apply_delta(&mut tree, &store, Some(&mount), &delta, |_, _| {})
            .is_empty()
    );
    assert_eq!(
        ["1", "2"].map(|key| grids
            .get(id)
            .unwrap()
            .node(&GridSlot::Item(key.into()))
            .unwrap()),
        slots
    );
    assert_eq!(tree.focused(), Some(landing));
    assert_eq!(tree.kind(first), Some(&NodeKind::Text("original".into())));
    assert!(!tree.is_text_editing(first) && !tree.is_text_editing(second));
    assert!(tree.pending_actions().is_empty());
    assert!(tree.drain_cues().next().is_none());
}

#[test]
fn delta_prunes_missing_roots_and_ignores_stale_spawned_nodes() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let source = SOURCE.replace("tile_width: tile", "tile_width: 30px");
    let mounted = parse_blueprint_with_tags(&source, &[DATA_GRID_TAG])
        .unwrap()
        .compile(&[DATA_GRID_TAG])
        .unwrap()
        .mount(&mut tree, &mut store, "AssetGrid", track_changes())
        .unwrap();
    let root = tree.children(mounted.root())[0];
    let mut grids = GridMounts::default();
    let delta = mounted.take_delta(&mut store);
    assert!(
        grids
            .apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {})
            .is_empty()
    );
    let grid = grids.get_mut(root).unwrap();
    grid.set_viewport([90.0, 60.0]).unwrap();
    grid.set_sections(vec![GridSection::new(vec![GridItem::new(
        "asset".into(),
        UiValue::Null,
    )])])
    .unwrap();
    grid.sync_nodes(&mut tree, root, &[], |_, _| {}).unwrap();
    let slot = grid.node(&GridSlot::Item("asset".into())).unwrap();

    assert!(tree.remove_subtree(root));
    let mut retired = Vec::new();
    for delta in [&MountDelta::default(), &delta] {
        assert!(
            grids
                .apply_delta(&mut tree, &store, Some(&mounted), delta, |_, node| retired
                    .push(node))
                .is_empty()
        );
        assert!(grids.get(root).is_none());
    }
    assert_eq!(retired, [slot]);
}

#[test]
fn data_grid_resolves_rem_vw_calc_and_live_font_scale_changes() {
    use fret_core::layout::ViewportMetrics;
    use fret_data::{SurfaceEnvironment, patch::EnvironmentScope};
    use fret_grid::GridCategory;

    let source = r#"@fret(1)

component ResponsiveGrid() wraps headless::DataGrid {
    scroll_view &grid(
        tile_width: 2rem,
        tile_height: 10vw,
        header_height: calc(1rem + 4px),
        w: 400px,
        h: 200px,
        axis: .y,
    )
}

export component Main() {
    ResponsiveGrid()
}
"#;
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let viewport = ViewportMetrics::new([400.0, 200.0]);
    let mut mounted = parse_blueprint_with_tags(source, &[DATA_GRID_TAG])
        .unwrap()
        .compile(&[DATA_GRID_TAG])
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Main",
            track_changes().with(|opts| {
                opts.environment =
                    EnvironmentScope::Initial(SurfaceEnvironment::new(viewport, 1.0, 1.0));
            }),
        )
        .unwrap();
    let id = tree.children(mounted.root())[0];
    let mut grids = GridMounts::default();
    let delta = mounted.take_delta(&mut store);
    assert!(
        grids
            .apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {})
            .is_empty()
    );
    let grid = grids.get_mut(id).unwrap();
    grid.set_viewport([400.0, 200.0]).unwrap();
    grid.set_sections(vec![
        GridSection::new(vec![GridItem::new("item".into(), UiValue::Null)])
            .with_category(Some(GridCategory::new("cat".into(), "Cat".into()))),
    ])
    .unwrap();
    let plan = grid.plan(&[]);
    let header_tile = plan
        .tiles()
        .iter()
        .find(|tile| matches!(tile.slot(), GridSlot::Header(_)))
        .unwrap();
    let item_tile = plan
        .tiles()
        .iter()
        .find(|tile| matches!(tile.slot(), GridSlot::Item(_)))
        .unwrap();
    assert_eq!(header_tile.rect().height, 20.0);
    assert_eq!(item_tile.rect().width, 32.0);
    assert_eq!(item_tile.rect().height, 40.0);

    // Live font_scale + viewport width update without authored prop changes must re-resolve lengths.
    let updated_viewport = ViewportMetrics::new([500.0, 200.0]);
    let env = SurfaceEnvironment::new(updated_viewport, 1.0, 1.0).with_font_scale(2.0);
    store.set_surface_environment(&tree, mounted.presenting_surface(), env);
    mounted.flush(&mut tree, &mut store).unwrap();
    let delta = mounted.take_delta(&mut store);
    assert!(
        grids
            .apply_delta(&mut tree, &store, Some(&mounted), &delta, |_, _| {})
            .is_empty()
    );
    let plan = grids.get(id).unwrap().plan(&[]);
    let header_tile = plan
        .tiles()
        .iter()
        .find(|tile| matches!(tile.slot(), GridSlot::Header(_)))
        .unwrap();
    let item_tile = plan
        .tiles()
        .iter()
        .find(|tile| matches!(tile.slot(), GridSlot::Item(_)))
        .unwrap();
    assert_eq!(header_tile.rect().height, 36.0);
    assert_eq!(item_tile.rect().width, 64.0);
    assert_eq!(item_tile.rect().height, 50.0);
}
