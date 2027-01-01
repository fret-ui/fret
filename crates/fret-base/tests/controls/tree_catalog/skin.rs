use super::*;

#[test]
fn replacement_skin_scrolls_ten_thousand_rows_with_persistent_slots() {
    const ROWS: usize = 10_000;
    const SLOTS: usize = 4;
    let mut scene = Scene::new();
    scene.set_rows((0..ROWS).map(|index| TreeRow::new(row_key(index), format!("Species {index}"))));
    scene.install_skin(SLOTS, None);
    let baseline = scene.tree.len();
    let retained: Vec<_> = (0..SLOTS)
        .map(|index| {
            let key = row_key(index);
            let view = scene.view();
            let mount = view.row_mount(&key).unwrap();
            (
                mount.root_instance(),
                view.row_node(&key).unwrap(),
                view.row_path(&key, "label").unwrap(),
            )
        })
        .collect();
    let key = row_key(0);
    let token = scene.view().slot_token(&key).unwrap();
    let (_, node, path) = retained[0];
    let request = SemanticActionRequest::new(&scene.tree, node, SemanticsActions::ACTIVATE, None);
    scene.tree.emit_path_edit(
        node,
        path,
        EditMode::Absolute(UiValue::from("stale label")),
        EditPhase::Commit,
        ChangeSource::Keyboard,
    );
    let action = scene.tree.pending_actions().last().unwrap().clone();
    let guarded = scene
        .view()
        .guard_action(&scene.tree, &scene.store, action)
        .unwrap();
    let mut removals = scene.tree.removal_cursor();

    for offset in 1..=ROWS - SLOTS {
        scene.scroll_row(offset);
        let logical_index = offset + SLOTS - 1;
        let key = row_key(logical_index);
        let view = scene.view();
        let (instance, node, path) = retained[logical_index % SLOTS];
        assert_eq!(view.row_mount(&key).unwrap().root_instance(), instance);
        assert_eq!(view.row_node(&key), Some(node));
        assert_eq!(view.row_path(&key, "label"), Some(path));
        assert_eq!(
            scene.store.get(path),
            Some(&UiValue::from(format!("Species {logical_index}")))
        );
        assert_eq!(view.resident_slots(), SLOTS);
        assert_eq!(scene.tree.len(), baseline);
    }
    assert_eq!(scene.tree.drain_removals(&mut removals).unwrap().count(), 0);
    assert!(!scene.view().accepts_slot_token(token));
    assert!(scene.view().validate_action(&scene.tree, guarded).is_none());
    assert!(
        scene
            .runtime
            .dispatch_semantic(
                &mut scene.tree,
                &mut scene.store,
                scene.mount.root(),
                SeatId::PRIMARY,
                request,
            )
            .is_none()
    );
}

#[test]
fn replacement_skin_requires_an_item_even_without_rows() {
    let mut scene = Scene::new();
    let source = SCENE.replace(
        "row_height: 20",
        "row_height: 20, row_template: \"HerbariumSlip\", row_capacity: 4",
    ) + &row_template_body()
        .replace(" wraps headless::TreeView::Item", "")
        .replace("@wire(headless::TreeView::Trigger) ", "")
        .replace("@wire(headless::TreeView::Input) ", "")
        .replace(" as export part item", "");
    let baseline = scene.tree.len();
    let error = scene.reload_source(&source).unwrap_err();
    assert!(error.message.contains("item"), "{error}");
    assert_eq!(scene.tree.len(), baseline);

    let module = parse_blueprint(
        &ROW_TEMPLATE
            .replace(" wraps headless::TreeView::Item", "")
            .replace("@wire(headless::TreeView::Trigger) ", "")
            .replace("@wire(headless::TreeView::Input) ", "")
            .replace(" as export part item", ""),
    )
    .unwrap()
    .compile(&[])
    .unwrap();
    assert!(matches!(
        scene.runtime.set_tree_view_skin(
            &mut scene.tree,
            &mut scene.store,
            &scene.mount,
            scene.id,
            TreeViewSkin::new(module, "HerbariumSlip", 4),
        ),
        Err(TreeViewError::RowPart { name: "item", .. })
    ));
    assert_eq!(scene.tree.len(), baseline);
}

