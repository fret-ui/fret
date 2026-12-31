use super::*;

#[test]
fn rename_blur_commits_once_without_returning_focus_to_the_tree() {
    let source = SCENE
        .replace("export component SeedLedger() {", "export component SeedLedger() {\n    col {\n        button &other(key: \"other\", value: \"Other\")")
        .trim_end().strip_suffix('}').unwrap().to_owned() + "    }\n}\n";
    let mut scene = Scene::from_source(&source);
    scene.set_rows([TreeRow::new("target", "Original")]);
    scene.install_skin(4, None);
    let other = find_by_key(
        &scene.tree,
        &scene.store,
        &scene.mount,
        scene.mount.root(),
        "other",
    )
    .unwrap();
    assert!(scene.tree.set_focus_in(scene.mount.root(), scene.root));
    assert!(scene.key(KeyCode::Function(2)).consumed);
    scene.dispatch(InputEvent::ImePreedit {
        text: "Changed".into(),
        selection_utf16: None,
    });
    scene.dispatch(InputEvent::TextCommit("New label".into()));
    assert!(scene.tree.set_focus_in(scene.mount.root(), other));
    scene.refresh();
    scene.refresh();
    assert_eq!(scene.tree.focused(), Some(other));
    let actions = scene
        .store
        .publish_frame(&mut scene.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert_eq!(
        actions
            .iter()
            .filter(
                |action| matches!(action, UiAction::Trigger { action, payload: Some(value), .. }
        if scene.store.action_interner().resolve(*action) == Some("inscribe")
            && value.as_object().and_then(|value| value["label"].as_str()) == Some("New label"))
            )
            .count(),
        1,
        "{actions:?}"
    );
}

#[test]
fn search_exposes_ancestor_guides_and_sticky_metadata_then_restores_expansion() {
    let mut scene = Scene::new();
    scene.set_rows([
        TreeRow::new("forest", "Forest"),
        child("oak", "Oak", "forest"),
        child("spruce", "👩‍🌾 Spruce", "forest"),
        TreeRow::new("grass", "Grass"),
        TreeRow::new("meadow", "Meadow"),
        TreeRow::new("moss", "Moss"),
        TreeRow::new("path", "Path"),
    ]);
    scene.install_skin(4, None);
    scene
        .runtime
        .set_tree_view_filter(&mut scene.tree, &mut scene.store, scene.id, "spu")
        .unwrap();
    assert_eq!(
        scene
            .view()
            .visible_keys()
            .map(RowKey::as_str)
            .collect::<Vec<_>>(),
        ["forest", "spruce"]
    );
    let info = scene.view().row_info("spruce").unwrap();
    assert_eq!(info.matched.unwrap().grapheme_ranges(), [2..4, 5..6]);
    assert_eq!(
        (info.depth, info.position_in_set, info.size_of_set),
        (1, 1, 1)
    );
    let guides = scene.view().indent_guides("spruce").unwrap();
    assert_eq!(guides.spans[0].ancestor.as_str(), "forest");
    assert_eq!(guides.spans[0].span, 0.0..0.5);
    assert!(scene.view().row_info("forest").unwrap().expanded);
    assert!(!scene.view().row_info("forest").unwrap().row.expanded);

    scene
        .runtime
        .set_tree_view_filter(&mut scene.tree, &mut scene.store, scene.id, "")
        .unwrap();
    assert!(scene.view().row_info("spruce").is_none());
    assert!(!scene.view().row_info("forest").unwrap().expanded);
    let branch = scene.view().row_node("forest").unwrap();
    let expand = SemanticActionRequest::new(&scene.tree, branch, SemanticsActions::EXPAND, None);
    assert!(
        scene
            .runtime
            .dispatch_semantic(
                &mut scene.tree,
                &mut scene.store,
                scene.mount.root(),
                SeatId::PRIMARY,
                expand,
            )
            .is_some()
    );
    scene.layout();
    let row = scene.view().row_node("spruce").unwrap();
    let semantics = scene.tree.semantic_node(row).unwrap();
    assert_eq!(semantics.role, SemanticsRole::TreeItem);
    assert_eq!(
        (
            semantics.level,
            semantics.position_in_set,
            semantics.size_of_set
        ),
        (Some(1), Some(2), Some(2))
    );
    scene.scroll_row(1);
    assert_eq!(scene.view().sticky_parent().unwrap().key.as_str(), "forest");
    assert!(scene.view().row_node("forest").is_none());
    assert_eq!(scene.view().resident_slots(), 4);
}

#[test]
fn logical_keyboard_navigation_and_ime_rename_keep_the_editors_slot() {
    let mut scene = Scene::new();
    scene.set_rows((0..12).map(|index| {
        let mut row = TreeRow::new(row_key(index), format!("Species {index}"));
        row.disabled = index == 1;
        row
    }));
    scene.install_skin(5, None);
    assert!(
        scene
            .tree
            .set_focus_for_seat(scene.mount.root(), SeatId::PRIMARY, scene.root)
    );
    assert!(scene.key(KeyCode::Arrow(NavDirection::Down)).consumed);
    let target = scene.view().row_node(&row_key(2)).unwrap();
    assert_eq!(
        scene
            .tree
            .semantic_node(scene.root)
            .unwrap()
            .active_descendant,
        Some(target)
    );
    assert!(scene.key(KeyCode::End).consumed);
    scene.layout();
    scene.refresh();
    let target = scene.view().row_node(&row_key(11)).unwrap();
    assert_eq!(
        scene
            .tree
            .semantic_node(scene.root)
            .unwrap()
            .active_descendant,
        Some(target)
    );
    assert_eq!(scene.tree.focused(), Some(scene.root));
    assert!(scene.key(KeyCode::Enter).consumed);
    assert_eq!(
        scene
            .runtime
            .state(scene.id)
            .unwrap()
            .accepted_value()
            .as_str(),
        Some(row_key(11).as_str())
    );

    assert!(scene.key(KeyCode::Home).consumed);
    scene.layout();
    scene.refresh();
    let key = row_key(0);
    let token = scene.view().slot_token(&key).unwrap();
    assert!(scene.key(KeyCode::Function(2)).consumed);
    let editor = scene.tree.focused().unwrap();
    assert_ne!(editor, scene.root);
    assert!(scene.tree.is_text_editing(editor));
    assert!(
        scene
            .dispatch(InputEvent::ImePreedit {
                text: "りん".into(),
                selection_utf16: None
            })
            .consumed
    );
    assert!(scene.key(KeyCode::Enter).consumed);
    assert!(scene.tree.marked_range_utf16(editor).is_some());
    assert!(!scene.tree.has_input_output());

    scene.scroll_row(8);
    assert_eq!(scene.view().slot_token(&key), Some(token));
    assert_eq!(scene.tree.focused(), Some(editor));
    assert_eq!(scene.view().resident_slots(), 5);
    assert!(scene.dispatch(InputEvent::TextCommit("林".into())).consumed);
    assert!(scene.key(KeyCode::Enter).consumed);
    let actions = scene
        .store
        .publish_frame(&mut scene.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    let [
        UiAction::Trigger {
            source,
            payload: Some(UiValue::Object(fields)),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("expected a single rename intent, got {actions:?}");
    };
    assert_eq!(*source, editor);
    assert_eq!(
        fields.get("key").and_then(UiValue::as_str),
        Some(key.as_str())
    );
    assert_eq!(fields.get("label").and_then(UiValue::as_str), Some("林"));
    assert_eq!(scene.tree.focused(), Some(scene.root));
}

#[test]
fn offscreen_tree_focus_reveals_the_key_before_projecting_it() {
    let mut scene = Scene::new();
    scene.set_rows((0..16).map(|index| TreeRow::new(row_key(index), format!("Species {index}"))));
    scene.install_skin(5, None);
    let first = scene.view().row_node(&row_key(0)).unwrap();
    let key = row_key(15);
    assert!(scene.view().row_node(&key).is_none());

    assert!(scene.runtime.focus_tree_item(
        &mut scene.tree,
        scene.mount.root(),
        scene.id,
        &key,
        SeatId::PRIMARY,
    ));
    assert_eq!(scene.tree.focused(), Some(scene.root));
    assert!(scene.tree.scroll_offset(scene.viewport)[1] > 0.0);
    assert!(scene.view().row_node(&key).is_none());
    assert_eq!(
        scene
            .tree
            .semantic_node(scene.root)
            .unwrap()
            .active_descendant,
        Some(first)
    );

    scene.refresh();
    scene.layout();
    scene.refresh();
    let row = scene.view().row_node(&key).unwrap();
    assert_eq!(scene.tree.focused(), Some(scene.root));
    assert_eq!(
        scene
            .tree
            .semantic_node(scene.root)
            .unwrap()
            .active_descendant,
        Some(row)
    );
    assert!(scene.key(KeyCode::Function(2)).consumed);
    let editor = scene.tree.focused().unwrap();
    assert_eq!(scene.view().row_key(editor), Some(&key));
    assert!(scene.tree.is_text_editing(editor));
    assert_eq!(
        scene
            .tree
            .semantic_node(scene.root)
            .unwrap()
            .active_descendant,
        Some(row)
    );
}

#[test]
fn a_settled_disabled_row_releases_the_next_seats_reveal() {
    let mut scene = Scene::new();
    scene.set_rows((0..20).map(|index| TreeRow::new(row_key(index), "Specimen")));
    scene.install_skin(5, None);
    let surface = scene.mount.root();
    let first = row_key(8);
    let second = row_key(16);
    let other = SeatId(7);
    assert!(scene.runtime.focus_tree_item(
        &mut scene.tree,
        surface,
        scene.id,
        &first,
        SeatId::PRIMARY,
    ));
    assert!(
        scene
            .runtime
            .focus_tree_item(&mut scene.tree, surface, scene.id, &second, other)
    );
    scene.refresh();
    let row = scene.view().row_node(&first).unwrap();
    scene
        .tree
        .set_pseudo_state(row, fret_core::PseudoState::DISABLED, true);
    scene.layout();
    scene.refresh();
    assert_eq!(scene.view().pending_focus_key(SeatId::PRIMARY), None);
    assert_eq!(scene.view().pending_focus_key(other), Some(&second));
    for _ in 0..2 {
        scene.refresh();
        scene.layout();
    }
    scene.refresh();
    assert!(scene.view().row_node(&second).is_some());
    assert_eq!(scene.view().pending_focus_key(other), None);
    assert_eq!(scene.tree.focused_for_seat(other), Some(scene.root));
}

#[test]
fn successive_tree_reveals_keep_the_original_unselected_range_anchor() {
    let source = SCENE.replace(
        "row_height: 20",
        "row_height: 20, selection_mode: .multiple",
    );
    let mut scene = Scene::from_source(&source);
    scene.set_rows((0..12).map(|index| TreeRow::new(row_key(index), "Specimen")));
    scene.install_skin(4, None);
    let seat = SeatId::PRIMARY;
    assert!(scene.runtime.focus_tree_item(
        &mut scene.tree,
        scene.mount.root(),
        scene.id,
        &row_key(3),
        seat,
    ));
    scene.refresh();
    assert_eq!(scene.view().pending_focus_key(seat), None);

    for index in 4..6 {
        assert!(
            scene
                .dispatch(InputEvent::KeyDown {
                    stroke: KeyStroke::logical(
                        KeyCode::Arrow(NavDirection::Down),
                        fret_core::Modifiers {
                            shift: true,
                            ..Default::default()
                        },
                    ),
                    repeat: false,
                })
                .consumed
        );
        assert_eq!(scene.view().pending_focus_key(seat), Some(&row_key(index)));
        assert_eq!(
            scene
                .runtime
                .state(scene.id)
                .unwrap()
                .accepted_value()
                .as_list(),
            Some([].as_slice()),
        );
    }

    scene.layout();
    scene.refresh();
    assert_eq!(scene.view().pending_focus_key(seat), None);
    assert_eq!(
        scene
            .runtime
            .state(scene.id)
            .unwrap()
            .accepted_value()
            .as_list(),
        Some(
            [row_key(3), row_key(4), row_key(5)]
                .map(|key| UiValue::from(key.as_str()))
                .as_slice()
        ),
    );
}

#[test]
fn reveal_reserves_the_measured_sticky_parent_height() {
    let mut scene = Scene::new();
    let mut parent = TreeRow::new("parent", "Parent");
    parent.expanded = true;
    scene.set_rows(
        std::iter::once(parent)
            .chain((0..12).map(|index| child(row_key(index).as_str(), "Child", "parent"))),
    );
    scene.install_skin(8, None);
    assert!(
        scene
            .runtime
            .set_tree_row_height(
                &mut scene.tree,
                &mut scene.store,
                scene.id,
                "parent",
                Some(35.0),
            )
            .unwrap()
    );
    scene.layout();
    scene.scroll_row(6);
    assert_eq!(scene.view().sticky_parent().unwrap().key.as_str(), "parent");
    assert!(scene.runtime.focus_tree_item(
        &mut scene.tree,
        scene.mount.root(),
        scene.id,
        &row_key(4),
        SeatId::PRIMARY,
    ));
    assert_eq!(scene.tree.scroll_offset(scene.viewport)[1], 80.0);
}

#[test]
fn rename_keeps_its_begin_name_and_rejects_a_changed_model_version() {
    for edited in [false, true] {
        let mut scene = Scene::new();
        let key = "moss".into();
        scene.set_rows([TreeRow::new("moss", "Moss")]);
        scene.install_skin(5, None);
        let token = scene.view().slot_token(&key).unwrap();
        let label = scene.view().row_path(&key, "label").unwrap();
        assert!(scene.tree.set_focus_in(scene.mount.root(), scene.root));
        assert!(scene.key(KeyCode::Function(2)).consumed);
        let editor = scene.tree.focused().unwrap();
        if edited {
            assert!(
                scene
                    .dispatch(InputEvent::TextCommit("My draft".into()))
                    .consumed
            );
        }
        scene.set_rows([TreeRow::new("moss", "Host name")]);
        assert_eq!(scene.view().slot_token(&key), Some(token));
        assert_eq!(
            scene.store.get(label).and_then(UiValue::as_str),
            Some("Host name")
        );
        let mount = scene.view().row_mount(&key).unwrap();
        let species =
            find_by_key(&scene.tree, &scene.store, mount, mount.root(), "species").unwrap();
        assert!(
            matches!(scene.tree.text_content(species), Some(fret_core::text::TextContent::Plain(text)) if text == "Host name")
        );
        assert_eq!(
            scene.tree.text_edit(editor).unwrap().draft(),
            if edited { "My draft" } else { "Moss" }
        );
        if edited {
            scene.set_rows([TreeRow::new("moss", "Moss")]);
        }
        assert!(scene.key(KeyCode::Enter).consumed);
        assert!(
            scene
                .store
                .publish_frame(&mut scene.tree, [])
                .unwrap()
                .actions()
                .is_empty()
        );
    }
}

#[test]
fn delete_during_offscreen_reveal_does_not_target_the_old_active_row() {
    let source = with_delete_action(SCENE);
    let mut scene = Scene::from_source(&source);
    scene.set_rows((0..16).map(|index| TreeRow::new(row_key(index), format!("Species {index}"))));
    scene.install_skin(5, None);
    assert!(scene.runtime.focus_tree_item(
        &mut scene.tree,
        scene.mount.root(),
        scene.id,
        &row_key(15),
        SeatId::PRIMARY
    ));
    let _ = scene.key(KeyCode::Delete);
    assert!(
        scene
            .store
            .publish_frame(&mut scene.tree, [])
            .unwrap()
            .actions()
            .is_empty()
    );
    scene.refresh();
    scene.layout();
    scene.refresh();
    assert!(scene.key(KeyCode::Delete).consumed);
    assert!(
        matches!(scene.store.publish_frame(&mut scene.tree, []).unwrap().into_actions().collect::<Vec<_>>().as_slice(), [UiAction::Trigger { payload: Some(UiValue::List(keys)), .. }] if keys.as_ref() == [UiValue::from(row_key(15).as_str())])
    );
}

#[test]
fn tabbing_away_and_back_cancels_an_unsettled_tree_reveal() {
    let mut scene = Scene::new();
    scene.set_rows((0..16).map(|index| TreeRow::new(row_key(index), "Specimen")));
    scene.install_skin(5, None);
    let surface = scene.mount.root();
    let outside = scene
        .tree
        .spawn_child(surface, NodeKind::Box, NodeStyle::default())
        .unwrap();
    scene
        .tree
        .set_control_focus_mode(outside, Some(fret_core::FocusMode::All));
    scene.layout();

    let seat = SeatId::PRIMARY;
    let target = row_key(15);
    assert!(
        scene
            .runtime
            .focus_tree_item(&mut scene.tree, surface, scene.id, &target, seat)
    );
    assert_eq!(scene.view().pending_focus_key(seat), Some(&target));
    let _ = scene.key(KeyCode::Tab);
    assert_eq!(scene.tree.focused(), Some(outside));
    let _ = scene.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke {
            key: KeyCode::Tab,
            modifiers: fret_core::input::Modifiers {
                shift: true,
                ..Default::default()
            },
            physical_key: None,
        },
        repeat: false,
    });
    assert_eq!(scene.tree.focused(), Some(scene.root));
    assert!(scene.view().pending_focus_key(seat).is_none());
    scene.scroll_row(12);
    scene.layout();
    scene.refresh();
    let target_node = scene.view().row_node(&target).unwrap();
    assert_ne!(
        scene
            .tree
            .semantic_node(scene.root)
            .unwrap()
            .active_descendant,
        Some(target_node),
    );
}

#[test]
fn blurring_another_surface_does_not_cancel_inline_rename() {
    let mut scene = Scene::new();
    scene.set_rows([TreeRow::new("moss", "Moss")]);
    scene.install_skin(5, None);
    assert!(scene.tree.set_focus_in(scene.mount.root(), scene.root));
    assert!(scene.key(KeyCode::Function(2)).consumed);
    let editor = scene.tree.focused().unwrap();
    let other = scene.tree.spawn(NodeKind::Box, NodeStyle::default());
    let event = InputEvent::WindowFocus(false);
    let snapshot = scene.runtime.capture_input(&scene.tree, &event);
    let mut response = scene
        .tree
        .dispatch(other, event.clone(), Default::default());
    scene.runtime.route_input(
        &mut scene.tree,
        &mut scene.store,
        other,
        &event,
        snapshot,
        &mut response,
    );
    assert_eq!(scene.tree.focused(), Some(editor));
    assert!(scene.tree.is_text_editing(editor));
    assert!(scene.key(KeyCode::Escape).consumed);
}

#[test]
fn modal_close_reveals_the_recycled_opener_key_or_its_nearest_neighbor() {
    use fret_core::behaviors::{Layer, LayerKind};

    for removed in [false, true] {
        let mut scene = Scene::new();
        let rows = || (0..16).map(|index| TreeRow::new(row_key(index), format!("Species {index}")));
        scene.set_rows(rows());
        scene.install_skin(4, None);
        let surface = scene.mount.root();
        let opener = row_key(1);
        let seat = SeatId(2);
        assert!(
            scene
                .runtime
                .focus_tree_item(&mut scene.tree, surface, scene.id, &opener, seat)
        );
        scene.refresh();
        let row = scene.view().row_node(&opener).unwrap();
        let entity = scene.tree.semantics_id(row);
        let modal = scene.tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| {
                style.width = Length::Px(48.0);
                style.height = Length::Px(24.0);
                style.focus_mode = fret_core::FocusMode::All;
            }),
        );
        scene
            .tree
            .open_presentation(fret_core::behaviors::OpenPresentation::surface(
                surface,
                Layer::new(modal, LayerKind::Modal).with(|layer| {
                    layer.initial_focus = Some(modal);
                }),
            ))
            .unwrap();
        assert_eq!(scene.tree.focused_for_seat(seat), Some(modal));
        if removed {
            scene.set_rows(rows().filter(|row| row.key != opener));
        }
        scene.scroll_row(10);
        scene.layout();
        assert!(scene.view().row_node(&opener).is_none());
        assert_ne!(scene.tree.semantics_id(row), entity);
        scene.tree.set_forward_focus(
            scene.root,
            Some(fret_core::behaviors::NavTarget::Node(scene.viewport)),
        );
        scene
            .tree
            .node_mut(scene.viewport)
            .unwrap()
            .edit_style(|style| {
                style.focus_mode = fret_core::FocusMode::All;
            })
            .unwrap();
        assert!(scene.tree.close_layer(modal));
        scene.refresh();
        let expected = if removed { row_key(2) } else { opener };
        assert_eq!(scene.view().pending_focus_key(seat), Some(&expected));
        scene.refresh();
        scene.layout();
        scene.refresh();
        assert_eq!(scene.tree.focused_for_seat(seat), Some(scene.root));
        assert!(scene.view().pending_focus_key(seat).is_none());
        assert!(scene.view().row_node(&expected).is_some());
        assert!(
            scene
                .dispatch(InputEvent::Confirm {
                    device: fret_core::ActiveInputDevice::Gamepad,
                    seat,
                })
                .consumed
        );
        assert_eq!(
            scene
                .runtime
                .state(scene.id)
                .unwrap()
                .accepted_value()
                .as_str(),
            Some(expected.as_str()),
        );
    }
}

