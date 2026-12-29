#[track_caller]
fn accept_write(ui: &mut FretTester, target: PathId, expected: &UiValue) -> Vec<UiAction> {
    let output = ui.take_output();
    let commits: Vec<_> = output
        .actions
        .iter()
        .filter(|action| {
            matches!(
                action,
                UiAction::SetPath {
                    phase: EditPhase::Commit,
                    ..
                }
            )
        })
        .collect();
    let [
        action @ UiAction::SetPath {
            path,
            mode: EditMode::Absolute(value),
            ..
        },
    ] = commits.as_slice()
    else {
        panic!(
            "expected one absolute write to {target:?}, got {:?}",
            output.actions
        );
    };
    assert_eq!((*path, value), (target, expected));
    assert!(ui.store.set(target, expected.clone()));
    let revision = ui.store.revision(target).unwrap();
    assert!(ui.acknowledge_base_write(
        action,
        WriteOutcome::Accepted {
            canonical: expected.clone(),
            revision
        }
    ));
    ui.pump(Duration::ZERO).unwrap();
    assert_eq!(ui.store.get(target), Some(expected));
    output.actions
}

#[test]
fn studio_coordinate_order_and_disabled_link_follow_direction_and_theme() {
    CraftMatrix::new(&[MatrixCase::new([780, 180]).direction(Direction::Rtl)]).run(
        &[("studio_dark", 0.5), ("studio_high_contrast", 1.0)],
        |theme, _| {
            format!(
                r#"@fret(1)
import {{ Vec3Row, {theme} }} from "@fret_ui/studio"
export component Scene() {{
    col(w: 100%, h: 100%, pad: 16dp) @theme(apply: {theme}) {{
        Vec3Row(label: "Position", read_only: true, show_link: true)
    }}
}}
"#
            )
        },
        |&opacity, _, ui, theme| {
            let axes = ["X", "Y", "Z"].map(|name| find_plain_text(&ui.tree, name).unwrap());
            let bounds = axes.map(|axis| {
                assert_eq!(ui.tree.resolved_layout_direction(axis), Direction::Ltr);
                ui.tree.visual_bounds(axis).unwrap()
            });
            for pair in bounds.windows(2) {
                let [before, after] = [pair[0], pair[1]];
                assert!(after.y > before.y + 1.0 || after.x > before.x, "{bounds:?}");
            }
            let link = only(
                &ui,
                Finder::Label("Link Position axes").and(Finder::Role(SemanticsRole::Button)),
            );
            assert!(
                ui.tree
                    .semantic_flags(link)
                    .contains(SemanticsFlags::DISABLED)
            );
            assert_eq!(ui.tree.style(link).unwrap().opacity, opacity, "{theme}");
        },
    );
}