#[test]
fn declarative_skin_follows_bound_template_capacity_and_overscan() {
    let source = SCENE.replace("@fret(1)", "@fret(1)\nextern readonly skin: String\nextern readonly capacity: Int?\nextern readonly overscan: Int?").replace(
        "row_height: 20",
        r#"row_height: 20, row_template: skin, row_capacity: capacity, row_overscan: overscan"#,
    ) + row_template_body();
    let mut scene = Scene::from_source(&source);
    scene.layout();
    scene.set_rows((0..30).map(|index| TreeRow::new(row_key(index), "Specimen")));
    let set_prop = |scene: &mut Scene, name: &str, value: UiValue| {
        let path = scene.store.path(name);
        assert!(scene.store.set(path, value));
        scene
            .runtime
            .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
            .unwrap();
    };
    assert_eq!(scene.view().mounted_rows().count(), 0);

    set_prop(&mut scene, "skin", "HerbariumSlip".into());
    assert_eq!(scene.view().mounted_rows().count(), 6);
    set_prop(&mut scene, "overscan", 99_i64.into());
    assert_eq!(scene.view().mounted_rows().count(), 30);
    set_prop(&mut scene, "capacity", 5_i64.into());
    assert_eq!(scene.view().mounted_rows().count(), 5);
    set_prop(&mut scene, "overscan", (-1_i64).into());
    assert_eq!(scene.view().mounted_rows().count(), 4);

    for template in ["Missing", "", "HerbariumSlip"] {
        let old_row = scene.view().row_node(&row_key(0));
        set_prop(&mut scene, "skin", template.into());
        assert_eq!(scene.view().visible_keys().len(), 30);
        assert_eq!(
            scene.view().mounted_rows().count(),
            if template == "HerbariumSlip" { 4 } else { 0 },
        );
        if let Some(node) = old_row {
            assert!(scene.tree.kind(node).is_none());
            assert!(scene.runtime.part_owner(node).is_none());
        }
    }
}

#[test]
fn feedback_refreshes_virtual_rows_before_hit_test() {
    let source = r#"
@fret(1)
tokens RowTokens as row_tokens { opacity: Number = 1.0 }
export component SeedLedger() {
    col(w: 100vw, h: 80px) @container(axis: .inline) {
        if container.w > 200px { frame(w: .fill, h: 60px) }
        tree_view &ledger(key: "ledger", w: .fill, h: 1fr,
            row_height: 20, row_template: "HerbariumSlip", row_capacity: 8, row_overscan: 0) {
            scroll_view &cabinet(key: "cabinet", w: .fill, h: 1fr, axis: .y) {
                host_slot &drawers(key: "drawers", w: .fill, h: .fit) @wire(headless::TreeView::Content) as part content
            }
        }
    }
}
"#
    .to_owned()
        + row_template_body();
    let mut scene = Scene::from_source(&source);
    let mut text = TextLayoutCache::new();
    let mut paint_cache = PaintCache::default();
    let mut draw_list = DrawList::new();
    let root = scene.mount.root();
    let mut step = |scene: &mut Scene, width| {
        UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut scene.tree,
                store: &mut scene.store,
                text: &mut text,
                paint_cache: &mut paint_cache,
                draw_list: &mut draw_list,
            },
            &mut scene.runtime,
        )
        .step(
            SurfaceFrameInput::new(root, ViewportMetrics::new([width, 80.0]), 1.0, 0.0),
            [&mut scene.mount],
        )
        .unwrap();
    };
    step(&mut scene, 184.0);
    scene.set_rows((0..8).map(|index| TreeRow::new(row_key(index), "Specimen")));
    step(&mut scene, 184.0);
    assert_eq!(scene.view().mounted_rows().count(), 4);
    let removed = scene.view().slot_token(&row_key(3)).unwrap();

    step(&mut scene, 240.0);
    assert_eq!(scene.view().mounted_rows().count(), 1);
    assert!(!scene.view().accepts_slot_token(removed));
    let row = scene.view().row_node(&row_key(0)).unwrap();
    let hit = scene.tree.hit_test(root, [8.0, 70.0]).unwrap();
    assert!(
        std::iter::successors(Some(hit), |&node| scene.tree.parent(node)).any(|node| node == row)
    );
}

#[test]
fn declarative_skin_retries_a_rejected_capacity_after_viewport_resize() {
    let source = SCENE.replace("@fret(1)", "@fret(1)\nextern readonly capacity: Int?").replace(
        "row_height: 20",
        r#"row_height: 20, row_template: "HerbariumSlip", row_capacity: capacity, row_overscan: 0"#,
    ).replace("h: 80px, axis: .y", "h: 100vh, axis: .y") + row_template_body();
    let mut scene = Scene::from_source(&source);
    let capacity = scene.store.key::<i64>("capacity");
    assert!(scene.store.set_typed(capacity, 4));
    scene
        .runtime
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    scene.layout();
    let key = row_key(0);
    scene.set_rows((0..8).map(|index| TreeRow::new(row_key(index), "Specimen")));
    let old_node = scene.view().row_node(&key).unwrap();
    let old_token = scene.view().slot_token(&key).unwrap();
    assert_eq!(scene.view().mounted_rows().count(), 4);

    assert!(scene.store.set_typed(capacity, 0));
    scene
        .runtime
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    assert_eq!(scene.view().mounted_rows().count(), 4);
    assert_eq!(scene.view().row_node(&key), Some(old_node));
    assert!(scene.view().accepts_slot_token(old_token));

    let root = scene.mount.root();
    let mut text = TextLayoutCache::new();
    let mut paint_cache = PaintCache::default();
    let mut draw_list = DrawList::default();
    for _ in 0..2 {
        UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut scene.tree,
                store: &mut scene.store,
                text: &mut text,
                paint_cache: &mut paint_cache,
                draw_list: &mut draw_list,
            },
            &mut scene.runtime,
        )
        .step(
            SurfaceFrameInput::new(root, ViewportMetrics::new([184.0, 20.0]), 1.0, 0.0),
            [&mut scene.mount],
        )
        .unwrap();
    }
    assert_eq!(scene.view().mounted_rows().count(), 1);
    assert!(scene.view().row_node(&key).is_some());
    assert!(!scene.view().accepts_slot_token(old_token));
    assert!(scene.tree.kind(old_node).is_none());
}