#[test]
fn modal_close_restores_two_offscreen_tree_keys_for_different_seats() {
    use fret_core::behaviors::{Layer, LayerKind};

    let mut scene = Scene::new();
    scene.set_rows((0..24).map(|index| TreeRow::new(row_key(index), format!("Species {index}"))));
    scene.install_skin(4, None);
    let surface = scene.mount.root();
    let openers = [(SeatId::PRIMARY, row_key(1)), (SeatId(2), row_key(20))];
    for (seat, key) in &openers {
        assert!(
            scene
                .runtime
                .focus_tree_item(&mut scene.tree, surface, scene.id, key, *seat)
        );
        scene.refresh();
        scene.layout();
        scene.refresh();
        assert!(scene.view().pending_focus_key(*seat).is_none());
    }
    let modal = scene.tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.focus_mode = fret_core::FocusMode::All;
        }),
    );
    scene
        .tree
        .open_presentation(fret_core::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(modal, LayerKind::Modal).with(|layer| {
                layer.initial_focus = Some(modal);
            }),
        ))
        .unwrap();
    scene.scroll_row(9);
    scene.layout();
    for (seat, key) in &openers {
        assert_eq!(scene.tree.focused_for_seat(*seat), Some(modal));
        assert!(scene.view().row_node(key).is_none());
    }
    assert!(scene.tree.close_layer(modal));
    scene.refresh();
    for (seat, key) in &openers {
        assert_eq!(scene.view().pending_focus_key(*seat), Some(key));
    }
    for _ in 0..4 {
        scene.layout();
        scene.refresh();
    }
    for (seat, key) in openers {
        assert_eq!(scene.tree.focused_for_seat(seat), Some(scene.root));
        assert!(scene.view().pending_focus_key(seat).is_none());
        assert!(
            scene
                .dispatch(InputEvent::Confirm {
                    device: fret_core::ActiveInputDevice::Gamepad,
                    seat
                })
                .consumed
        );
        assert_eq!(
            scene
                .runtime
                .state(scene.id)
                .unwrap()
                .accepted_value()
                .as_str(),
            Some(key.as_str())
        );
    }
}