#[test]
fn devtools_element_actions_have_distinct_focus_and_activation_in_rtl() {
    let source = r#"@fret(1)
import { DevTools, studio_dark } from "@fret_ui/studio"
export component Scene() {
    state selected: Bool = false
    state expanded: Bool = false
    col(w: 100%, h: 100%) @theme(apply: studio_dark) {
        DevTools(elements: [{ id: 1u64, label: "Transforms", branch: true, expanded: expanded }]) {
            on select_element(key) => set selected = key == 1u64
            on toggle_branch(key) => set expanded = key == 1u64 && !expanded
        }
        if selected { text("Selected element") }
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [620, 400])
        .direction(Direction::Rtl)
        .mount();
    let button = |name| Finder::Label(name).and(Finder::Role(SemanticsRole::Button));
    let item = only(&ui, button("Transforms"));
    let expand = only(&ui, button("Expand Transforms"));
    assert_eq!(ui.tree.parent(item), ui.tree.parent(expand));
    for control in Finder::Role(SemanticsRole::Button).find(&ui.snapshot()) {
        assert!(
            std::iter::successors(ui.tree.parent(control), |node| ui.tree.parent(*node)).all(
                |node| ui
                    .tree
                    .semantic_node(node)
                    .is_none_or(|semantics| semantics.role != SemanticsRole::Button)
            )
        );
    }
    let icon = ui.tree.children(expand)[0];
    assert!(ui.tree.style(icon).unwrap().mirror_rtl);
    assert_eq!(ui.tree.resolved_layout_direction(icon), Direction::Rtl);
    assert!(ui.tree.set_focus_in(ui.root(), item));
    key_down(&mut ui, KeyCode::Tab);
    assert_eq!(ui.tree.focused(), Some(expand));
    key_down(&mut ui, KeyCode::Enter);
    assert!(find_plain_text(&ui.tree, "Selected element").is_none());
    let collapse = only(&ui, button("Collapse Transforms"));
    assert!(
        !ui.tree
            .style(ui.tree.children(collapse)[0])
            .unwrap()
            .mirror_rtl
    );
    ui.click(&button("Collapse Transforms"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    only(&ui, button("Expand Transforms"));
    ui.click(&button("Transforms"), true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert!(find_plain_text(&ui.tree, "Selected element").is_some());
}

#[test]
fn recycled_workbench_outliner_rows_use_live_keys_actions_and_disclosure() {
    let source = r#"@fret(1)
import { WorkbenchOutliner } from "@fret_ui/studio"

export component Scene() {
    col(w: 100%, h: 100%, pad: 12dp) {
        WorkbenchOutliner(w: 100%, h: 150dp)
    }
}
"#;
    let first_key = RowKey::Uint(9_007_199_254_740_999);
    let replacement_key = RowKey::Int(-7);
    let cases = CraftMatrix::product(&[[360, 180]], &[Direction::Ltr, Direction::Rtl], &[1.0]);
    CraftMatrix::new(&cases).run(
        &[("pooled workbench outliner", ())],
        |_, _| source,
        |_, case, mut ui, label| {
            let direction = case.direction;
            let outline = only(&ui, Finder::Key("outline"));
            let control = ui.base.control(outline).unwrap();
            let set_rows = |ui: &mut FretTester, rows: Vec<TreeRow<RowKey>>| {
                ui.with_mount(|tree, store, base, _| {
                    base.set_tree_view_rows_by_key(tree, store, control, rows)
                })
                .unwrap()
                .unwrap();
                ui.pump(Duration::ZERO).unwrap();
            };
            let row = |ui: &FretTester, key| {
                ui.base
                    .tree_view(control)
                    .unwrap()
                    .row_node_by_key(key)
                    .unwrap()
            };
            let mut child = TreeRow::new_typed("first-child", "First child");
            child.parent = Some(first_key.clone());
            set_rows(
                &mut ui,
                vec![TreeRow::new_typed(first_key.clone(), "Mesh"), child],
            );
            let slot = row(&ui, &first_key);
            let old_occupant = ui.tree.occupant_id(slot).unwrap();
            let chevron = ui.tree.find_by_key(slot, "disclosure-chevron").unwrap();
            let trigger = ui.tree.parent(chevron).unwrap();
            let assert_chevron = |ui: &FretTester, open| {
                required_bounds(ui, chevron);
                let [x, y, ..] = ui.tree.world_affine(chevron).unwrap().to_cols_array();
                assert!(ui.tree.style(chevron).unwrap().mirror_rtl);
                assert_eq!(ui.tree.resolved_layout_direction(chevron), direction);
                assert_eq!(
                    ui.tree.pseudo_state(trigger).contains(PseudoState::OPEN),
                    open
                );
                if open {
                    let down = if direction == Direction::Rtl {
                        -1.0
                    } else {
                        1.0
                    };
                    assert!(x.abs() < 1e-5 && (y - down).abs() < 1e-5);
                } else {
                    assert_eq!([x, y], [1.0, 0.0]);
                }
            };
            assert_chevron(&ui, false);
            for expanded in [true, false, true] {
                assert!(
                    ui.with_mount(|tree, store, base, _| {
                        base.set_tree_row_expanded(
                            tree,
                            store,
                            control,
                            &first_key.focus_key(),
                            expanded,
                        )
                    })
                    .unwrap()
                    .unwrap()
                );
                ui.pump(Duration::ZERO).unwrap();
                assert_chevron(&ui, expanded);
            }

            let hide = Finder::Label("Hide Mesh").and(Finder::Role(SemanticsRole::Button));
            ui.click(&hide, true).unwrap();
            ui.pump(Duration::ZERO).unwrap();
            assert_action(
                &mut ui,
                "studio.outliner.visibility",
                Some(UiValue::from(first_key.focus_key())),
            );

            set_rows(&mut ui, vec![]);
            let mut child = TreeRow::new_typed("replacement-child", "Replacement child");
            child.parent = Some(replacement_key.clone());
            set_rows(
                &mut ui,
                vec![TreeRow::new_typed(replacement_key.clone(), "Camera"), child],
            );
            assert_eq!(
                row(&ui, &replacement_key),
                slot,
                "the test must reuse a slot"
            );
            assert!(!old_occupant.is_live_in(&ui.tree));
            assert_chevron(&ui, false);

            let view = ui.base.tree_view(control).unwrap();
            let mount = view.row_mount(&replacement_key.focus_key()).unwrap();
            let projection = mount.state_path(None, "projection").unwrap();
            let publish =
                |ui: &mut FretTester, key: &RowKey, visible, locked, available: [bool; 3]| {
                    let [visibility, lock, layers] = available;
                    let actions = UiValue::Object(Arc::new(
                        [
                            ("visible".into(), UiValue::Bool(visible)),
                            ("locked".into(), UiValue::Bool(locked)),
                            ("can_toggle_visibility".into(), UiValue::Bool(visibility)),
                            ("can_toggle_lock".into(), UiValue::Bool(lock)),
                            ("can_change_layer".into(), UiValue::Bool(layers)),
                        ]
                        .into_iter()
                        .collect(),
                    ));
                    let value = UiValue::Object(Arc::new(
                        [
                            ("key".into(), UiValue::from(key.focus_key())),
                            ("actions".into(), actions),
                            ("disabled".into(), UiValue::Bool(false)),
                        ]
                        .into_iter()
                        .collect(),
                    ));
                    assert!(ui.store.set(projection, value));
                    ui.pump(Duration::ZERO).unwrap();
                };
            let visibility = ui.tree.find_by_key(slot, "visibility").unwrap();
            let lock = ui.tree.find_by_key(slot, "lock").unwrap();
            let layer = ui.tree.find_by_key(slot, "layer").unwrap();
            let assert_toggles = |ui: &FretTester, visible, locked| {
                for (button, expected) in [
                    (visibility, Some(visible)),
                    (lock, Some(locked)),
                    (layer, None),
                ] {
                    assert_eq!(ui.tree.semantic_node(button).unwrap().pressed, expected);
                }
            };
            assert_toggles(&ui, true, false);
            let glyph = ui.tree.children(visibility)[0];
            let eye = ui.tree.kind(glyph).unwrap().clone();
            assert!(matches!(&eye, NodeKind::Icon { .. }));
            publish(&mut ui, &first_key, false, true, [false; 3]);
            only(&ui, Finder::Label("Hide Camera"));
            publish(&mut ui, &replacement_key, false, true, [true, true, false]);
            assert!(
                Finder::Label("Change layer for Camera")
                    .find(&ui.snapshot())
                    .is_empty()
            );
            assert_eq!(
                ui.tree.semantic_node(visibility).unwrap().pressed,
                Some(false)
            );
            assert_eq!(ui.tree.semantic_node(lock).unwrap().pressed, Some(true));
            let show = Finder::Label("Show Camera").and(Finder::Role(SemanticsRole::Button));
            assert_eq!(
                only(
                    &ui,
                    Finder::Label("Show Camera").and(Finder::Role(SemanticsRole::Button))
                ),
                visibility
            );
            assert!(matches!(ui.tree.kind(glyph), Some(NodeKind::Icon { .. })));
            assert!(
                ui.tree.kind(glyph).unwrap() != &eye,
                "the live visibility glyph must switch"
            );
            ui.click(&show, true).unwrap();
            ui.pump(Duration::ZERO).unwrap();
            assert_action(
                &mut ui,
                "studio.outliner.visibility",
                Some(UiValue::from(replacement_key.focus_key())),
            );
            only(&ui, Finder::Label("Show Camera"));

            let unlock = only(
                &ui,
                Finder::Label("Unlock Camera").and(Finder::Role(SemanticsRole::Button)),
            );
            assert!(ui.tree.set_focus_in(ui.root(), unlock));
            key_down(&mut ui, KeyCode::Enter);
            ui.dispatch(InputEvent::KeyUp {
                stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
            });
            ui.pump(Duration::ZERO).unwrap();
            assert_action(
                &mut ui,
                "studio.outliner.lock",
                Some(UiValue::from(replacement_key.focus_key())),
            );

            publish(&mut ui, &replacement_key, true, false, [false, false, true]);
            for label in ["Hide Camera", "Lock Camera"] {
                assert!(Finder::Label(label).find(&ui.snapshot()).is_empty());
            }
            publish(&mut ui, &replacement_key, true, false, [true; 3]);
            assert_toggles(&ui, true, false);
            only(&ui, Finder::Label("Hide Camera"));
            only(&ui, Finder::Label("Lock Camera"));
            ui.by_role(Role::Button, "Change layer for Camera")
                .invoke()
                .unwrap();
            ui.pump(Duration::ZERO).unwrap();
            assert_action(
                &mut ui,
                "studio.outliner.layer",
                Some(UiValue::from(replacement_key.focus_key())),
            );
            assert_layout_clean(&mut ui, case.viewport, case.text_scale, label);
            if direction == Direction::Ltr {
                capture_fixture(&mut ui, "studio-outliner-recycled.png");
            }
        },
    );
}

#[test]
fn studio_collections_switch_from_loading_to_empty_to_rows() {
    let source = r#"@fret(1)
import { DataTable, TreeOutliner, WorkbenchOutliner } from "@fret_ui/studio"

extern readonly loading: Bool
extern readonly empty: Bool
action visibility(RowKey)

export component Scene() {
    col(w: 100%, h: 100%, gap: 8dp) {
        DataTable(loading: loading, empty: empty, viewport_height: 64dp,
            rows: [{ id: 1u64, cells: [{ id: 1u64, label: "Stale file" }] }])
        WorkbenchOutliner(mode: .Inline, loading: loading, empty: empty, h: 128dp, projected_items: [
            { item: { id: 2u64, label: "Stale mesh" }, actions: { visible: false, locked: true, can_change_layer: false } },
        ]) {
            on visibility(id) => emit visibility(id)
        }
        TreeOutliner(label: "Virtual outline", loading: loading, empty: empty,
            view_height: 64dp, loading_label: "Loading hierarchy", empty_label: "No hierarchy")
    }
}
"#;
    let mut store = DataStore::new();
    let loading = store.path("loading");
    let empty = store.path("empty");
    assert!(store.set(loading, false.into()));
    assert!(store.set(empty, false.into()));
    let size = [360, 340];
    let mut ui = SceneBuilder::new(source, [360, 340]).store(store).mount();
    let outline = only(
        &ui,
        Finder::Label("Virtual outline").and(Finder::Role(SemanticsRole::Tree)),
    );
    let control = ui.base.control(outline).unwrap();
    ui.with_mount(|tree, store, base, _| {
        base.set_tree_view_rows_by_key(
            tree,
            store,
            control,
            [TreeRow::new_typed(3u64, "Stale branch")],
        )
    })
    .unwrap()
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    for caption in ["Stale file", "Stale mesh", "Stale branch"] {
        required_text(&ui, caption);
    }

    let show = Finder::Label("Show Stale mesh").and(Finder::Role(SemanticsRole::Button));
    only(&ui, Finder::Label("Unlock Stale mesh"));
    assert!(
        Finder::Label("Change layer for Stale mesh")
            .find(&ui.snapshot())
            .is_empty()
    );
    let actions = ["Loading entries…", "Loading objects…", "Loading hierarchy"];
    let empty_labels = ["No entries", "No objects", "No hierarchy"];
    assert!(ui.store.set(loading, true.into()));
    assert!(ui.store.set(empty, true.into()));
    for (loading, active, absent) in [
        (true, actions, empty_labels),
        (false, empty_labels, actions),
    ] {
        if !loading {
            let loading_path = ui.store.path("loading");
            assert!(ui.store.set(loading_path, false.into()));
        }
        ui.pump(Duration::ZERO).unwrap();
        assert!(show.find(&ui.snapshot()).is_empty());
        for caption in active {
            required_text(&ui, caption);
        }
        for caption in absent
            .into_iter()
            .chain(["Stale file", "Stale mesh", "Stale branch"])
        {
            assert!(
                find_plain_text(&ui.tree, caption).is_none(),
                "unexpected {caption}"
            );
        }
        assert_layout_clean(&mut ui, size, 1.0, "studio collection feedback");
    }
    assert!(ui.store.set(empty, false.into()));
    ui.pump(Duration::ZERO).unwrap();
    ui.click(&show, true).unwrap();
    ui.pump(Duration::ZERO).unwrap();
    assert_action(&mut ui, "visibility", Some(2u64.into()));
}

#[test]
fn suspended_outliner_blocks_keyboard_row_operations_and_keeps_search_usable() {
    let source = r#"@fret(1)
import { WorkbenchOutliner } from "@fret_ui/studio"
extern readonly loading: Bool
extern readonly empty: Bool
extern selected: List<RowKey>
extern query: String
action deleted(List<RowKey>)
action selected_rows(List<RowKey>)

export component Scene() {
    WorkbenchOutliner(loading: loading, empty: empty, selection <=> selected, query <=> query,
        w: 360dp, h: 160dp) {
        on delete(keys) => emit deleted(keys)
        on select(keys) => emit selected_rows(keys)
    }
}
"#;
    for keys in [vec![], vec![2u64.into()]] {
        let mut store = DataStore::new();
        let loading = store.path("loading");
        let empty = store.path("empty");
        let selection = store.path("selected");
        let query = store.path("query");
        let selected = UiValue::List(keys.into_iter().collect());
        assert!(store.set(loading, false.into()));
        assert!(store.set(empty, false.into()));
        assert!(store.set(selection, selected.clone()));
        assert!(store.set(query, "".into()));
        let mut ui = SceneBuilder::new(source, [360, 200]).store(store).mount();
        let outline = only(&ui, Finder::Key("outline"));
        let control = ui.base.control(outline).unwrap();
        ui.with_mount(|tree, store, base, _| {
            base.set_tree_view_rows_by_key(
                tree,
                store,
                control,
                [
                    TreeRow::new_typed(1u64, "Mesh"),
                    TreeRow::new_typed(2u64, "Camera"),
                ],
            )
        })
        .unwrap()
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        for suspended in [loading, empty] {
            assert!(ui.tree.set_focus_in(ui.root(), outline));
            assert!(ui.store.set(suspended, true.into()));
            ui.pump(Duration::ZERO).unwrap();
            assert_eq!(ui.tree.focused(), Some(outline));
            assert!(find_plain_text(&ui.tree, "Mesh").is_none());
            key_down(&mut ui, KeyCode::Delete);
            key_down(&mut ui, KeyCode::Enter);
            ui.dispatch(InputEvent::KeyDown {
                stroke: KeyStroke::logical(
                    KeyCode::Character("a".into()),
                    Modifiers {
                        ctrl: true,
                        ..Modifiers::default()
                    },
                ),
                repeat: false,
            });
            for modifiers in [
                Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
            ] {
                ui.dispatch(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Arrow(NavDirection::Down), modifiers),
                    repeat: false,
                });
            }
            ui.pump(Duration::ZERO).unwrap();
            assert!(ui.take_output().actions.is_empty());
            assert_eq!(ui.store.get(selection), Some(&selected));

            let search = only(&ui, Finder::Label("Search objects"));
            ui.click(&Finder::Id(search), true).unwrap();
            assert_eq!(ui.tree.focused(), Some(search));
            key_down(&mut ui, KeyCode::End);
            let input = if suspended == loading { "m" } else { "e" };
            assert!(ui.dispatch(InputEvent::TextCommit(input.into())).consumed);
            ui.pump(Duration::ZERO).unwrap();
            let expected: UiValue = if suspended == loading { "m" } else { "me" }.into();
            let actions = ui.take_output().actions;
            assert!(actions.iter().any(|action| matches!(action,
                UiAction::SetPath { path, mode: EditMode::Absolute(value), phase: EditPhase::Commit, .. }
                if *path == query && *value == expected
            )), "expected search write {expected:?}, got {actions:?}");
            assert!(ui.store.set(query, expected));
            assert!(ui.store.set(suspended, false.into()));
            ui.pump(Duration::ZERO).unwrap();
            ui.pump(Duration::ZERO).unwrap();
            required_text(&ui, "Mesh");
        }
        assert!(ui.tree.set_focus_in(ui.root(), outline));
        key_down(&mut ui, KeyCode::Delete);
        let key = if selected.as_list().unwrap().is_empty() {
            1u64
        } else {
            2u64
        };
        assert_action(
            &mut ui,
            "deleted",
            Some(UiValue::List([key.into()].into_iter().collect())),
        );
    }
}

#[test]
fn projected_outliner_rows_support_controlled_selection_and_independent_accessories() {
    let source = r#"@fret(1)
import { WorkbenchOutliner } from "@fret_ui/studio"
extern selected: List<RowKey>
action selected_rows(List<RowKey>)
action hide(RowKey)
action lock(RowKey)
action layer(RowKey)

export component Scene() {
    WorkbenchOutliner(mode: .Inline, w: 360dp, h: 180dp, selection <=> selected, projected_items: [
        { item: { id: 17u64, label: "Mesh" } },
        { item: { id: 23u64, label: "Camera" } },
        { item: { id: 91u64, label: "Light" } },
    ]) {
        on select(keys) => emit selected_rows(keys)
        on visibility(key) => emit hide(key)
        on lock(key) => emit lock(key)
        on layer(key) => emit layer(key)
    }
}
"#;
    let mut store = DataStore::new();
    let selection = store.path("selected");
    assert!(store.set(selection, UiValue::List(Default::default())));
    let mut ui = SceneBuilder::new(source, [360, 200]).store(store).mount();
    ui.click(
        &Finder::Label("Mesh").and(Finder::Role(SemanticsRole::Option)),
        true,
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let mesh_selection = UiValue::List([17u64.into()].into_iter().collect());
    let actions = accept_write(&mut ui, selection, &mesh_selection);
    assert!(actions.iter().any(|action| matches!(action, UiAction::Trigger { action, payload: Some(keys), .. }
        if ui.store.action_interner().resolve(*action) == Some("selected_rows") && *keys == mesh_selection)), "{actions:?}");

    key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
    let list = only(&ui, Finder::Role(SemanticsRole::ListBox));
    let camera = only(
        &ui,
        Finder::Label("Camera").and(Finder::Role(SemanticsRole::Option)),
    );
    assert_eq!(
        ui.tree.semantic_node(list).unwrap().active_descendant,
        Some(camera)
    );
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::Arrow(NavDirection::Down),
            Modifiers {
                shift: true,
                ..Modifiers::default()
            },
        ),
        repeat: false,
    });
    ui.pump(Duration::ZERO).unwrap();
    let range = UiValue::List([17u64, 23, 91].into_iter().map(UiValue::from).collect());
    let actions = accept_write(&mut ui, selection, &range);
    assert!(
        actions.iter().any(
            |action| matches!(action, UiAction::Trigger { action, payload: Some(keys), .. }
        if ui.store.action_interner().resolve(*action) == Some("selected_rows") && *keys == range)
        ),
        "{actions:?}"
    );
    for (label, action) in [
        ("Hide Mesh", "hide"),
        ("Lock Mesh", "lock"),
        ("Change layer for Mesh", "layer"),
    ] {
        ui.click(&Finder::Label(label), true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert_action(&mut ui, action, Some(17u64.into()));
        assert_eq!(ui.store.get(selection), Some(&range));
    }
}

#[test]
fn standalone_outliner_row_uses_action_state_unless_explicitly_overridden() {
    let ui = SceneBuilder::new(r#"@fret(1)
import { WorkbenchOutlinerRow } from "@fret_ui/studio"

export component Scene() {
    col(w: 360dp) {
        WorkbenchOutlinerRow(item: { id: 1u64, label: "Mesh" }, actions: { visible: false, locked: true })
        WorkbenchOutlinerRow(item: { id: 2u64, label: "Camera" }, actions: { visible: false, locked: true },
            visible: true, locked: false)
    }
}
"#, [360, 120]).mount();
    for label in ["Show Mesh", "Unlock Mesh", "Hide Camera", "Lock Camera"] {
        only(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
        );
    }
}

fn save_studio_capture(image: &fret_test::golden::RgbaImage, name: &str) {
    if let Some(dir) = std::env::var_os("FRET_CAPTURE_P46_W2_PNG_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        craft_harness::save_capture(image, &std::path::Path::new(&dir).join(name));
    }
}

#[test]
fn studio_narrow_inspector_keeps_channels_copy_and_list_actions_disjoint() {
    const SOURCE: &str = r#"@fret(1)
import { WorkbenchInspector, touch } from "@fret_ui/studio"
action copied()
action added()
action removed()
action moved()
export component Scene() {
    col(w: 100vw, h: 100vh) DENSITY {
        WorkbenchInspector(filter_label: "Filter", model: { targets: [1u64], groups: [{
            id: 1u64, label: "Layout", fields: [
                { id: 1u64, label: "Offset", status: { read_only: true, can_copy: true },
                  channels: [{ id: 1u64, label: "X", axis: .X, value: 1.25 },
                             { id: 2u64, label: "Y", axis: .Y, value: 2.5 }] },
                { id: 2u64, label: "Tags", path: "tags", value: .Collection, kind: .List, count: 3 },
            ],
        }] }) {
            on copy(field, path) => emit copied()
            on collection_add(path) => emit added()
            on collection_remove(path, index) => emit removed()
            on collection_move(path, from, to) => emit moved()
        }
    }
}
"#;
    let cases = CraftMatrix::product(
        &[[200, 400]],
        &[Direction::Ltr, Direction::Rtl],
        &[1.0, 2.0],
    );
    CraftMatrix::new(&cases).layout(LayoutCheck::Clean).run(
        &[("default", false), ("touch", true)],
        |_, &touch| SOURCE.replace("DENSITY", if touch { "@theme(apply: touch)" } else { "" }),
        |&touch, case, mut ui, context| {
            let actions = [
                ("Copy Offset", "copied"),
                ("Add to Tags", "added"),
                ("Remove from Tags", "removed"),
                ("Move item up in Tags", "moved"),
                ("Move item down in Tags", "moved"),
            ];
            let mut occupied = Vec::new();
            for label in ["Offset X", "Offset Y"]
                .into_iter()
                .chain(actions.map(|(label, _)| label))
            {
                let node = only(&ui, Finder::Label(label));
                let rect = if label.starts_with("Offset ") {
                    // Include the axis handle in the channel bounds.
                    let frame = std::iter::successors(Some(node), |n| ui.tree.parent(*n))
                        .find(|n| ui.tree.key(*n) == Some("scrub-frame"))
                        .unwrap();
                    required_bounds(&ui, frame)
                } else {
                    let rect = required_bounds(&ui, node);
                    if touch {
                        assert!(
                            rect.width >= 44.0 && rect.height >= 44.0,
                            "{context} {label} {rect:?}"
                        );
                    }
                    rect
                };
                assert!(
                    rect.x >= 0.0
                        && rect.x + rect.width <= case.viewport[0] as f32
                        && rect.y >= 0.0
                        && rect.y + rect.height <= case.viewport[1] as f32,
                    "{context} {label} {rect:?}"
                );
                for (other, bounds) in &occupied {
                    assert!(
                        !rects_overlap(rect, *bounds, 0.0),
                        "{context} {label} {rect:?} overlaps {other} {bounds:?}"
                    );
                }
                occupied.push((label, rect));
            }
            ui.pump(Duration::ZERO).unwrap();
            if touch && case.text_scale == 2.0 && case.direction == Direction::Ltr {
                save_studio_capture(
                    &CpuGoldenRenderer::default().capture(&ui).unwrap().image,
                    "inspector-narrow-200dp-2x-touch.png",
                );
            }
            for (label, action) in actions {
                ui.click(&Finder::Label(label), true).unwrap();
                ui.pump(Duration::ZERO).unwrap();
                assert_action(&mut ui, action, None);
            }
        },
    );
}

const STUDIO_PALETTES: [&str; 3] = ["studio_dark", "studio_light", "studio_high_contrast"];

#[test]
fn studio_devtools_pool_row_tab_paints_two_pixel_inset_focus() {
    use fret_data::patch::{EnvironmentScope, MountOptions};
    let source = r#"@fret(1)
import { DevTools, StudioTokens, studio_dark, studio_light, studio_high_contrast } from "@fret_ui/studio"
export component Scene() {
    col(w: 100vw, h: 100vh, pad: 8dp, gap: 4dp, bg: $StudioTokens.surface.panel,
        color: $StudioTokens.text.primary, text_style: $StudioTokens.font.body) @theme(apply: PALETTE) {
        row(h: 20dp, align_y: .center) { text("Elements") }
        DevTools(display: .none)
        col(key: "pool", w: 100%, h: 24dp) {}
    }
}
"#;
    for palette in STUDIO_PALETTES {
        let mut ui = SceneBuilder::new(&source.replace("PALETTE", palette), [320, 68])
            .high_contrast(palette == "studio_high_contrast")
            .mount();
        let module = Arc::clone(ui.mounted().unwrap().module().unwrap());
        let options = MountOptions {
            environment: EnvironmentScope::Shared(ui.root()),
            ..Default::default()
        };
        let mut row = module
            .mount_row_template(
                &mut ui.tree,
                &mut ui.store,
                "@fret_ui/studio::DevToolsElementPoolRow",
                options,
            )
            .unwrap();
        let pool = keyed(&ui, "pool");
        ui.tree.append_child(pool, row.root()).unwrap();
        ui.tree
            .node_mut(row.root())
            .unwrap()
            .edit_style(|style| {
                style.width = fret_core::layout::Length::Percent(100.0);
            })
            .unwrap();
        for (name, value) in [
            ("label", UiValue::from("box #workspace")),
            ("branch", true.into()),
            ("selected", true.into()),
        ] {
            assert!(ui.store.set(row.state_path(None, name).unwrap(), value));
        }
        row.set_themes(&mut ui.tree, &mut ui.store, [palette.into()])
            .unwrap();
        row.flush(&mut ui.tree, &mut ui.store).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        let select = ui
            .tree
            .parent(required_text(&ui, "box #workspace"))
            .unwrap();
        let toggle = row.named_node("branch_toggle").unwrap();
        assert!(ui.tree.set_focus_in(ui.root(), toggle));
        ui.pump(Duration::ZERO).unwrap();
        let mut renderer = CpuGoldenRenderer::default();
        assert!(
            ui.tree
                .style(select)
                .unwrap()
                .decoration
                .is_none_or(|d| d.ring_width == 0.0)
        );
        let before = renderer.capture(&ui).unwrap().image;
        key_down(&mut ui, KeyCode::Tab);
        row.flush(&mut ui.tree, &mut ui.store).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.focused(), Some(select));
        assert!(
            ui.tree
                .pseudo_state(select)
                .contains(PseudoState::FOCUS_VISIBLE)
        );
        let rect = required_bounds(&ui, select);
        let ring = ui.tree.style(select).unwrap().decoration.unwrap();
        let expected = if palette == "studio_high_contrast" {
            3.0
        } else {
            2.0
        };
        assert_eq!((ring.ring_width, ring.ring_offset), (expected, -expected));
        let image = renderer.capture(&ui).unwrap().image;
        let x = (rect.x + rect.width * 0.8) as u32;
        for y in [rect.y as u32, (rect.y + rect.height) as u32 - 2] {
            for y in y..y + 2 {
                let contrast = contrast_ratio(
                    pixel_luminance(before.pixel(x, y).unwrap()),
                    pixel_luminance(image.pixel(x, y).unwrap()),
                );
                assert!(contrast >= 3.0, "{palette} {rect:?} ({x}, {y}) {contrast}");
            }
        }
        if palette == "studio_dark" {
            save_studio_capture(&image, "devtools-row-focus-ring.png");
        }
    }
}

#[test]
fn studio_inspector_selected_active_choice_contrasts_in_each_palette() {
    let source = r#"@fret(1)
import { WorkbenchInspector, PALETTE } from "@fret_ui/studio"
export component Scene() {
    col(w: 100vw, h: 100vh) @theme(apply: PALETTE) {
        WorkbenchInspector(model: { targets: [1u64], groups: [{
            id: 1u64, label: "Rendering", fields: [
                { id: 1u64, label: "Blend", kind: .Choice, value: .Choice(2u64), choices: [
                    { id: 1u64, label: "Normal" }, { id: 2u64, label: "Multiply" },
                    { id: 3u64, label: "Screen" }] },
            ],
        }] })
    }
}
"#;
    for palette in STUDIO_PALETTES {
        let mut ui = SceneBuilder::new(&source.replace("PALETTE", palette), [360, 224])
            .high_contrast(palette == "studio_high_contrast")
            .mount();
        ui.click(
            &Finder::Label("Blend").and(Finder::Role(SemanticsRole::ComboBox)),
            true,
        )
        .unwrap();
        ui.pump_until_settled().unwrap();
        let option = only(
            &ui,
            Finder::Label("Multiply").and(Finder::Role(SemanticsRole::Option)),
        );
        let rect = required_bounds(&ui, option);
        let point = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
        for (pressed, event) in [
            (
                false,
                InputEvent::PointerMove {
                    id: PointerId::Mouse,
                    point,
                    delta: [0.0; 2],
                },
            ),
            (
                true,
                InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    point,
                    button: fret_core::PointerButton::Primary,
                },
            ),
        ] {
            ui.dispatch(event);
            ui.pump(Duration::ZERO).unwrap();
            let state = ui.tree.pseudo_state(option);
            assert!(state.contains(PseudoState::SELECTED));
            assert_eq!(ui.tree.state_attr(option, "data-active"), Some("true"));
            assert_eq!(state.contains(PseudoState::ACTIVE), pressed);
            let image = CpuGoldenRenderer::default().capture(&ui).unwrap().image;
            // Sample the top inset stroke and the fill below it away from the label and start border.
            let x = (rect.x + rect.width * 0.75) as u32;
            let y = rect.y.round() as u32;
            let background = pixel_luminance(image.pixel(x, y + 6).unwrap());
            let indicator = pixel_luminance(image.pixel(x, y + 1).unwrap());
            let label = ui.tree.children(option)[0];
            let text = craft_harness::luminance(ui.tree.style(label).unwrap().text_color);
            let mark_ratio = contrast_ratio(indicator, background);
            let text_ratio = contrast_ratio(text, background);
            assert!(
                mark_ratio >= 3.0 && text_ratio >= 4.5,
                "{palette} pressed={pressed} mark={mark_ratio} text={text_ratio}"
            );
            if palette == "studio_dark" && !pressed {
                save_studio_capture(&image, "inspector-dark-enum-active.png");
            }
        }
    }
}