#[test]
fn standalone_publication_keeps_actions_when_neither_tree_pool_fits() {
    let source = SCENE
        .replace(
            "@fret(1)",
            "@fret(1)\nextern readonly capacity: Int?\naction committed()",
        )
        .replace(
            "row_height: 20",
            r#"row_height: 20, row_template: "HerbariumSlip", row_capacity: capacity, row_overscan: 0"#,
        )
        .replace("h: 80px", "h: 100vh")
        .replace(
            "@wire(headless::TreeView::Content) as export part content\n",
            "@wire(headless::TreeView::Content) as export part content\n            frame &commit(w: 0px, h: 0px) { on click => emit committed() }\n",
        )
        + row_template_body();
    let mut scene = Scene::from_source(&source);
    let capacity = scene.store.key::<i64>("capacity");
    assert!(scene.store.set_typed(capacity, 4));
    scene.frame();
    scene.set_rows((0..8).map(|index| TreeRow::new(row_key(index), "Specimen")));
    assert_eq!(scene.view().mounted_rows().count(), 4);
    let old_slot = scene.view().slot_token(&row_key(0)).unwrap();

    scene.height = 120.0;
    scene.layout();
    assert_eq!(
        scene
            .tree
            .scroll_viewport_rect(scene.viewport)
            .unwrap()
            .height,
        120.0
    );
    assert!(scene.store.set_typed(capacity, 3));
    assert!(scene.tree.trigger(
        scene.mount.named_node("commit").unwrap(),
        &EventKind::Click,
        ChangeSource::Programmatic
    ));
    let publish = |scene: &mut Scene| {
        UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut scene.tree,
                store: &mut scene.store,
                text: &mut TextLayoutCache::new(),
                paint_cache: &mut PaintCache::default(),
                draw_list: &mut DrawList::new(),
            },
            &mut scene.runtime,
        )
        .publish([&mut scene.mount], |_, _, _, _| {})
        .unwrap()
    };
    let actions = publish(&mut scene).into_actions().collect::<Vec<_>>();
    let committed = scene.mount.host_action("committed").unwrap();
    assert!(
        matches!(actions.as_slice(), [UiAction::Trigger { action, .. }] if *action == committed)
    );
    assert_eq!(scene.view().mounted_rows().count(), 4);
    assert!(scene.view().accepts_slot_token(old_slot));
    assert!(publish(&mut scene).actions().is_empty());

    scene.height = 60.0;
    scene.frame();
    assert_eq!(scene.view().mounted_rows().count(), 3);
    assert!(!scene.view().accepts_slot_token(old_slot));
}

#[test]
fn a_pending_skin_retries_after_row_model_changes_at_fixed_viewport_size() {
    let source = SCENE
        .replace("@fret(1)", "@fret(1)\nextern readonly skin: String")
        .replace(
            "row_height: 20",
            r#"row_height: 20, row_template: skin, row_capacity: 1, row_overscan: 0"#,
        )
        + row_template_body();
    for change in ["replacement", "expansion", "filter", "height"] {
        let mut scene = Scene::from_source(&source);
        scene.layout();
        let oak = TreeRow::new("oak", "Oak").with_expanded(true);
        scene.set_rows(std::iter::once(oak).chain((1..8).map(|index| {
            let mut row = TreeRow::new(row_key(index), "Ash");
            if change == "expansion" {
                row = row.with_parent(Some("oak".into()));
            }
            row
        })));
        let skin = scene.store.path("skin");
        assert!(scene.store.set(skin, "HerbariumSlip".into()));
        scene
            .runtime
            .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
            .unwrap();
        assert_eq!(scene.view().resident_slots(), 0, "{change}");
        assert!(!scene.frame());

        match change {
            "replacement" => scene.set_rows([TreeRow::new("oak", "Oak")]),
            "expansion" => assert!(
                scene
                    .runtime
                    .set_tree_row_expanded(
                        &mut scene.tree,
                        &mut scene.store,
                        scene.id,
                        "oak",
                        false
                    )
                    .unwrap()
            ),
            "filter" => scene
                .runtime
                .set_tree_view_filter(&mut scene.tree, &mut scene.store, scene.id, "oak")
                .unwrap(),
            "height" => assert!(
                scene
                    .runtime
                    .set_tree_row_height(
                        &mut scene.tree,
                        &mut scene.store,
                        scene.id,
                        "oak",
                        Some(80.0)
                    )
                    .unwrap()
            ),
            _ => unreachable!(),
        }
        assert!(scene.view().row_node("oak").is_some(), "{change}");
        assert_eq!(scene.view().resident_slots(), 1, "{change}");
    }
}