#[test]
fn modal_close_prefers_the_deleted_tree_openers_same_parent_sibling() {
    use fret_core::behaviors::{Layer, LayerKind};

    let mut scene = Scene::new();
    let mut parent = TreeRow::new("parent", "Parent");
    parent.expanded = true;
    let mut sibling = TreeRow::new("sibling", "Sibling");
    sibling.parent = Some("parent".into());
    let mut opener = TreeRow::new("opener", "Opener");
    opener.parent = Some("parent".into());
    let other = TreeRow::new("unrelated", "Unrelated root");
    scene.set_rows([parent.clone(), sibling.clone(), opener, other.clone()]);
    scene.install_skin(4, None);
    let surface = scene.mount.root();
    let seat = SeatId::PRIMARY;
    assert!(
        scene
            .runtime
            .focus_tree_item(&mut scene.tree, surface, scene.id, "opener", seat)
    );
    scene.refresh();
    let modal = scene.tree.spawn(
        NodeKind::Box,
        NodeStyle::default().with(|style| {
            style.focus_mode = fret_core::FocusMode::All;
        }),
    );
    scene
        .tree
        .open_presentation(fret_core::behaviors::OpenPresentation::surface(
            surface,
            Layer::new(modal, LayerKind::Modal).with(|layer| {
                layer.initial_focus = Some(modal);
            }),
        ))
        .unwrap();
    scene.set_rows([parent, sibling, other]);
    assert!(scene.tree.close_layer(modal));
    scene.refresh();
    assert_eq!(
        scene.view().pending_focus_key(seat).map(|key| key.as_str()),
        Some("sibling")
    );
    scene.refresh();
    assert_eq!(
        scene
            .tree
            .semantic_node(scene.root)
            .unwrap()
            .active_descendant,
        scene.view().row_node("sibling")
    );
}