#[test]
fn studio_checked_toggle_icons_contrast_on_hover() {
    let source = r#"@fret(1)
import { DevTools, ToggleButton, PALETTE } from "@fret_ui/studio"
import { Icons } from "@fret_ui/icons"
export component Scene() {
    col(w: 100vw, h: 100vh) @theme(apply: PALETTE) {
        ToggleButton(label: "Pinned", icon: $Icons.pin, checked: true)
        DevTools(overlays: [true, false, false, false])
    }
}
"#;
    for palette in STUDIO_PALETTES {
        let mut ui = SceneBuilder::new(&source.replace("PALETTE", palette), [640, 400]).mount();
        for label in ["Pinned", "Box model"] {
            let node = only(
                &ui,
                Finder::Label(label).and(Finder::Role(SemanticsRole::Button)),
            );
            let rect = required_bounds(&ui, node);
            ui.dispatch(InputEvent::PointerMove {
                id: PointerId::Mouse,
                point: [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0],
                delta: [0.0; 2],
            });
            ui.pump_until_settled().unwrap();
            assert!(
                ui.tree
                    .pseudo_state(node)
                    .contains(PseudoState::CHECKED | PseudoState::HOVERED)
            );
            let style = ui.tree.style(node).unwrap();
            let icon = ui.tree.children(node)[0];
            let ratio = craft_harness::contrast_over(ui.tree.node_foreground(icon), style.background);
            assert!(ratio >= 3.0, "{palette} {label} {ratio}");
            if palette == "studio_high_contrast" {
                assert!(craft_harness::contrast_over(style.border_color, style.background) >= 3.);
            } else if label == "Pinned" { assert_eq!(style.border_color.a, 0.); } else { assert!(craft_harness::contrast_over(style.border_color, style.background) >= 3.); }
        }
    }
}

#[test]
fn workbench_inspector_projects_mixed_values_and_reset_capability_independently() {
    let source = r#"@fret(1)
import { WorkbenchInspector } from "@fret_ui/studio"
export component Scene() {
    WorkbenchInspector(w: 100%, h: 100%, model: { targets: [1u64, 2u64], groups: [{
        id: 1u64, label: "Selection", fields: [
            { id: 1u64, label: "Mixed only", path: "mixed", value: .Number(null), status: { mixed: true } },
            { id: 2u64, label: "Overridden", path: "override", value: .Number(2.0), status: { overridden: true } },
            { id: 3u64, label: "Mixed override", path: "partial", value: .Number(null), status: { overridden: true, mixed: true } },
            { id: 4u64, label: "No reset path", value: .Number(4.0), status: { overridden: true } },
        ],
    }] })
}
"#;
    let size = [464, 360];
    let mut ui = SceneBuilder::new(source, size).mount();
    assert_layout_clean(&mut ui, size, 1.0, "WorkbenchInspector");
    for (label, overridden, reset) in [
        ("Mixed only", false, false),
        ("Overridden", true, true),
        ("Mixed override", true, true),
        ("No reset path", true, false),
    ] {
        let parent = ui.tree.parent(required_text(&ui, label)).unwrap();
        let column = ui.tree.style(parent).unwrap();
        let marker = column.border_inline_colors[0].unwrap_or(column.border_color);
        assert_eq!(marker.a > 0.0, overridden, "{label}");
        let revert = format!("Revert {label}");
        let buttons = Finder::Label(&revert)
            .and(Finder::Role(SemanticsRole::Button))
            .find(&ui.snapshot());
        assert_eq!(buttons.len(), usize::from(reset), "{label}");
    }
    for label in ["Mixed only: Mixed values", "Mixed override: Mixed values"] {
        let status = only(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::Status)),
        );
        required_bounds(&ui, status);
    }
}