#[test]
fn the_first_pending_skin_row_and_its_recycled_slot_inherit_the_parent_theme() {
    let source = SCENE
        .replace(
            "@fret(1)",
            "@fret(1)\nextern readonly skin: String\ntheme pooled for RowTokens { opacity = 0.5 }",
        )
        .replace(
            r#"host_slot &drawers(key: "drawers", w: .fill, h: .fit) @wire(headless::TreeView::Content) as export part content"#,
            r#"host_slot &drawers(key: "drawers", w: .fill, h: .fit) @wire(headless::TreeView::Content) as export part content @theme(apply: pooled)"#,
        )
        .replace(
            "row_height: 20",
            r#"row_height: 20, row_template: skin, row_capacity: 1, row_overscan: 0"#,
        )
        + row_template_body();
    let mut scene = Scene::from_source(&source);
    scene.layout();
    scene.set_rows((0..8).map(|index| TreeRow::new(row_key(index), "Specimen")));
    let skin = scene.store.path("skin");
    assert!(scene.store.set(skin, "HerbariumSlip".into()));
    scene
        .runtime
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    assert_eq!(scene.view().resident_slots(), 0);

    scene
        .tree
        .node_mut(scene.viewport)
        .unwrap()
        .edit_style(|style| {
            style.h = Some(fret_core::layout::AxisSizing::Length(Length::Px(20.0)));
        })
        .unwrap();
    scene.layout();
    scene.refresh();
    let first = scene.view().row_node(&row_key(0)).unwrap();
    assert_eq!(scene.tree.style(first).unwrap().opacity, 0.5);
    scene.layout();
    scene.scroll_row(1);
    assert_eq!(scene.view().row_node(&row_key(1)), Some(first));
    assert_eq!(scene.tree.style(first).unwrap().opacity, 0.5);
}