#[test]
fn ineligible_offscreen_tree_requests_do_not_activate_a_later_binding() {
    for change in ["delete", "filter", "disable", "surface"] {
        let mut scene = Scene::new();
        let key = row_key(15);
        let rows = || {
            (0..16).map(|index| {
                TreeRow::new(
                    row_key(index),
                    if index == 15 { "Requested" } else { "Moss" },
                )
            })
        };
        scene.set_rows(rows());
        scene.install_skin(4, None);
        let surface = scene.mount.root();
        assert!(scene.runtime.focus_tree_item(
            &mut scene.tree,
            surface,
            scene.id,
            &key,
            SeatId::PRIMARY,
        ));
        match change {
            "delete" => scene.set_rows(rows().take(15)),
            "filter" => scene
                .runtime
                .set_tree_view_filter(&mut scene.tree, &mut scene.store, scene.id, "moss")
                .unwrap(),
            "disable" => scene.set_rows(rows().map(|mut row| {
                row.disabled = row.key == key;
                row
            })),
            "surface" => {
                let next = scene.tree.spawn(NodeKind::Box, NodeStyle::default());
                scene.tree.append_child(next, surface).unwrap();
                assert!(scene.tree.set_focus_in(next, scene.root));
                scene.refresh();
            }
            _ => unreachable!(),
        }
        if change == "filter" {
            scene
                .runtime
                .set_tree_view_filter(&mut scene.tree, &mut scene.store, scene.id, "")
                .unwrap();
        }
        scene.set_rows(rows());
        scene.layout();
        scene.scroll_row(12);
        let row = scene.view().row_node(&key).unwrap();
        assert_eq!(scene.tree.focused(), Some(scene.root), "{change}");
        assert_ne!(
            scene
                .tree
                .semantic_node(scene.root)
                .unwrap()
                .active_descendant,
            Some(row),
            "{change}"
        );
    }
}