#[test]
fn color_picker_dual_stroke_is_visible_over_the_gradient_and_matching_swatch() {
    let size = [450, 500];
    let surfaces = [
        (
            r#"ColorPickerPopover(
                w: 248dp, open: true,
                picker_view: { linear: $StudioTokens.border.focus, plane_color: $StudioTokens.border.focus,
                    plane_x: 50%, plane_y: 50% },
            )"#,
            Finder::Key("color-picker-sv"),
            &[0.2, 0.8][..],
            "plane",
        ),
        (
            r#"ColorPickerPalette(w: 248dp, swatches: { saved: [{ id: 1u64, label: "Focus match",
                display: $StudioTokens.border.focus, color: $StudioTokens.border.focus }] })"#,
            Finder::Label("Focus match").and(Finder::Role(SemanticsRole::Button)),
            &[0.5][..],
            "swatch",
        ),
    ];
    let palettes = ["studio_light", "studio_dark", "studio_high_contrast"];
    let fixtures = palettes.map(|palette| (palette, palette));
    for (body, finder, sample, name) in surfaces {
        CraftMatrix::new(&[MatrixCase::new(size)]).run(
            &fixtures,
            |palette, _| {
                format!(
                    r#"@fret(1)
import {{ ColorPickerPalette, ColorPickerPopover, StudioTokens, {palette} }} from "@fret_ui/studio"
export component Scene() {{
    col(w: 100%, h: 100%, pad: 16dp, bg: $StudioTokens.surface.panel) @theme(apply: {palette}) {{
        {body}
    }}
}}
"#
                )
            },
            |&palette, _, mut ui, label| {
                let target = only(&ui, &finder);
                let stroke = ui.tree.find_by_key(target, "picker-focus-stroke").unwrap();
                assert_eq!(ui.tree.style(stroke).unwrap().opacity, 0.0);
                assert_eq!(
                    ui.tree.style(stroke).unwrap().pointer_filter,
                    PointerFilter::IgnoreTree
                );
                let rect = required_bounds(&ui, stroke);
                let mut renderer = CpuGoldenRenderer::default();
                let rest = renderer.capture(&ui).unwrap().image;
                assert!(ui.tree.set_focus_in(ui.root(), target));
                key_down(&mut ui, KeyCode::Character("q".into()));
                assert!(
                    ui.tree
                        .pseudo_state(target)
                        .contains(PseudoState::FOCUS_VISIBLE)
                );
                assert_eq!(ui.tree.style(stroke).unwrap().opacity, 1.0);
                let focused = renderer.capture(&ui).unwrap().image;
                assert_eq!(required_bounds(&ui, stroke), rect);
                for &position in sample {
                    let x = (rect.x + rect.width * position) as u32;
                    for y in [
                        rect.y.ceil() as u32,
                        (rect.y + rect.height).floor() as u32 - 5,
                    ] {
                        let mut cue: f32 = 0.0;
                        for y in y..y + 5 {
                            let after = pixel_luminance(focused.pixel(x, y).unwrap());
                            let before = pixel_luminance(rest.pixel(x, y).unwrap());
                            cue = cue.max(contrast_ratio(before, after));
                        }
                        assert!(cue >= 3.0, "{label} {name} ({x}, {y}): {cue:.2}:1");
                    }
                }
                save_fixture_capture(&focused, &format!("color-picker-{name}-{palette}.png"));
            },
        );
    }
}