#[test]
fn declarative_skin_prebuilt_and_later_rows_use_the_shared_environment() {
    let source = SCENE.replace(
        "row_height: 20",
        "row_height: 20, row_template: \"HerbariumSlip\"",
    ) + &row_template_body().replace(
        "state label: String = \"\"",
        r#"state label: String = ""
    state initial_width: Number = $view.w / 1px
    out initial_view_width: Number = initial_width"#,
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut runtime = BaseRuntime::default();
    let surface = tree.spawn(NodeKind::Box, NodeStyle::default());
    store.set_surface_environment(
        &tree,
        surface,
        SurfaceEnvironment::new(ViewportMetrics::new([640.0, 480.0]), 1.0, 1.0),
    );
    let mount = runtime
        .mount(
            &mut tree,
            &mut store,
            parse_blueprint(&source).unwrap(),
            "SeedLedger",
            MountOptions::default()
                .with(|options| options.environment = EnvironmentScope::Shared(surface)),
        )
        .unwrap();
    assert_eq!(tree.parent(mount.root()), None);
    let outline = find_by_key(&tree, &store, &mount, mount.root(), "ledger").unwrap();
    let id = runtime.control(outline).unwrap();
    assert_eq!(runtime.tree_view(id).unwrap().resident_slots(), 1);
    tree.append_child(surface, mount.root()).unwrap();
    runtime
        .set_tree_view_rows(
            &mut tree,
            &mut store,
            id,
            [TreeRow::new("a", "Chicory"), TreeRow::new("b", "Aster")],
        )
        .unwrap();
    for key in ["a".into(), "b".into()] {
        let row = runtime.tree_view(id).unwrap().row_mount(&key).unwrap();
        assert_eq!(row.presenting_surface(), surface);
        assert_eq!(
            row.named_output("initial_view_width"),
            Some(&UiValue::F64(640.0))
        );
    }
}

#[test]
fn declarative_skin_reloads_with_the_module_and_rejects_a_missing_template() {
    let source = |opacity, content| {
        SCENE
            .replace(
                "@fret(1)",
                &format!("@fret(1)\nskin SlipSkin {{\n    opacity: {opacity}\n}}"),
            )
            .replace(
                "row_height: 20",
                "row_height: 20, row_template: \"HerbariumSlip\"",
            )
            .replace(
                r#"&drawers(key: "drawers", w: .fill, h: .fit) @wire(headless::TreeView::Content) as export part content"#,
                &format!(
                    r#"&{content}(key: "{content}", w: .fill, h: .fit) @wire(headless::TreeView::Content) as export part content"#
                ),
            )
            + &row_template_body().replace("opacity: $row_tokens.opacity", "skin: SlipSkin")
    };
    let mut scene = Scene::from_source(&source(0.5, "drawers"));
    let key = row_key(0);
    let second = row_key(1);
    scene.set_rows([
        TreeRow::new(key.clone(), "Chicory"),
        TreeRow::new(second.clone(), "Nettle"),
    ]);
    let row_style = |scene: &Scene| {
        let node = scene.view().row_node(&key).unwrap();
        scene.tree.style(node).unwrap().opacity
    };
    let reload = |scene: &mut Scene, source: String| {
        scene
            .runtime
            .reload(
                &mut scene.tree,
                &mut scene.store,
                &mut scene.mount,
                parse_blueprint(&source).unwrap(),
            )
            .unwrap();
    };
    assert_eq!(row_style(&scene), 0.5);
    let first = scene.view().slot_token(&key).unwrap();
    let row = scene.view().row_node(&key).unwrap();
    let semantics = scene.tree.semantics_id(row);
    scene.layout();
    assert!(scene.tree.set_focus_in(scene.mount.root(), scene.root));
    assert!(scene.key(KeyCode::Function(2)).consumed);
    let editor = scene.tree.focused().unwrap();
    assert!(
        scene
            .dispatch(InputEvent::TextCommit("Draft".into()))
            .consumed
    );
    reload(&mut scene, source(0.25, "drawers"));
    assert_eq!(row_style(&scene), 0.25);
    assert_eq!(scene.view().slot_token(&key), Some(first));
    assert_eq!(scene.view().row_node(&key), Some(row));
    assert_eq!(scene.tree.semantics_id(row), semantics);
    assert_eq!(scene.tree.focused(), Some(editor));
    assert_eq!(scene.tree.text_edit(editor).unwrap().draft(), "Draft");

    reload(
        &mut scene,
        source(0.25, "drawers").replace("skin: SlipSkin", "opacity: 0.4"),
    );
    assert_eq!(row_style(&scene), 0.4);
    assert_eq!(scene.view().slot_token(&key), Some(first));
    assert_eq!(scene.tree.semantics_id(row), semantics);
    assert_eq!(scene.tree.focused(), Some(editor));
    assert_eq!(scene.tree.text_edit(editor).unwrap().draft(), "Draft");
    let second_root = scene.view().row_mount(&second).unwrap().root();
    let style = scene.tree.style(second_root).unwrap();
    assert_eq!(style.position, Position::Absolute);
    assert_eq!(style.inset.top, Length::Px(20.0));
    assert!(scene.key(KeyCode::Escape).consumed);

    let retained = scene.view().slot_token(&key).unwrap();
    assert!(
        scene
            .reload_source(&source(0.75, "drawers").replace(
                ", row_template: \"HerbariumSlip\"",
                ", row_template: \"Missing\"",
            ))
            .is_err()
    );
    assert_eq!(row_style(&scene), 0.4);
    assert_eq!(scene.view().slot_token(&key), Some(retained));

    let module = parse_blueprint(ROW_TEMPLATE).unwrap().compile(&[]).unwrap();
    scene
        .runtime
        .set_tree_view_skin(
            &mut scene.tree,
            &mut scene.store,
            &scene.mount,
            scene.id,
            TreeViewSkin::new(module, "HerbariumSlip", 8).with_overscan(0),
        )
        .unwrap();
    let explicit = scene.view().slot_token(&key).unwrap();
    reload(
        &mut scene,
        source(0.75, "drawers").replace(
            ", row_template: \"HerbariumSlip\"",
            ", row_template: \"Missing\"",
        ),
    );
    assert_eq!(row_style(&scene), 1.0);
    assert_eq!(scene.view().slot_token(&key), Some(explicit));
    reload(&mut scene, source(0.25, "replacement"));
    assert_eq!(row_style(&scene), 1.0);
    assert!(!scene.view().accepts_slot_token(explicit));
}

#[test]
fn compatible_tree_skin_reload_refreshes_recycled_row_eligibility() {
    let source = |disabled| {
        SCENE.replace(
            "row_height: 20",
            "row_height: 20, row_template: \"HerbariumSlip\", row_overscan: 0",
        ) + &row_template_body().replace("opacity:", &format!("disabled: {disabled}, opacity:"))
    };
    for initially_disabled in [true, false] {
        let mut scene = Scene::from_source(&source(initially_disabled));
        scene.set_rows(
            (0..16).map(|index| TreeRow::new(row_key(index), format!("Species {index}"))),
        );
        scene.layout();
        scene.refresh();
        scene.layout();
        let key = row_key(1);
        let row = scene.view().row_node(&key).unwrap();
        assert_eq!(
            scene
                .tree
                .semantic_flags(row)
                .contains(SemanticsFlags::DISABLED),
            initially_disabled
        );

        scene.scroll_row(8);
        assert!(scene.view().row_node(&key).is_none());
        let resident = row_key(8);
        let token = scene.view().slot_token(&resident).unwrap();
        scene.reload_source(&source(!initially_disabled)).unwrap();
        assert_eq!(scene.view().slot_token(&resident), Some(token));
        assert!(scene.view().row_node(&key).is_none());

        let surface = scene.mount.root();
        assert!(scene.runtime.focus_tree_item(
            &mut scene.tree,
            surface,
            scene.id,
            &key,
            SeatId::PRIMARY
        ));
        scene.refresh();
        scene.layout();
        scene.refresh();
        let row = scene.view().row_node(&key).unwrap();
        assert_eq!(
            scene
                .tree
                .semantic_flags(row)
                .contains(SemanticsFlags::DISABLED),
            !initially_disabled
        );
        let active = scene
            .tree
            .semantic_node(scene.root)
            .unwrap()
            .active_descendant;
        assert_eq!(active == Some(row), initially_disabled);
        assert!(
            scene
                .view()
                .pending_focus_row_key(SeatId::PRIMARY)
                .is_none()
        );
    }
}

#[test]
fn deep_tree_rows_keep_finite_indentation_through_compatible_reload() {
    let source = SCENE.replace(
        "row_height: 20",
        "row_height: 20, indentation: 200_000_000_000_000_000_000_000_000_000_000_000_000.0, row_template: \"HerbariumSlip\"",
    ) + row_template_body();
    let mut scene = Scene::from_source(&source);
    scene.set_rows((0..3usize).map(|index| {
        TreeRow::new(row_key(index), format!("Level {index}"))
            .with_parent(index.checked_sub(1).map(row_key))
            .with_expanded(true)
    }));
    scene.layout();
    scene.refresh();

    let key = row_key(2);
    let row = scene.view().row_mount(&key).unwrap().root();
    assert_eq!(
        scene.tree.style(row).unwrap().inset.start,
        Length::Px(f32::MAX)
    );
    let token = scene.view().slot_token(&key).unwrap();
    scene
        .reload_source(&source.replace("opacity: $row_tokens.opacity", "opacity: 0.5"))
        .unwrap();
    assert_eq!(scene.view().slot_token(&key), Some(token));
    assert_eq!(
        scene.tree.style(row).unwrap().inset.start,
        Length::Px(f32::MAX)
    );
}

#[test]
fn compatible_tree_skin_reload_admits_all_resident_slots_with_the_parent() {
    #[derive(Default)]
    struct Publications(Mutex<Vec<bool>>);

    impl FrameDiagnosticSink for Publications {
        fn on_stage_boundary(
            &self,
            _: TreeId,
            _: u64,
            _: FrameStage,
            records: &[FrameDiagnosticRecord],
        ) {
            self.0
                .lock()
                .unwrap()
                .extend(records.iter().filter_map(|record| match record {
                    FrameDiagnosticRecord::PublicationBatch { committed, .. } => Some(*committed),
                    _ => None,
                }));
        }
    }

    let source = SCENE
        .replace(
            "row_height: 20",
            "row_height: 20, row_template: \"HerbariumSlip\"",
        )
        .replace(
            r#"host_slot &drawers(key: "drawers", w: .fill, h: .fit) @wire(headless::TreeView::Content) as export part content"#,
            r#"row_host &drawers(key: "drawers", w: .fill, h: .fit) @wire(headless::TreeView::Content) as export part content"#,
        )
        + &row_template_body().replace("opacity: $row_tokens.opacity", "opacity: 1.0");
    let candidate = source.replace("opacity: 1.0)", "opacity: 1.0, isolation: .isolate)");
    let namespace = MountId("mod.tree".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.allow_action(namespace.qualify("inscribe"), ActionPermission::default());
    policy.gpu_surface = Some(
        GpuSurfaceBounds::new([200, 200], 1.0, NonZeroU32::MIN).expect("valid GPU surface bounds"),
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut tags = CONTROL_TAGS.to_vec();
    tags.push(fret_data::schema::TagSpec::new("row_host", &[]));
    store
        .set_gpu_device_limits(
            policy
                .limits
                .gpu
                .with(|options| options.max_isolated_layers = 1),
        )
        .unwrap();
    let mut mount = BlueprintDraft::new(
        fret_data::blueprint::parse_blueprint_with_tags(&source, &tags).unwrap(),
    )
    .mount_with_tags(
        &mut tree,
        &mut store,
        "SeedLedger",
        MountOptions::default().with(|options| {
            options.namespace = Some(namespace);
            options.track_changes = true;
        }),
        &policy,
        &tags,
    )
    .unwrap();
    let mut runtime = BaseRuntime::default();
    runtime.attach(&mut tree, &mut store, &mount).unwrap();
    let root = find_by_key(&tree, &store, &mount, mount.root(), "ledger").unwrap();
    let id = runtime.control(root).unwrap();
    runtime
        .set_tree_view_rows(
            &mut tree,
            &mut store,
            id,
            [TreeRow::new("oak", "Oak"), TreeRow::new("ash", "Ash")],
        )
        .unwrap();
    tree.layout(LayoutPass::new(ViewportMetrics::new([184.0, 80.0])));
    runtime
        .refresh_tree_view(&mut tree, &mut store, id)
        .unwrap();
    let module = Arc::clone(mount.module().unwrap());
    let keys = ["oak".into(), "ash".into()];
    let tokens = keys
        .each_ref()
        .map(|key| runtime.tree_view(id).unwrap().slot_token(key).unwrap());
    let publications = Arc::new(Publications::default());
    tree.set_diagnostic_sink(Some(publications.clone()));
    let error = runtime
        .reload(
            &mut tree,
            &mut store,
            &mut mount,
            fret_data::blueprint::parse_blueprint_with_tags(&candidate, &tags).unwrap(),
        )
        .unwrap_err();
    assert!(
        error.message.contains("IsolatedLayers demand of 2"),
        "{error}"
    );
    assert!(Arc::ptr_eq(mount.module().unwrap(), &module));
    let view = runtime.tree_view(id).unwrap();
    assert_eq!(
        keys.each_ref().map(|key| view.slot_token(key)),
        tokens.map(Some)
    );
    for key in &keys {
        let row = view.row_mount(key).unwrap();
        assert!(Arc::ptr_eq(row.module().unwrap(), &module));
        assert_eq!(row.gpu_admission_budget().isolated_layers, 0);
    }
    tree.flush_diagnostics(1, FrameStage::Publication);
    assert_eq!(*publications.0.lock().unwrap(), [false]);

    store.set_gpu_device_limits(policy.limits.gpu).unwrap();
    runtime
        .reload(
            &mut tree,
            &mut store,
            &mut mount,
            fret_data::blueprint::parse_blueprint_with_tags(&candidate, &tags).unwrap(),
        )
        .unwrap();
    let view = runtime.tree_view(id).unwrap();
    for (key, token) in keys.each_ref().into_iter().zip(tokens) {
        assert_eq!(view.slot_token(key), Some(token));
        let row = view.row_mount(key).unwrap();
        assert!(Arc::ptr_eq(row.module().unwrap(), mount.module().unwrap()));
        assert_eq!(row.gpu_admission_budget().isolated_layers, 1);
    }
    tree.flush_diagnostics(2, FrameStage::Publication);
    assert_eq!(*publications.0.lock().unwrap(), [false, true]);
}

#[test]
fn tree_gpu_admission_parks_and_recovers_when_another_mount_releases_its_budget() {
    let source = SCENE
        .replace(
            "@fret(1)",
            "@fret(1)\nskin SlipSkin {\n    isolation: .isolate\n}",
        )
        .replace(
            "row_height: 20",
            r#"row_height: 20, row_template: "HerbariumSlip", row_capacity: 2, row_overscan: 0"#,
        )
        .replace("h: 80px", "h: 100vh")
        .replace("host_slot &drawers", "row_host &drawers")
        + &row_template_body().replace("opacity: $row_tokens.opacity", "skin: SlipSkin");
    let policy = |namespace: &str| {
        let namespace = MountId(namespace.into());
        let mut policy = SandboxPolicy::for_mount(namespace.clone());
        policy.allow_action(namespace.qualify("inscribe"), ActionPermission::default());
        policy.gpu_surface = Some(
            GpuSurfaceBounds::new([200, 200], 1.0, NonZeroU32::MIN)
                .expect("valid GPU surface bounds"),
        );
        policy
    };
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let tree_policy = policy("mod.tree");
    store
        .set_gpu_device_limits(
            tree_policy
                .limits
                .gpu
                .with(|options| options.max_isolated_layers = 2),
        )
        .unwrap();
    let mut tags = CONTROL_TAGS.to_vec();
    tags.push(fret_data::schema::TagSpec::new("row_host", &[]));
    let mount = BlueprintDraft::new(
        fret_data::blueprint::parse_blueprint_with_tags(&source, &tags).unwrap(),
    )
    .mount_with_tags(
        &mut tree,
        &mut store,
        "SeedLedger",
        MountOptions::default().with(|options| {
            options.namespace = Some(MountId("mod.tree".into()));
            options.track_changes = true;
        }),
        &tree_policy,
        &tags,
    )
    .unwrap();
    let mut blocker = BlueprintDraft::new(
        parse_blueprint("@fret(1)\nexport component Blocker() {\n    row(isolation: .isolate)\n}")
            .unwrap(),
    )
    .mount_with_tags(
        &mut tree,
        &mut store,
        "Blocker",
        MountOptions::default()
            .with(|options| options.namespace = Some(MountId("mod.blocker".into()))),
        &policy("mod.blocker"),
        &[],
    )
    .unwrap();
    let mut runtime = BaseRuntime::default();
    runtime.attach(&mut tree, &mut store, &mount).unwrap();
    let root = find_by_key(&tree, &store, &mount, mount.root(), "ledger").unwrap();
    let viewport = find_by_key(&tree, &store, &mount, root, "cabinet").unwrap();
    let id = runtime.control(root).unwrap();
    let mut scene = Scene {
        tree,
        store,
        runtime,
        mount,
        source,
        id,
        root,
        viewport,
        height: 20.0,
    };
    scene.layout();
    scene.set_rows([TreeRow::new("oak", "Oak"), TreeRow::new("ash", "Ash")]);
    let token = scene.view().slot_token(&"oak".into()).unwrap();
    assert_eq!(scene.view().mounted_rows().count(), 1);

    scene.height = 40.0;
    scene.layout();
    let error = scene
        .runtime
        .refresh_tree_view(&mut scene.tree, &mut scene.store, id)
        .unwrap_err();
    assert!(
        error.to_string().contains("IsolatedLayers demand of 3"),
        "{error}"
    );
    let _ = scene.tree.take_anim_frame_request();
    for _ in 0..2 {
        assert!(!scene.frame());
        assert_eq!(
            scene
                .tree
                .surface_wake_demand(scene.mount.root(), 0)
                .demand(),
            fret_core::WakeDemand::Parked
        );
        assert!(scene.view().accepts_slot_token(token));
        assert!(scene.view().row_node("ash").is_none());
    }

    blocker.unmount(&mut scene.tree, &mut scene.store);
    assert!(!scene.frame());
    assert!(scene.view().accepts_slot_token(token));
    assert!(scene.view().row_node("ash").is_some());
}

#[test]
fn incompatible_tree_skin_reload_validates_new_slots_before_replacing_the_old_pool() {
    let source = SCENE.replace(
        "row_height: 20",
        "row_height: 20, row_template: \"HerbariumSlip\"",
    ) + row_template_body();
    let mut scene = Scene::from_source(&source);
    let key = row_key(0);
    scene.set_rows([TreeRow::new(key.clone(), "Chicory")]);
    scene.layout();
    let slot = scene.view().slot_token(&key).unwrap();
    let row = scene.view().row_node(&key).unwrap();
    let semantic = scene.tree.semantics_id(row);
    let admitted = Arc::clone(scene.mount.module().unwrap());
    let reload = |scene: &mut Scene, source: &str| {
        scene.runtime.reload(
            &mut scene.tree,
            &mut scene.store,
            &mut scene.mount,
            parse_blueprint(source).unwrap(),
        )
    };
    let retagged = source.replace("HerbariumSlip", "ReplacementSlip");
    let invalid = retagged
        .replace(" wraps headless::TreeView::Item", "")
        .replace("@wire(headless::TreeView::Trigger) ", "")
        .replace("@wire(headless::TreeView::Input) ", "")
        .replace("as export part item", "as export part unused");
    let error = reload(&mut scene, &invalid).unwrap_err();
    assert!(error.message.contains("`item`"), "{error}");
    assert!(Arc::ptr_eq(scene.mount.module().unwrap(), &admitted));
    assert_eq!(scene.view().slot_token(&key), Some(slot));
    assert_eq!(scene.tree.semantics_id(row), semantic);
    assert!(scene.store.publication_stage().is_none());

    reload(&mut scene, &retagged).unwrap();
    assert!(scene.tree.kind(row).is_none());
    assert!(!scene.view().accepts_slot_token(slot));
    assert!(scene.view().row_node(&key).is_some());
    let mounted_row = scene.view().row_mount(&key).unwrap();
    assert!(Arc::ptr_eq(
        mounted_row.module().unwrap(),
        scene.mount.module().unwrap()
    ));
}

#[test]
fn a_failed_row_skin_admission_rolls_back_the_authored_source_write() {
    let source = SCENE
        .replace(
            "@fret(1)",
            "@fret(1)\nstate skin: String = \"HerbariumSlip\"",
        )
        .replace(
            "export component SeedLedger() {",
            r#"export component SeedLedger() {
    button(key: "replace") { on click => set skin = "BrokenSlip" }
"#,
        )
        .replace("row_height: 20", "row_height: 20, row_template: skin")
        + row_template_body()
        + &row_template_body()
            .replace("HerbariumSlip", "BrokenSlip")
            .replace(" wraps headless::TreeView::Item", "")
            .replace("@wire(headless::TreeView::Trigger) ", "")
            .replace("@wire(headless::TreeView::Input) ", "")
            .replace("as export part item", "as export part other");
    let mut scene = Scene::from_source(&source);
    let key = row_key(0);
    scene.set_rows([TreeRow::new(key.clone(), "Chicory")]);
    let row = scene.view().row_node(&key).unwrap();
    let token = scene.view().slot_token(&key).unwrap();
    let trigger = find_by_key(
        &scene.tree,
        &scene.store,
        &scene.mount,
        scene.mount.root(),
        "replace",
    )
    .unwrap();
    let revision = scene.store.value_revision();
    assert!(
        scene
            .tree
            .trigger(trigger, &fret_core::EventKind::Click, ChangeSource::Mouse)
    );
    let error = UiSurfaceRuntime::new(
        SurfaceFrame {
            tree: &mut scene.tree,
            store: &mut scene.store,
            text: &mut TextLayoutCache::new(),
            paint_cache: &mut PaintCache::default(),
            draw_list: &mut DrawList::default(),
        },
        &mut scene.runtime,
    )
    .publish([&mut scene.mount], |_, _, _, _| {
        panic!("unadmitted mount delta")
    })
    .unwrap_err();
    assert!(error.message.contains("`item`"), "{error}");
    assert_eq!(scene.store.value_revision(), revision);
    assert_eq!(scene.view().row_node(&key), Some(row));
    assert_eq!(scene.view().slot_token(&key), Some(token));
}