#[test]
fn wheel_refreshes_the_virtual_window_while_the_rename_editor_stays_pinned() {
    let mut scene = Scene::new();
    scene.set_rows((0..24).map(|index| TreeRow::new(row_key(index), format!("Species {index}"))));
    scene.install_skin(6, None);
    assert!(scene.tree.set_focus_in(scene.mount.root(), scene.root));
    assert!(scene.key(KeyCode::Home).consumed);
    let key = row_key(0);
    let token = scene.view().slot_token(&key).unwrap();
    let row = scene.view().row_node(&key).unwrap();
    assert!(scene.key(KeyCode::Function(2)).consumed);
    let editor = scene.tree.focused().unwrap();
    assert!(
        scene
            .dispatch(InputEvent::TextCommit("Cedar".into()))
            .consumed
    );

    assert!(scene.view().row_node(&row_key(8)).is_none());
    assert!(
        scene
            .dispatch(InputEvent::Wheel {
                id: PointerId::Mouse,
                point: [30.0, 35.0],
                delta: [0.0, 160.0],
                modifiers: Default::default(),
            })
            .consumed
    );
    assert_eq!(scene.tree.scroll_offset(scene.viewport)[1], 160.0);
    for index in 8..12 {
        assert!(
            scene.view().row_node(&row_key(index)).is_some(),
            "row {index} was not mounted"
        );
    }
    assert_eq!(scene.view().slot_token(&key), Some(token));
    assert_eq!(scene.view().row_node(&key), Some(row));
    assert_eq!(scene.tree.focused(), Some(editor));
    assert_eq!(scene.tree.text_edit(editor).unwrap().draft(), "Cedar");

    assert!(
        scene
            .dispatch(InputEvent::ImePreedit {
                text: "林".into(),
                selection_utf16: None,
            })
            .consumed
    );
    scene.set_rows((0..24).map(|index| {
        let mut row = TreeRow::new(row_key(index), format!("Species {index}"));
        row.disabled = index == 0;
        row
    }));
    assert!(!scene.view().accepts_slot_token(token));
    assert_eq!(scene.tree.focused(), Some(scene.root));
    assert!(scene.tree.marked_range_utf16(editor).is_none());
    assert!(!scene.tree.is_text_editing(editor));
    assert!(!scene.tree.has_input_output());
}