#[test]
fn studio_outliner_mode_controls_the_data_source() {
    use std::fmt::Write as _;

    let cases = [
        (
            "TreeOutliner",
            r#"mode: .Virtual, items: [{ id: 1u64, label: "A" }]"#,
            true,
        ),
        ("TreeOutliner", r#"items: [{ id: 1u64, label: "A" }]"#, true),
        (
            "TreeOutliner",
            r#"mode: .Inline, items: [{ id: 1u64, label: "A" }]"#,
            false,
        ),
        ("TreeOutliner", "mode: .Inline", false),
        ("TreeOutliner", "", true),
        (
            "WorkbenchOutliner",
            r#"items: [{ id: 1u64, label: "A" }]"#,
            true,
        ),
        (
            "WorkbenchOutliner",
            r#"projected_items: [{ item: { id: 1u64, label: "A" } }]"#,
            true,
        ),
        (
            "WorkbenchOutliner",
            r#"mode: .Inline, items: [{ id: 1u64, label: "A" }]"#,
            false,
        ),
        (
            "WorkbenchOutliner",
            r#"mode: .Inline, projected_items: [{ item: { id: 1u64, label: "A" } }]"#,
            false,
        ),
        ("WorkbenchOutliner", "", true),
    ];
    let mut source = String::from(
        "@fret(1)\nimport { TreeOutliner, WorkbenchOutliner } from \"@fret_ui/studio\"\n",
    );
    for (index, (component, args, _)) in cases.iter().enumerate() {
        writeln!(
            source,
            "export component Case{index}() {{ col(w: 100%, h: 100%) {{ {component}({args}) }} }}"
        )
        .unwrap();
    }
    let module = package_fixtures::compile(&source, package_fixtures::standard_tags());
    for (index, (component, args, pooled)) in cases.iter().enumerate() {
        let entry = format!("Case{index}");
        let mut ui = FretTester::mount_compiled(
            std::sync::Arc::clone(&module),
            &entry,
            (200.0, 200.0),
            DataStore::new(),
            Default::default(),
        )
        .unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(
            ui.tree.find_by_key(ui.root(), "outline").is_some(),
            *pooled,
            "{component}({args})"
        );
        assert_eq!(
            ui.tree.find_by_key(ui.root(), "outline-inline").is_some(),
            !*pooled,
            "{component}({args})"
        );
    }
}

#[test]
fn studio_asset_item_and_outliner_item_preserve_legacy_host_record_abi() {
    use std::collections::BTreeMap;

    use fret_core::layout::Length;

    let source = r#"@fret(1)
import { AssetGrid, AssetItem, OutlinerItem, TreeOutliner } from "@fret_ui/studio"
extern readonly assets: List<AssetItem>
extern readonly rows: List<OutlinerItem>
export component Scene() {
    col(w: 100%, h: 100%, gap: 8dp) {
        AssetGrid(assets: assets, view_height: 120dp)
        TreeOutliner(mode: .Inline, items: rows, view_height: 120dp)
    }
}
"#;
    let compiled = craft_harness::compile_scene(source, "Scene");
    let bundle = compiled.bundle().expect("compiled studio bundle");
    let icon_id = (0u32..)
        .map_while(|id| bundle.asset(id).map(|asset| (id, asset)))
        .find_map(|(id, asset)| (asset.kind == 1).then_some(u64::from(id)))
        .expect("compiled studio icon asset");

    let object_asset = UiValue::from(BTreeMap::from([
        ("id".into(), UiValue::U64(1)),
        ("label".into(), UiValue::from("HeroMesh")),
        ("kind_label".into(), UiValue::from("Mesh")),
        ("icon".into(), UiValue::U64(icon_id)),
        ("disabled".into(), UiValue::Bool(false)),
    ]));
    let positional_asset = UiValue::List(
        vec![
            UiValue::U64(1),
            UiValue::from("HeroMesh"),
            UiValue::from("Mesh"),
            UiValue::U64(icon_id),
            UiValue::Bool(false),
        ]
        .into(),
    );

    let object_row = UiValue::from(BTreeMap::from([
        ("id".into(), UiValue::U64(10)),
        ("label".into(), UiValue::from("CameraRig")),
        ("glyph".into(), UiValue::Null),
        ("indent".into(), UiValue::Length(Length::Px(0.0))),
        ("branch".into(), UiValue::Bool(true)),
        ("expanded".into(), UiValue::Bool(true)),
        ("selected".into(), UiValue::Bool(false)),
        ("disabled".into(), UiValue::Bool(false)),
        ("editing".into(), UiValue::Bool(false)),
    ]));
    let positional_row = UiValue::List(
        vec![
            UiValue::U64(10),
            UiValue::from("CameraRig"),
            UiValue::Null,
            UiValue::Length(Length::Px(0.0)),
            UiValue::Bool(true),
            UiValue::Bool(true),
            UiValue::Bool(false),
            UiValue::Bool(false),
            UiValue::Bool(false),
        ]
        .into(),
    );

    for (kind, asset, row) in [
        ("object", object_asset, object_row),
        ("positional", positional_asset, positional_row),
    ] {
        let mut store = DataStore::new();
        let assets = store.path("assets");
        let rows = store.path("rows");
        assert!(store.set(assets, UiValue::List(vec![asset].into())));
        assert!(store.set(rows, UiValue::List(vec![row].into())));
        let ui = SceneBuilder::from_compiled(Arc::clone(&compiled), [360, 280])
            .store(store)
            .mount();
        required_text(&ui, "HeroMesh");
        required_text(&ui, "Mesh");
        required_text(&ui, "CameraRig");
        assert!(
            ui.tree.find_by_key(ui.root(), "outline-inline").is_some(),
            "{kind} representation should mount inline outliner rows"
        );
    }
}

#[test]
fn studio_narrow_asset_and_tree_preserve_caption_suffixes() {
    let source = r#"@fret(1)
import { AssetTile, TreeOutliner, StudioTokens, studio_dark } from "@fret_ui/studio"
export component Scene() {
    row(w: 100%, h: 100%, pad: 8dp, gap: 8dp, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        col(w: 120dp, gap: 6dp, font_size: 0.75rem) {
            AssetTile(label: "vault-lighting.scene.ron", truncate_caption: true, w: 120dp)
            AssetTile(label: "vault-lighting", caption_suffix: ".scene.ron", w: 120dp)
        }
        TreeOutliner(mode: .Virtual, w: 170dp, view_height: 128dp, items: [{ id: 7u64, label: "Ignored" }])
    }
}
"#;
    let mut ui = SceneBuilder::new(source, [314, 190]).mount();
    let control = ui.base.control(keyed(&ui, "outline")).unwrap();
    let mut parent = TreeRow::new_typed("parent", "Power supply");
    parent.expanded = true;
    let labels = ["Power cell A", "Power cell B", "Power cell C"];
    let rows = std::iter::once(parent).chain(labels.map(|label| {
        let mut row = TreeRow::new_typed(label, label);
        row.parent = Some("parent".into());
        row
    }));
    ui.with_mount(|tree, store, base, _| {
        base.set_tree_view_rows_by_key(tree, store, control, rows)
    })
    .unwrap()
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    if let Some(dir) = std::env::var_os("FRET_CAPTURE_P48_W3_PNG_DIR") {
        std::fs::create_dir_all(&dir).unwrap();
        let image = CpuGoldenRenderer::default().capture(&ui).unwrap().image;
        craft_harness::save_capture(&image, &std::path::Path::new(&dir).join("narrow.png"));
        #[cfg(feature = "registry-goldens")]
        {
            let capture = fret_test::golden::GoldenRenderer::new()
                .unwrap()
                .capture(&ui, [314, 190])
                .unwrap();
            craft_harness::save_capture(
                &capture.image,
                &std::path::Path::new(&dir).join("narrow-gpu.png"),
            );
        }
    }
    for label in labels {
        let node = ui.base.tree_view(control).unwrap().row_node(label).unwrap();
        assert_eq!(
            ui.tree.control_semantics(node).unwrap().label.as_deref(),
            Some(label)
        );
        let suffix = required_bounds(
            &ui,
            required_text(&ui, fret_base::split_label_suffix(label).1),
        );
        let row = required_bounds(&ui, node);
        assert!(
            suffix.width > 0.0 && suffix.x + suffix.width <= row.x + row.width,
            "{suffix:?} in {row:?}"
        );
    }
    let stem = required_bounds(&ui, required_text(&ui, "vault-lighting"));
    let suffix = required_bounds(&ui, required_text(&ui, ".scene.ron"));
    assert!(
        stem.x + stem.width <= suffix.x + 0.5 && suffix.x + suffix.width <= 128.5,
        "{stem:?} {suffix:?}"
    );
}

#[test]
fn studio_asset_tile_is_fixed_structure_for_virtual_row_pools() {
    use fret_data::patch::VirtualRowPool;

    let source = r#"@fret(1)
import { AssetTile } from "@fret_ui/studio"
export component PooledAssetTile() {
    state asset_key: u64 = 0u64
    state label: String = ""
    state caption_suffix: String = ""
    AssetTile(asset_key: asset_key, label: label, caption_suffix: caption_suffix, w: 120dp)
}
export component Scene() {
    host_slot(key: "slot", w: 120dp, h: 120dp)
}
"#;
    let compiled = craft_harness::compile_scene(source, "PooledAssetTile");
    let mut ui = SceneBuilder::from_compiled(Arc::clone(&compiled), [160, 160]).mount();
    let slot = keyed(&ui, "slot");
    let mut pool = VirtualRowPool::new(
        compiled,
        "PooledAssetTile",
        4,
        ["asset_key", "label", "caption_suffix"],
    );
    let values = [
        UiValue::U64(1),
        UiValue::from("vault-lighting"),
        UiValue::from(".scene.ron"),
    ];
    ui.with_mount(|tree, store, _, _| {
        pool.reconcile(tree, store, slot, [(1u64, values.as_slice())])
    })
    .unwrap()
    .expect("AssetTile must remain fixed-structure for virtual row pools");
    ui.pump(Duration::ZERO).unwrap();
    required_text(&ui, "vault-lighting");
    required_text(&ui, ".scene.ron");
}

#[test]
fn tree_outliner_enforces_pre_layout_virtual_row_capacity_for_fixed_view_height() {
    let rows: Vec<_> = (1u64..=6)
        .map(|id| TreeRow::new_typed(id, format!("Object {id}")))
        .collect();
    for (capacity, expect_ok) in [(3usize, false), (12usize, true)] {
        let mut store = DataStore::new();
        let selected = store.path("selection");
        assert!(store.set(selected, UiValue::from(Vec::<UiValue>::new())));
        let source = format!(
            r#"@fret(1)
import {{ TreeOutliner, StudioTokens, studio_dark }} from "@fret_ui/studio"
extern selection: List<RowKey>
export component Scene() {{
    col(w: 100%, h: 100%, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {{
        TreeOutliner(selection <=> selection, view_height: 144px, row_capacity: {capacity})
    }}
}}
"#
        );
        // Intentionally submit rows before the first layout pass to verify pre-layout capacity checks.
        let mut ui = FretTester::mount_with_store(
            package_fixtures::fixture(&source),
            "Scene",
            (320.0, 240.0),
            &fret_tooling::standard_tags(),
            store,
        )
        .unwrap();
        let outline = ui.tree.find_by_key(ui.root(), "outline").unwrap();
        let control = ui.base.control(outline).unwrap();
        let result = ui
            .with_mount(|tree, store, base, _| {
                base.set_tree_view_rows_by_key(tree, store, control, rows.clone())
            })
            .unwrap();
        if expect_ok {
            assert!(
                result.is_ok(),
                "row_capacity={capacity} should fit 144px viewport before first layout: {result:?}"
            );
        } else {
            assert!(
                matches!(
                    result,
                    Err(fret_base::TreeViewError::Pool(
                        fret_data::patch::VirtualRowPoolError::Capacity(_)
                    ))
                ),
                "row_capacity={capacity} must reject 6 rows in 144px viewport before first layout, got {result:?}"
            );
        }
    }
}

#[test]
fn virtual_outliner_rows_contain_double_scale_text_without_overlapping() {
    let source = r#"@fret(1)
import { TreeOutliner, StudioTokens, studio_dark } from "@fret_ui/studio"
export component Scene() {
    col(w: 320px, h: 192px, pad: 8px, bg: $StudioTokens.surface.panel) @theme(apply: studio_dark) {
        TreeOutliner(w: 304px, view_height: 144px)
    }
}
"#;
    let captions = ["Étage supérieur", "Gyroscope", "Pyramid light"];
    let viewport = [320, 192];
    let mut ui = SceneBuilder::new(source, viewport).mount();
    let outline = keyed(&ui, "outline");
    let control = ui.base.control(outline).unwrap();
    let keys = [1, 2, 3].map(RowKey::Uint);
    let rows = keys
        .iter()
        .cloned()
        .zip(captions)
        .map(|(key, label)| TreeRow::new_typed(key, label));
    ui.with_mount(|tree, store, base, _| {
        base.set_tree_view_rows_by_key(tree, store, control, rows)
    })
    .unwrap()
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    let row_bounds = |ui: &FretTester| {
        let view = ui.base.tree_view(control).unwrap();
        keys.each_ref()
            .map(|key| required_bounds(ui, view.row_node_by_key(key).unwrap()))
    };
    let normal = row_bounds(&ui);

    let environment =
        craft_harness::surface_environment(viewport.map(|size| size as f32)).with_font_scale(2.0);
    ui.set_viewport(environment.viewport);
    craft_harness::publish_environment(&mut ui, environment);
    ui.pump(Duration::ZERO).unwrap();
    capture_fixture(&mut ui, "d2-audit-virtual-outliner-2x.png");
    let bounds = row_bounds(&ui);
    let row_height = ui
        .mounted()
        .unwrap()
        .active_prop(&ui.store, outline, "row-height");
    for (i, row) in bounds.iter().enumerate() {
        assert!(row.height > normal[i].height, "{row:?} vs {:?}", normal[i]);
        if let Some(next) = bounds.get(i + 1) {
            assert!(
                (row.y + row.height - next.y).abs() <= 0.5,
                "{row:?}, {next:?}, row-height: {row_height:?}"
            );
        }
        let label = required_text(&ui, captions[i]);
        let label_bounds = required_bounds(&ui, label);
        let (tree, text) = ui.tree_and_text_cache();
        let full = text.full_text_metrics(tree, label).unwrap();
        assert_eq!(full.max_lines, Some(1));
        assert_eq!(
            full.lines, 1,
            "{}: {full:?}, {label_bounds:?} in {row:?}",
            captions[i]
        );
        assert!(
            full.size[1] > 30.0 && full.size[1] <= label_bounds.height + 0.5,
            "{full:?}, {label_bounds:?}"
        );
        assert!(
            label_bounds.y >= row.y
                && label_bounds.y + label_bounds.height <= row.y + row.height + 0.5,
            "{label_bounds:?} escapes {row:?}"
        );
    }
}

#[test]
fn studio_search_controls_forward_proposals_from_read_only_inputs() {
    for (component, view, arguments, label, event) in [
        (
            "WorkbenchOutliner",
            "",
            "query: query",
            "Search objects",
            "search",
        ),
        (
            "WorkbenchInspector",
            "",
            "query: query",
            "Filter properties",
            "filter",
        ),
        (
            "AssetPickerPopover",
            "",
            "open: true, query: query",
            "Search assets",
            "search",
        ),
        (
            "DevTools",
            "state view: RowKey? = 1u64",
            "view <=> view, element_query: query",
            "Find nodes",
            "filter_elements",
        ),
        (
            "DevTools",
            "state view: RowKey? = 3u64",
            "view <=> view, store_query: query",
            "Find store paths",
            "filter_store",
        ),
    ] {
        let source = format!(
            r#"@fret(1)
import {{ {component} }} from "@fret_ui/studio"
extern readonly query: String
action proposed(String)
export component Scene() {{
    {view}
    col(w: 100%, h: 100%, pad: 24dp) {{
        {component}({arguments}) {{
            on {event}(value) => emit proposed(value)
        }}
    }}
}}
"#
        );
        let mut store = DataStore::new();
        let query = store.path("query");
        assert!(store.set(query, "old".into()));
        let mut ui = SceneBuilder::new(&source, [640, 440]).store(store).mount();
        let editor = only(
            &ui,
            Finder::Label(label).and(Finder::Role(SemanticsRole::TextInput)),
        );
        ui.click(&Finder::Id(editor), true).unwrap();
        key_down(&mut ui, KeyCode::End);
        ui.take_output();
        assert_eq!(ui.tree.focused(), Some(editor), "{component} {label}");
        let response = ui.dispatch(InputEvent::TextCommit(" draft".into()));
        assert!(response.consumed, "{component} {label}: {response:?}");
        ui.pump(Duration::ZERO).unwrap();
        assert_action(&mut ui, "proposed", Some("old draft".into()));
        assert_eq!(
            ui.store.get(query).and_then(|value| value.as_str()),
            Some("old")
        );
    }
}

#[test]
fn studio_command_palette_emits_each_enabled_selection_once() {
    let source = r#"@fret(1)
import { CommandPalette } from "@fret_ui/studio"
action run(RowKey)
export component Scene() {
    state open: Bool = false
    CommandPalette(open <=> open, commands: [
        { id: 1u64, label: "Unavailable", disabled: true },
        { id: 2u64, label: "Publish", shortcut: "Ctrl+2" },
    ]) {
        on select(key) => emit run(key)
    }
}
"#;
    for keyboard in [true, false] {
        let mut ui = SceneBuilder::new(source, [480, 360])
            .direction(Direction::Rtl)
            .mount();
        ui.click(
            &Finder::Role(SemanticsRole::Button).and(Finder::Label("Command palette")),
            true,
        )
        .unwrap();
        ui.pump(Duration::from_millis(200)).unwrap();
        ui.take_output();
        let selected = Finder::Role(SemanticsRole::Option).and(Finder::Label("Publish"));
        if keyboard {
            let editor = only(&ui, Finder::Label("Search commands"));
            ui.click(&Finder::Id(editor), true).unwrap();
            assert_eq!(ui.tree.focused(), Some(editor));
            key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
            assert_eq!(
                ui.tree.semantic_node(editor).unwrap().active_descendant,
                Some(only(&ui, selected)),
            );
            key_down(&mut ui, KeyCode::Enter);
        } else {
            ui.click(
                &Finder::Role(SemanticsRole::Option).and(Finder::Label("Unavailable")),
                false,
            )
            .unwrap();
            ui.pump(Duration::ZERO).unwrap();
            assert!(ui.take_output().actions.is_empty());
            ui.click(&selected, true).unwrap();
            ui.pump(Duration::ZERO).unwrap();
        }
        assert_action(&mut ui, "run", Some(2u64.into()));
    }
}

#[test]
fn p49_steppers_and_link_keep_vectors_aligned_and_report_errors_once() {
    let source = r#"@fret(1)
import { InspectorSection, PropertyRow, ScrubNumber, Vec3Row, IconButton, StudioTokens, studio_dark, studio_light, studio_high_contrast, touch } from "@fret_ui/studio"
import { Icons } from "@fret_ui/icons"
action reset_transform()
action tools()
action linked_axes()
export component Scene() {
    state locked: Bool = true
    col(w: 100vw, h: 100vh, pad: 6dp, bg: $StudioTokens.surface.panel) @theme(apply: PALETTE) {
        InspectorSection(w: 100%, label: "Transform", icon: "transform", can_reset: true) DENSITY {
            on reset => emit reset_transform()
            fill actions {
                IconButton(label: "Options", icon: $Icons.more_horizontal) { on activate => emit tools() }
            }
            fill {
                PropertyRow(label: "Weight", overridden: true) {
                    fill override_marker { frame(key: "override", size: 6dp, radius: 3dp, bg: $StudioTokens.override.bar) }
                    fill control {
                        ScrubNumber(value: 1.25, accessible_name: "Weight", show_steppers: true, step: 0.25, error: "Exceeds budget")
                    }
                }
                Vec3Row(label: "Position", show_steppers: true)
                Vec3Row(label: "Scale", show_steppers: true, show_link: true, linked <=> locked, error: "Scale must be positive") {
                    on toggle_link => emit linked_axes()
                }
            }
        }
    }
}"#;
    for (width, height, palette, density, name) in [
        (295, 408, "studio_dark", "", "inspector-295"),
        (1280, 182, "studio_light", "", "inspector-wide"),
        (
            495,
            360,
            "studio_high_contrast",
            "@theme(apply: touch)",
            "inspector-touch",
        ),
    ] {
        let scene = source
            .replace("PALETTE", palette)
            .replace("DENSITY", density);
        let mut store = DataStore::new();
        store
            .publish_icon_svg(
                "transform",
                include_bytes!("../../assets/fret-ui-icons/assets/icons/move_tool.svg"),
            )
            .unwrap();
        let mut ui = SceneBuilder::new(&scene, [width, height])
            .store(store)
            .mount();
        capture_fixture(&mut ui, &format!("{name}.png"));
        let spin = |label| {
            only(
                &ui,
                Finder::Label(label).and(Finder::Role(SemanticsRole::SpinButton)),
            )
        };
        let error = required_text(&ui, "Scale must be positive");
        let weight = spin("Weight");
        assert_eq!(
            ui.tree.semantic_error_message_target(weight),
            Some(required_text(&ui, "Exceeds budget"))
        );
        let mut first = None;
        for (label, position_label) in [
            ("Scale X", "Position X"),
            ("Scale Y", "Position Y"),
            ("Scale Z", "Position Z"),
        ] {
            let input = spin(label);
            let position = spin(position_label);
            let bounds = required_bounds(&ui, input);
            let reference = required_bounds(&ui, position);
            assert_eq!((bounds.x, bounds.width), (reference.x, reference.width));
            assert!(bounds.width >= 38., "{name} {label}: {bounds:?}");
            if width != 295 {
                assert_eq!(*first.get_or_insert(bounds.y), bounds.y);
            }
            assert!(
                ui.tree
                    .semantic_flags(input)
                    .contains(SemanticsFlags::INVALID)
            );
            assert_eq!(ui.tree.semantic_error_message_target(input), Some(error));
            assert!(
                !ui.tree
                    .semantic_flags(position)
                    .contains(SemanticsFlags::INVALID)
            );
            let [up, down] = ["Increase", "Decrease"].map(|verb| {
                required_bounds(&ui, only(&ui, Finder::Label(&format!("{verb} {label}"))))
            });
            assert!(up.x >= bounds.x + bounds.width && up.y + up.height <= down.y);
            assert!(down.x + down.width <= width as f32);
        }
        let link = only(&ui, Finder::Label("Link Scale axes"));
        assert!(ui.tree.pseudo_state(link).contains(PseudoState::CHECKED));
        assert!(required_bounds(&ui, keyed(&ui, "override")).width > 0.);
        for (button, action) in [
            ("Reset Transform", "reset_transform"),
            ("Options", "tools"),
            ("Link Scale axes", "linked_axes"),
        ] {
            ui.click(&Finder::Label(button), true).unwrap();
            ui.pump(Duration::ZERO).unwrap();
            assert_action(&mut ui, action, None);
        }
        assert!(!ui.tree.pseudo_state(link).contains(PseudoState::CHECKED));
    }
}

#[test]
fn p49_numeric_step_dispatch_respects_boundaries_and_read_only() {
    let source = r#"@fret(1)
import { ScrubNumber, Vec2Row, Vec4Row } from "@fret_ui/studio"
extern amount: Number?
export component Scene() {
    col(w: 100%, h: 100%) {
        ScrubNumber(value <=> amount, show_steppers: true, min: 0.0, max: 1.0, step: 0.25, invalid: true)
        Vec2Row(show_steppers: true, read_only: true, error: "Offset error")
        Vec4Row(show_steppers: true, disabled: true, invalid: true)
    }
}"#;
    let mut store = DataStore::new();
    let amount = store.path("amount");
    assert!(store.set(amount, 0.75.into()));
    let mut ui = SceneBuilder::new(source, [620, 320]).store(store).mount();
    for label in ["Increase Offset X", "Decrease Rotation W"] {
        let node = only(&ui, Finder::Label(label));
        assert!(
            ui.tree
                .semantic_flags(node)
                .contains(SemanticsFlags::DISABLED)
        );
    }
    ui.click(&Finder::Label("Increase Value"), true).unwrap();
    accept_write(&mut ui, amount, &1.0.into());
    ui.pump(Duration::ZERO).unwrap();
    assert!(
        ui.tree
            .semantic_flags(only(&ui, Finder::Label("Increase Value")))
            .contains(SemanticsFlags::DISABLED)
    );
    ui.click(&Finder::Label("Decrease Value"), true).unwrap();
    accept_write(&mut ui, amount, &0.75.into());
    key_down(&mut ui, KeyCode::Arrow(NavDirection::Up));
    accept_write(&mut ui, amount, &1.0.into());
}

#[test]
fn p49_outliner_guides_and_insertion_zones_match_inline_and_recycled_rows() {
    use fret_core::PointerButton;
    let source = r#"@fret(1)
import { TreeOutliner, StudioTokens } from "@fret_ui/studio"
extern zone: String
export component Scene() {
    col(w: 100vw, h: 100vh, bg: $StudioTokens.surface.panel) {
        TreeOutliner(w: 100%, mode: MODE, view_height: 200dp, drag_kind: 7, drop_target: 4u64, drop_zone: zone, items: [
            {id: 1u64, label: "Light"},
            {id: 2u64, label: "Scene", branch: true, expanded: true},
            {id: 3u64, label: "Group", branch: true, expanded: true, indent: 16dp},
            {id: 4u64, label: "Mesh", indent: 32dp},
            {id: 5u64, label: "Lens", indent: 16dp},
        ])
    }
}"#;
    for (direction, scale, suffix) in [
        (Direction::Ltr, 1.0, "ltr"),
        (Direction::Rtl, 2.0, "rtl-2x"),
    ] {
        for mode in ["Inline", "Virtual"] {
            let mut store = DataStore::new();
            let zone = store.path("zone");
            assert!(store.set(zone, "".into()));
            let mut ui =
                SceneBuilder::new(&source.replace("MODE", &format!(".{mode}")), [340, 252])
                    .direction(direction)
                    .font_scale(scale)
                    .store(store)
                    .mount();
            let pooled = mode == "Virtual";
            let target = if pooled {
                let control = ui.base.control(keyed(&ui, "outline")).unwrap();
                let mut rows = Vec::new();
                for (key, label, parent) in [
                    ("light", "Light", None),
                    ("scene", "Scene", None),
                    ("group", "Group", Some("scene")),
                    ("mesh", "Mesh", Some("group")),
                    ("lens", "Lens", Some("scene")),
                ] {
                    let mut row = TreeRow::new(key, label);
                    row.parent = parent.map(Into::into);
                    row.expanded = true;
                    rows.push(row);
                }
                ui.with_mount(|tree, store, base, _| {
                    base.set_tree_view_rows(tree, store, control, rows)
                })
                .unwrap()
                .unwrap();
                ui.pump(Duration::ZERO).unwrap();
                let view = ui.base.tree_view(control).unwrap();
                let origin = required_bounds(&ui, view.row_node("light").unwrap());
                let mesh = view.row_node("mesh").unwrap();
                assert_eq!(
                    view.row_mount(&"mesh".into())
                        .unwrap()
                        .host_slot("indent-guides"),
                    ui.tree.find_by_key(mesh, "indent-guides")
                );
                ui.dispatch(InputEvent::PointerDown {
                    id: PointerId::Mouse,
                    button: PointerButton::Primary,
                    point: [170., origin.y + origin.height / 2.],
                });
                mesh
            } else {
                only(
                    &ui,
                    Finder::Label("Mesh").and(Finder::Role(SemanticsRole::Option)),
                )
            };
            let guide = ui.tree.find_by_key(target, "indent-guides").unwrap();
            let indent = required_bounds(&ui, guide);
            let row = required_bounds(&ui, target);
            assert_eq!(indent.width, 32.);
            assert_eq!(indent.height, row.height);
            assert_eq!(indent.x > 170., direction == Direction::Rtl);
            let guides = ui.tree.find_by_key(target, "guide-strokes").unwrap();
            assert_eq!(ui.tree.style(guides).unwrap().opacity, 1.0);
            let strokes: Vec<_> = ui
                .tree
                .children(guides)
                .iter()
                .filter_map(|&column| ui.tree.visual_bounds(column))
                .filter(|stroke| stroke.width > 0.)
                .collect();
            assert_eq!(strokes.len(), 2);
            for (stroke, fraction) in strokes.iter().zip([1., 0.5]) {
                assert_eq!((stroke.width, stroke.height), (1., row.height * fraction));
                assert!(stroke.x >= indent.x && stroke.x + stroke.width <= indent.x + indent.width);
            }
            assert_eq!(strokes[0].x > strokes[1].x, direction == Direction::Rtl);
            for (name, fraction, offset) in [
                ("before", 0.1, 1.),
                ("inside", 0.5, 0.),
                ("after", 0.9, -1.),
            ] {
                if pooled {
                    ui.dispatch(InputEvent::PointerMove {
                        id: PointerId::Mouse,
                        point: [326., row.y + row.height * fraction],
                        delta: [0., 20.],
                    });
                } else {
                    assert!(ui.store.set(zone, name.into()));
                }
                ui.pump(Duration::ZERO).unwrap();
                assert_eq!(required_bounds(&ui, target), row);
                if pooled {
                    assert_eq!(ui.tree.state_attr(target, "data-drop-zone"), Some(name));
                }
                let decoration = ui.tree.style(target).unwrap().decoration.unwrap();
                assert!(
                    decoration.shadows.iter().any(|shadow| shadow.inset
                        && shadow.offset[1] == offset
                        && (offset != 0. || shadow.spread == 2.)),
                    "{mode} {name} {suffix} {:?}",
                    decoration.shadows
                );
                capture_fixture(&mut ui, &format!("outliner-{mode}-{suffix}-{name}.png"));
            }
        }
    }
}

#[test]
fn p49_conflict_keeps_authored_error() {
    let source = r#"@fret(1)
import { ScrubNumber } from "@fret_ui/studio"
extern amount: Number?
export component Scene() {
    ScrubNumber(value <=> amount, show_steppers: true, error: "External error", step: 1.0)
}"#;
    let mut store = DataStore::new();
    let path = store.path("amount");
    assert!(store.set(path, 2.0.into()));
    let mut ui = SceneBuilder::new(source, [320, 120]).store(store).mount();
    ui.click(&Finder::Label("Increase Value"), true).unwrap();
    let output = ui.take_output();
    let action = output
        .actions
        .iter()
        .find(|a| {
            matches!(
                a,
                UiAction::SetPath {
                    phase: EditPhase::Commit,
                    ..
                }
            )
        })
        .unwrap();
    assert!(ui.acknowledge_base_write(
        action,
        WriteOutcome::Conflict {
            current: 4.0.into(),
            revision: 10
        }
    ));
    ui.pump(Duration::ZERO).unwrap();
    let editor = only(&ui, Finder::Role(SemanticsRole::SpinButton));
    assert_eq!(
        ui.tree.semantic_error_message_target(editor),
        Some(required_text(&ui, "External error"))
    );
}

#[test]
fn p49_narrow_touch_vector_editors_keep_numeric_space() {
    let source = r#"@fret(1)
import "@fret_ui/studio"
export component Scene() {
    col(w: 100vw,h: 100vh) {
        PropertyGroup(label: "Transform", label_ratio: 0.25, w: 100%) {
            Vec2Row(label: "Offset", show_steppers: true)
            Vec3Row(label: "Position", show_steppers: true)
            Vec4Row(label: "Rotation", show_steppers: true)
        }
        PropertyGroup(label: "Camera", label_ratio: 0.64, w: 100%) @theme(apply: touch) {
            PropertyRow(label: "Exposure", overridden: true, can_reset: true, can_keyframe: true) {
                fill control { button(w: 1fr,h: 44dp,key: "editor") }
            }
        }
    }
}"#;
    let mut ui = SceneBuilder::new(source, [295, 1400])
        .font_scale(2.)
        .pointer_coarse()
        .mount();
    for (name, axes) in [("Offset", "XY"), ("Position", "XYZ"), ("Rotation", "XYZW")] {
        for axis in axes.chars() {
            let input = only(&ui, Finder::Label(&format!("{name} {axis}")));
            let bounds = required_bounds(&ui, input);
            assert!(
                bounds.width >= 72. && bounds.x + bounds.width <= 295.,
                "{name} {axis} {bounds:?}"
            );
            assert_eq!(
                required_bounds(
                    &ui,
                    only(&ui, Finder::Label(&format!("Increase {name} {axis}")))
                )
                .width,
                44.
            );
        }
    }
    assert!(required_bounds(&ui, keyed(&ui, "editor")).width >= 72.);
    capture_fixture(&mut ui, "p49-coarse.png");
}

mod registry_authoring {
    use fret_syntax::{BuiltinDirective, SyntaxNode, ast::{self, AstNode}};

    fn english(expr: ast::Expr) -> bool {
        // Units, color-space notation, quaternion notation and keyboard chords are invariant.
        let has_word = |text: &str| {
            let text = text.trim_matches('"').trim();
            !matches!(text, "x" | "ms" | "HDR" | "Hex · SDR" | "Hex" | "Quat" | "Alt+↑ / ↓")
                && text.chars().any(|ch| ch.is_ascii_alphabetic())
        };
        match expr {
            ast::Expr::Literal(value) => value.value().is_some_and(|token| {
                token.text().starts_with('"') && has_word(token.text())
            }),
            ast::Expr::Format(value) => value.parts().any(|part| {
                matches!(part, ast::FmtPart::Text(text) if has_word(text.text()))
            }),
            ast::Expr::Group(_) | ast::Expr::Ternary(_) => {
                expr.syntax().children().filter_map(ast::Expr::cast).any(english)
            }
            _ => false,
        }
    }

    fn is_copy(key: &str) -> bool {
        matches!(key, "label" | "title" | "subtitle" | "placeholder") || key.ends_with("_title") || key.ends_with("_label")
    }

    fn copy_literal(syntax: &SyntaxNode) -> bool {
        if let Some(param) = ast::Param::cast(syntax.clone()) {
            return param.name().is_some_and(|name| is_copy(name.syntax().text().trim()))
                && param.default_value().is_some_and(english);
        }
        if let Some(field) = ast::Field::cast(syntax.clone()) {
            return field.key().is_some_and(|key| is_copy(key.syntax().text().trim()))
                && field.default_value().is_some_and(english);
        }
        let Some(node) = ast::Node::cast(syntax.clone()) else { return false };
        let text = node.name().is_some_and(|name| name.syntax().text().trim() == "text");
        node.actuals().is_some_and(|args| args.arguments().enumerate().any(|(index, arg)| {
            let copy = arg.key().map_or(text && index == 0, |key| is_copy(key.syntax().text().trim()));
            copy && arg.expression().is_some_and(english)
        }))
    }

    fn audit(source: &str) -> Vec<String> {
        let parsed = fret_syntax::parse(source);
        assert!(parsed.is_ok(), "{:?}", parsed.diagnostics());
        let mut findings = Vec::new();
        for syntax in parsed.root().descendants() {
            let component = syntax.ancestors().find_map(ast::Component::cast);
            let name = component.as_ref().and_then(ast::Component::name)
                .map(|name| name.syntax().text().trim().to_owned()).unwrap_or_default();
            if copy_literal(&syntax) {
                findings.push(format!("{name} localize {}", syntax.text().trim()));
            }
            if let Some(loop_node) = ast::ForNode::cast(syntax.clone())
                && !loop_node.directives().any(|d| d.builtin() == Some(BuiltinDirective::Bounded))
                && let Some(iterable) = loop_node.source().and_then(|s| s.iterable())
                && (name == "ChoiceRows"
                    || syntax.ancestors().filter_map(ast::Node::cast).any(|node| {
                        node.name().is_some_and(|tag| {
                            matches!(
                                tag.syntax().text().trim(),
                                "scroll_view" | "ComboboxList" | "ScrollableTabsList"
                            )
                        })
                    }))
            {
                findings.push(format!("{name} eager {}", iterable.syntax().text().trim()));
            }
            if let Some(event) = ast::On::cast(syntax.clone()).and_then(|on| on.event())
                && matches!(event.syntax().text().trim(), "click" | "press")
                && let Some(node) = syntax.ancestors().find_map(ast::Node::cast)
                && let Some(tag) = node.name()
                && matches!(tag.syntax().text().trim(), "row" | "col" | "frame" | "flow" | "stack" | "grid" | "text" | "button")
                && !node.parts().any(|part| {
                    part.name().is_some_and(|key| {
                        matches!(
                            key.syntax().text().trim(),
                            "option"
                                | "item"
                                | "row"
                                | "trigger"
                                | "close"
                                | "safe_action"
                                | "authored_close"
                        )
                    })
                })
                && !component.and_then(|c| c.wraps()).and_then(|wraps| wraps.controller())
                    .is_some_and(|controller| controller.segments().next().is_some_and(|s| s.text() == "headless"))
            {
                let action = syntax.descendants().filter_map(ast::EmitOp::cast)
                    .filter_map(|op| op.action()).map(|a| a.syntax().text().trim().to_owned())
                    .collect::<Vec<_>>().join(",");
                findings.push(format!("{name} raw {} {} {action}", tag.syntax().text().trim(), event.syntax().text().trim()));
            }
        }
        findings
    }

    #[test]
    fn independent_violations_survive_a_neighboring_virtual_loop() {
        let findings = audit(r#"@fret(1)
component Bad(title: String = "Settings") {
    scroll_view(h: 160dp) {
        for item in @virtual(window, extent: 2rem, capacity: 12) { text(item.label) }
        for item in rows key item.id { text("Item") }
        text(f"{count:.0} selected")
        row() { on click => emit open() }
    }
}
"#);
        assert_eq!(findings.len(), 5, "{findings:?}");
    }

    #[test]
    fn eager_loops_inside_scroll_wrapper_slots_are_audited() {
        let findings = audit(r#"@fret(1)
component BadWrappers() {
    ComboboxList() {
        for item in rows key item.id { text(item.label) }
    }
    ScrollableTabsList() {
        for tab in tabs key tab.id { text(tab.label) }
    }
}
"#);
        assert_eq!(
            findings,
            vec![
                "BadWrappers eager rows".to_owned(),
                "BadWrappers eager tabs".to_owned(),
            ]
        );
    }

    #[test]
    fn official_components_keep_their_headless_and_window_contracts() {
        // Pin individual inline fallbacks and native actions. A second use of the same
        // source or action must be reviewed independently, even beside a virtual loop.
        let mut existing = vec![
            // Shell navigation items retain their mounted focus owners when switching to the rail.
            "app AppSidebar eager items",
            "app Autocomplete eager options",
            "app Autocomplete eager section.items",
            "app Combobox eager section.items",
            "app Combobox raw button click self::retry",
            "app ChoiceRows eager groups",
            "app ChoiceRows eager items",
            "app CommandPalette eager [0, 1, 2, 3, 4, 5]",
            "app CommandPalette eager active_adapters",
            "app CommandPalette eager matches ?? rows",
            "app CommandPalette eager section.items",
            "app CommandPalette eager sections",
            "app DataTable raw button click self::sort",
            "app FileDropzone raw button click self::browse",
            "app ScrollableTabsList eager items",
            "app TagEditor eager items",
            "app TimeSlotList eager slots",
            "studio ColumnPicker eager options",
            "studio ContextMenu eager items",
            "studio ContextMenu eager plugin_menus",
            "studio DataTable eager [virtual_height]",
            "studio DataTable eager inline_rows",
            "studio DevTools eager elements",
            "studio DevTools eager store_paths",
            "studio DockTabBar eager tabs",
            "studio DopesheetEditor eager tracks",
            "studio InlinePickerResults eager windows",
            "studio InspectorChoiceField eager choices",
            "studio LogConsole eager entries",
            "studio MenuFlyout eager items",
            "studio MenuFlyout eager options",
            "studio MenuFlyout eager plugin_menus",
            "studio MenuFlyout eager plugin_menus",
            "studio OutlinerPoolActionButton raw button click self::activate",
            "studio PickerButton raw button click self::activate",
            "studio ProfilerFlameGraph eager view.bars",
            "studio ProfilerFlameGraph raw button click self::select",
            "studio StudioCommandResults eager active_adapters",
            "studio SwatchButton raw button click self::choose",
            "studio TimelineEditor raw stack click self::range_change",
            "studio TimelineRuler raw stack click self::seek",
            "studio ToolOverflow eager tools",
            "studio TreeOutliner eager items ?? []",
            "studio WorkbenchInspector eager group.fields",
            "studio WorkbenchInspector eager model.groups",
        ];
        let mut findings = Vec::new();
        for family in ["app", "studio"] {
            let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join(format!("../../registries/fret-ui-{family}/src/components"));
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.extension().is_some_and(|ext| ext == "fret") {
                    let source = std::fs::read_to_string(&path).unwrap();
                    for issue in audit(&source) {
                        let finding = format!("{family} {issue}");
                        if let Some(index) = existing.iter().position(|item| *item == finding) {
                            existing.swap_remove(index);
                        } else {
                            findings.push(format!("{} {issue}", path.display()));
                        }
                    }
                }
            }
        }
        assert!(findings.is_empty(), "{findings:#?}");
        assert!(existing.is_empty(), "Retire resolved sites: {existing:#?}");
    }
}

#[test]
fn studio_breadcrumb_skips_disabled_links_and_activates_once_per_key() {
    let source = r#"@fret(1)
import { Breadcrumb } from "@fret_ui/studio"
action visit(RowKey) = "studio.visit"
export component Scene() {
    Breadcrumb(
        items: [
            { id: 11u64, label: "Root" },
            { id: 22u64, label: "Locked" },
            { id: 33u64, label: "Objects" },
            { id: 44u64, label: "Mesh" },
        ],
        links: LINKS,
        disabled_segments: [false, true],
    ) {
        on select(id) => emit visit(id)
    }
}
"#;
    for direction in [Direction::Ltr, Direction::Rtl] {
        for (links, role) in [
            ("true", SemanticsRole::Link),
            ("false", SemanticsRole::Button),
        ] {
            let mut ui = SceneBuilder::new(&source.replace("LINKS", links), [520, 80])
                .direction(direction)
                .mount();
            let icons: Vec<_> = craft_harness::paint_commands(&ui)
                .filter_map(|(cmd, transform)| {
                    matches!(
                        cmd,
                        DrawCmd::GlyphRun {
                            source: GlyphRunSource::Icon { .. },
                            ..
                        }
                    )
                    .then_some(transform.to_cols_array()[0])
                })
                .collect();
            assert_eq!(icons.len(), 3);
            assert!(
                icons
                    .iter()
                    .all(|scale| (*scale < 0.0) == (direction == Direction::Rtl))
            );
            let first_key = if role == SemanticsRole::Link {
                KeyCode::Enter
            } else {
                KeyCode::Space
            };
            for (label, code, id) in [
                ("Root", first_key, 11u64),
                ("Objects", KeyCode::Enter, 33u64),
            ] {
                let link = only(&ui, Finder::Role(role).and(Finder::Label(label)));
                key_down(&mut ui, KeyCode::Tab);
                assert_eq!(ui.tree.focused(), Some(link));
                assert!(
                    ui.tree
                        .pseudo_state(link)
                        .contains(PseudoState::FOCUS_VISIBLE)
                );
                key_down(&mut ui, code.clone());
                ui.dispatch(InputEvent::KeyUp {
                    stroke: KeyStroke::logical(code, Modifiers::default()),
                });
                ui.pump(Duration::ZERO).unwrap();
                assert_action(&mut ui, "studio.visit", Some(id.into()));
            }
        }
    }
}

#[test]
fn disabled_menu_captions_grow_with_localized_reasons() {
    let source = r#"@fret(1)
import "@fret_ui/studio"
export component Scene() {
    col(w: 100%, h: 100%, bg: $StudioTokens.surface.panel, pad: 8dp, gap: 12dp) {
        MenuBar(menus: [{ id: 1u64, label: "Freigabe", disabled: true }],
            presentations: [{ disabled_reason: "Zum Freigeben benötigen Sie eine Schreibberechtigung." }])
        ContextMenu(open: true, label: "Actions",
            items: [{ id: 2u64, label: "Partager", disabled: true }],
            presentations: [{ disabled_reason: "Vous devez enregistrer le projet avant de pouvoir le partager." }])
    }
}
"#;
    for scale in [1.0, 2.0] {
        let mut ui = SceneBuilder::new(source, [900, 500])
            .font_scale(scale)
            .reduced_motion(true)
            .screen_overlay(true)
            .mount();
        ui.pump_until_settled().unwrap();
        capture_fixture(&mut ui, if scale == 2.0 { "context-disabled-reason-2x.png" } else { "context-disabled-reason-1x.png" });
        for (label, reason) in [
            ("Freigabe", "Zum Freigeben benötigen Sie eine Schreibberechtigung."),
            ("Partager", "Vous devez enregistrer le projet avant de pouvoir le partager."),
        ] {
            let title = required_text(&ui, label);
            let caption = required_bounds(&ui, title);
            let explanation = required_bounds(&ui, required_text(&ui, reason));
            assert!(explanation.y >= caption.y + caption.height + 1.5, "{label}: {caption:?} {explanation:?}");
            let mut owner = title;
            for _ in 0..3 {
                owner = ui.tree.parent(owner).unwrap();
            }
            let bounds = required_bounds(&ui, owner);
            assert!(explanation.y + explanation.height <= bounds.y + bounds.height + 0.5,
                "{label}: {bounds:?} {explanation:?}");
            assert!(explanation.width <= bounds.width + 0.5);
        }
    }
}

#[test]
fn disabled_list_rows_follow_the_host_contrast_preference() {
    for theme in ["light", "dark"] {
        let source = format!(r#"@fret(1)
import {{ ListRow, {theme} }} from "@fret_ui/app"
export component Scene() {{
    col(w: 360dp) @theme(apply: {theme}) {{
        ListRow(title: "Unavailable", disabled: true)
        ListRow(key: "option", title: "Unavailable option", item_key: 1u64, disabled: true)
    }}
}}
"#);
        let ui = SceneBuilder::new(&source, [360, 160]).high_contrast(true).mount();
        let button = only(&ui, Finder::Role(SemanticsRole::Button).and(Finder::Label("Unavailable")));
        for node in [button, keyed(&ui, "option")] {
            let style = ui.tree.style(node).unwrap();
            assert_eq!(style.decoration.unwrap().border_style, fret_render::BorderStyle::Dashed);
            assert_eq!(style.border_color.a, 1.0);
        }
    }
}

#[test]
fn studio_graphite_edges_are_opaque_and_separated_from_their_surfaces() {
    let tokens = [
        ("surface.viewport", "#0E0E10"),
        ("surface.frame", "#141416"),
        ("surface.panel", "#18181B"),
        ("surface.raised", "#1E1E22"),
        ("surface.input", "#1E1E22"),
        ("surface.section", "#27272A"),
        ("surface.control", "#27272A"),
        ("surface.hover", "#2E2E32"),
        ("surface.pressed", "#38383D"),
        ("border.hairline", "#27272A"),
        ("border.subtle", "#2F2F34"),
        ("border.separator", "#323238"),
        ("border.control", "#3F3F46"),
        ("border.strong", "#86868E"),
        ("text.primary", "#FAFAFA"),
    ];
    let mut probes = String::new();
    for (key, _) in tokens {
        probes.push_str(&format!(
            "frame(key: \"{key}\", size: 1dp, bg: $StudioTokens.{key})\n"
        ));
    }
    for palette in STUDIO_PALETTES {
        let source = format!(
            r#"@fret(1)
import {{ StudioTokens, {palette} }} from "@fret_ui/studio"
export component Scene() {{
    col(w: 100%, h: 100%) @theme(apply: {palette}) {{
        {probes}
    }}
}}"#
        );
        let ui = SceneBuilder::new(&source, [64, 64]).mount();
        let color = |key: &str| ui.tree.style(keyed(&ui, key)).unwrap().background;
        for (key, expected) in tokens {
            assert_eq!(color(key).a, 1.0, "{palette} {key}");
            if palette == "studio_dark" {
                assert_eq!(
                    color(key),
                    fret_render::Color::from_hex(expected).unwrap(),
                    "{key}"
                );
            }
        }
        let hc = palette == "studio_high_contrast";
        for (edge, surface) in [
            ("hairline", "frame"),
            ("subtle", "panel"),
            ("separator", "panel"),
            ("control", "input"),
            ("strong", "control"),
        ] {
            let ratio = craft_harness::color_contrast(
                color(&format!("border.{edge}")),
                color(&format!("surface.{surface}")),
            );
            assert!(
                ratio >= if hc { 3. } else { 1.12 },
                "{palette} {edge} {ratio}"
            );
        }
        assert!(
            craft_harness::color_contrast(color("text.primary"), color("surface.pressed")) >= 7.
        );
    }
}

#[test]
fn studio_command_and_range_paint_distinguish_contrast_modes() {
    let source = r#"@fret(1)
import { CommandPalette, ScrubNumber, StudioTokens, PALETTE } from "@fret_ui/studio"
export component Scene() {
    state open: Bool = false
    col(w: 100%, h: 100%, pad: 12dp, gap: 4dp, bg: $StudioTokens.surface.panel) @theme(apply: PALETTE) {
        ScrubNumber(label: "EV", value: 0.5, min: 0.0, max: 1.0)
        CommandPalette(open <=> open, commands: [{ id: 1u64, label: "Reframe", shortcut: "Ctrl+F" }, { id: 2u64, label: "Reset", shortcut: "" }])
        frame(key: "hover", size: 1dp, bg: $StudioTokens.surface.hover)
        frame(key: "strong", size: 1dp, bg: $StudioTokens.border.strong)
    }
}"#;
    for palette in STUDIO_PALETTES {
        let hc = palette == "studio_high_contrast";
        let mut ui = SceneBuilder::new(&source.replace("PALETTE", palette), [520, 360]).mount();
        let fill = package_fixtures::part(&ui, "fill");
        let (&edge, body) = ui.tree.children(fill).split_last().unwrap();
        let bar = required_bounds(&ui, edge);
        let track = required_bounds(&ui, ui.tree.parent(fill).unwrap());
        assert_eq!(bar.height, 2.);
        assert_eq!(bar.y + bar.height, track.y + track.height);
        assert_eq!(body.len(), 1);
        let tint = ui.tree.style(body[0]).unwrap();
        if hc {
            assert_eq!(tint.opacity, 0.);
            assert_eq!(tint.background.a, 0.);
        } else {
            assert!(tint.opacity > 0. && tint.opacity < 0.1);
            assert_eq!(required_bounds(&ui, body[0]).height, track.height);
        }
        assert!((bar.width - track.width / 2.).abs() <= 1.0);
        let input = only(&ui, Finder::Role(SemanticsRole::SpinButton));
        assert!(ui.tree.set_focus_in(ui.root(), input));
        ui.pump(Duration::ZERO).unwrap();
        let focused_bar = required_bounds(&ui, edge);
        assert_eq!(
            focused_bar.y + focused_bar.height,
            track.y + track.height - if hc { 3. } else { 2. }
        );
        capture_fixture(&mut ui, &format!("scrub-focused-{palette}.png"));
        ui.click(
            &Finder::Label("Command palette").and(Finder::Role(SemanticsRole::Button)),
            true,
        )
        .unwrap();
        ui.pump_until_settled().unwrap();
        let option = only(
            &ui,
            Finder::Label("Reframe").and(Finder::Role(SemanticsRole::Option)),
        );
        let style = ui.tree.style(option).unwrap();
        assert_eq!(
            style.background,
            ui.tree.style(keyed(&ui, "hover")).unwrap().background
        );
        assert!(
            !style
                .decoration
                .is_some_and(|d| d.shadows.iter().any(|s| s.inset && s.spread > 0.))
        );
        if !hc {
            let mut host_hc = SceneBuilder::new(&source.replace("PALETTE", palette), [520, 360])
                .high_contrast(true)
                .mount();
            let hc_fill = package_fixtures::part(&host_hc, "fill");
            let (&hc_edge, hc_body) = host_hc.tree.children(hc_fill).split_last().unwrap();
            assert_eq!(hc_body.len(), 1);
            let hc_tint_node = hc_body[0];
            assert_eq!(required_bounds(&host_hc, hc_edge).height, 2.);
            let hc_tint = host_hc.tree.style(hc_tint_node).unwrap();
            assert_eq!(hc_tint.opacity, 0.);
            assert_eq!(hc_tint.background.a, 0.);
            let normal_env = craft_harness::surface_environment([520., 360.])
                .with(|env| env.high_contrast = false);
            host_hc.set_environment(normal_env);
            host_hc.pump(Duration::ZERO).unwrap();
            let restored = host_hc.tree.style(hc_tint_node).unwrap();
            assert!(restored.opacity > 0. && restored.opacity < 0.1);
            assert!(restored.background.a > 0.);
        }
        if hc {
            assert_eq!(
                style.border_color,
                ui.tree.style(keyed(&ui, "strong")).unwrap().background
            );
        } else {
            assert_eq!(style.border_color.a, 0.);
        }
        assert_eq!(package_fixtures::parts(&ui, "shortcut").count(), 1);
        capture_fixture(&mut ui, &format!("p71-command-{palette}.png"));
    }
}

#[test]
fn studio_workspace_fits_below_host_chrome_at_860px() {
    let source = r#"@fret(1)
import { Gallery } from "@fret_ui/stories/studio/workspace.fret"
import { StudioTokens, PALETTE } from "@fret_ui/studio"
export component Scene() {
    col(w: 100vw, h: 100vh, bg: $StudioTokens.surface.frame) @theme(apply: PALETTE) {
        frame(h: 40dp, w: 100%)
        Gallery()
    }
}"#;
    for palette in STUDIO_PALETTES {
        let module = craft_harness::compile_scene(&source.replace("PALETTE", palette), palette);
        for scale in [1., 2.] {
            let mut store = DataStore::new();
            let path = store.path("gallery.log");
            let entries = ["Scene loaded", "Missing texture", "Preview ready"]
                .into_iter()
                .enumerate()
                .map(|(i, message)| {
                    craft_harness::record([
                        ("id", (i as u64 + 1).into()),
                        ("time", UiValue::Str("10:01".into())),
                        ("level", u64::from(i == 1).into()),
                        ("level_label", UiValue::Str(if i == 1 { "Warn" } else { "Info" }.into())),
                        ("message", UiValue::Str(message.into())),
                        ("repeats", 1_i64.into()),
                        ("detail", UiValue::Str("".into())),
                    ])
                });
            assert!(store.set(path, UiValue::List(entries.collect())));
            let mut ui = SceneBuilder::from_compiled(module.clone(), [1280, 860])
                .font_scale(scale)
                .store(store)
                .mount();
            capture_fixture(&mut ui, &format!("p71-workspace-{palette}-{scale}x.png"));
            let handle = ui
                .base
                .state(ui.base.control(keyed(&ui, "label_split")).unwrap())
                .unwrap()
                .part(fret_base::PartId("handle"))
                .unwrap();
            let line = ui.tree.style(handle).unwrap();
            assert_eq!(line.opacity, 1., "{palette}: visible idle label grip");
            assert_eq!(required_bounds(&ui, handle).width, 1.);
            let status = required_bounds(&ui, package_fixtures::part(&ui, "status"));
            let tile = required_bounds(&ui, required_text(&ui, "Optics"));
            let last = required_bounds(&ui, required_text(&ui, "Preview ready"));
            let first = required_bounds(&ui, required_text(&ui, "Scene loaded"));
            let console = required_bounds(&ui, package_fixtures::part(&ui, "console"));
            assert!(
                last.y + last.height <= console.y + console.height + 0.5
                    && console.y + console.height <= status.y + 0.5
                    && (status.y + status.height - 860.).abs() <= 0.5,
                "{last:?} {status:?}"
            );
            assert!(
                tile.y + tile.height <= console.y && first.y >= console.y && last.y > first.y,
                "{first:?} {last:?}"
            );
        }
    }
}

#[test]
fn studio_workspace_scroll_reaches_the_single_preview_picker_at_double_scale() {
    let source = r#"@fret(1)
import { Gallery } from "@fret_ui/stories/studio/workspace.fret"
export component Scene() {
    col(size: 100%) { Gallery() }
}"#;
    let mut ui = SceneBuilder::new(source, [672, 560])
        .font_scale(2.)
        .reduced_motion(false)
        .mount();
    let viewport = keyed(&ui, "inspector-scroll");
    let preview = required_bounds(&ui, keyed(&ui, "workspace-preview"));
    let console = required_bounds(&ui, package_fixtures::part(&ui, "console"));
    let status = required_bounds(&ui, package_fixtures::part(&ui, "status"));
    let view = required_bounds(&ui, viewport);
    assert!(view.height > 0. && view.y + view.height <= preview.y);
    assert!(preview.y + preview.height <= console.y);
    assert!(console.y + console.height <= status.y && status.y + status.height <= 560.5);
    let trigger = only(&ui, Finder::Label("Preview mesh: Choose mesh..."));
    assert!(ui.tree.scroll_into_view(ui.root(), trigger));
    ui.pump(Duration::ZERO).unwrap();
    let field = required_bounds(&ui, trigger);
    assert!(field.y >= view.y && field.y + field.height <= view.y + view.height + 0.5);
    ui.click(&Finder::Id(trigger), true).unwrap();
    ui.pump(Duration::from_millis(16)).unwrap();
    let panel = keyed(&ui, "asset-picker-panel");
    assert!(ui.tree.is_painted(panel));
    assert!(ui.tree.style(panel).unwrap().opacity >= 0.99);
    let stage = Finder::Key("asset-picker-option")
        .and(Finder::Label("Stage"))
        .within(Finder::Id(panel));
    ui.click(&stage, true).unwrap();
    ui.pump_until_settled().unwrap();
    assert!(!ui.tree.is_painted(panel));
    only(&ui, Finder::Label("Preview mesh: Stage"));
}

#[test]
fn studio_compact_diagnostics_toolbar_stays_on_one_line_at_double_scale() {
    let source = r#"@fret(1)
import { LogConsole, compact } from "@fret_ui/studio"
export component Scene() {
    LogConsole(label: "Diagnostics", w: 100vw, compact: true) @theme(apply: compact)
}"#;
    let ui = SceneBuilder::new(source, [1280, 240]).font_scale(2.).mount();
    let search = required_bounds(&ui, package_fixtures::part(&ui, "search"));
    let middle = search.y + search.height * 0.5;
    for label in ["Diagnostics", "Info", "Warnings", "Errors", "Success", "Clear"] {
        let rect = required_bounds(&ui, required_text(&ui, label));
        assert!(
            rect.x >= 0. && rect.x + rect.width <= 1280.5
                && rect.y <= middle && rect.y + rect.height >= middle,
            "{label}: {rect:?} {search:?}"
        );
    }
}

#[test]
fn studio_stories_compile_without_diagnostics() {
    let mut stories = 0;
    for (uri, _) in fret_ui_assets::BuiltinAssetProvider::new().story_sources() {
        if !uri.as_str().contains("/studio/") {
            continue;
        }
        let project = package_fixtures::project(uri.as_str(), |_| None);
        assert!(project.diagnostics.is_empty(), "{uri}: {:?}", project.diagnostics);
        let program = package_fixtures::blueprint(&project)
            .compile(package_fixtures::standard_tags())
            .unwrap();
        assert!(program.is_entry_template("Story"), "{uri}");
        stories += 1;
    }
    // The seven published documents group the workbench components by workflow.
    assert!(stories >= 7, "only {stories} Studio stories were compiled");
}

#[test]
fn studio_asset_picker_mid_enter_opaque_and_single_focus_ring() {
    let source = r#"@fret(1)
import { AssetPickerPopover, StudioTokens, studio_dark, studio_light, studio_high_contrast } from "@fret_ui/studio"
export component Scene() {
    state open: Bool = false
    state query: String = ""
    col(w: 100vw, h: 100vh, pad: 12dp, bg: $StudioTokens.surface.base) @theme(apply: THEME) {
        AssetPickerPopover(
            open <=> open,
            query <=> query,
            reference: "Stage",
            items: [{ id: 1u64, label: "Stage" }, { id: 2u64, label: "Camera rig" }],
        ) {
            on open => set open = true
            on dismiss => set open = false
        }
        text("Stage", color: $StudioTokens.text.secondary, font_family: $StudioTokens.font.mono)
    }
}"#;
    for theme in ["studio_dark", "studio_light", "studio_high_contrast"] {
        let scene = source.replace("THEME", theme);
        let mut ui = SceneBuilder::new(&scene, [420, 360]).mount();
        ui.click(&Finder::Label("Choose Asset"), true).unwrap();
        // Inspect Frame 0 (t=0ms) and Mid-Enter (t=40ms), NOT only pump_until_settled!
        for step in [Duration::ZERO, Duration::from_millis(40), Duration::from_millis(120)] {
            ui.pump(step).unwrap();
            let panel = keyed(&ui, "asset-picker-panel");
            let opacity = ui.tree.style(panel).expect("panel style").opacity;
            assert!(
                opacity >= 0.99,
                "{theme} at +{step:?}: popup enter must stay opaque (opacity={opacity:.3}) so underlying Inspector text never bleeds through"
            );
        }
        // Activate the first option via keyboard navigation on the focused results listbox
        // and verify active styling uses a clean hover fill without a duplicate focus-ring shadow
        // in normal Dark/Light themes, while preserving an explicit inset ring in High Contrast.
        key_down(&mut ui, KeyCode::Arrow(NavDirection::Down));
        ui.pump(Duration::ZERO).unwrap();
        let active_opt = Finder::Key("asset-picker-option")
            .find(&ui.snapshot())
            .into_iter()
            .find(|&id| ui.tree.state_attr(id, "data-active") == Some("true"))
            .unwrap_or_else(|| panic!("{theme}: expected an active option after ArrowDown"));
        let opt_style = ui.tree.style(active_opt).expect("option style");
        assert!(
            opt_style.background.a > 0.0,
            "{theme}: active option should paint a visible hover fill"
        );
        let has_inset_ring = opt_style
            .decoration
            .as_ref()
            .is_some_and(|d| d.shadows.iter().any(|s| s.inset && s.spread > 0.));
        if theme == "studio_high_contrast" {
            assert!(
                has_inset_ring,
                "{theme}: active option should retain explicit high-contrast inset ring"
            );
        } else {
            assert!(
                !has_inset_ring,
                "{theme}: active option must not paint a duplicate focus-ring box_shadow ({:?})",
                opt_style.decoration
            );
        }
        // Clicking search keeps focus exclusively on the search input without leaving
        // a second focus-ring box painted on any option row.
        let search = package_fixtures::part(&ui, "search");
        ui.click(&Finder::Id(search), true).unwrap();
        ui.pump(Duration::ZERO).unwrap();
        assert_eq!(ui.tree.focused(), Some(search));
        if theme != "studio_high_contrast" {
            for option_id in Finder::Key("asset-picker-option").find(&ui.snapshot()) {
                let style = ui.tree.style(option_id).expect("option style");
                let has_ring = style.decoration.as_ref().is_some_and(|d| {
                    d.ring_width > 0.0 || d.shadows.iter().any(|s| s.inset && s.spread > 0.)
                });
                assert!(
                    !has_ring,
                    "{theme}: option row must not paint a focus ring while search input is focused"
                );
            }
        }
    }
}
