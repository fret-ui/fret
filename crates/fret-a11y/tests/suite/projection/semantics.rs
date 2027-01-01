use super::{Projection, box_node, replay};
use crate::fixtures::{IgnoreChanges, node};
use accesskit_consumer::{NodeRef, Tree, common_filter};
use fret_a11y::ActionResult;
use fret_a11y::accesskit::{
    Action, ActionData, ActionRequest, NodeId as AccessId, Role, Toggled, TreeId, TreeUpdate,
};
use fret_core::layout::Display;
use fret_core::semantics::{
    ControlSemantics, HasPopup, LiveRegion, Orientation, SemanticsActions as A,
    SemanticsFlags as F, SemanticsNode, SemanticsRole as R,
};
use fret_core::{NodeKind, NodeStyle, UiTree};
use fret_render::{Icon, IconPath, IconStyle};

#[test]
fn vector_icons_project_as_images_when_named() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let label = tree
        .spawn_child(
            root,
            NodeKind::Text("Favorite".into()),
            NodeStyle::default(),
        )
        .unwrap();
    let icon = Icon::new([IconPath::new("M3 3H21V21H3Z", IconStyle::Fill)]);
    let mut spawn = || {
        tree.spawn_child(root, NodeKind::Icon(icon.clone()), NodeStyle::default())
            .unwrap()
    };
    let decorative = spawn();
    let named = spawn();
    let linked = spawn();
    tree.node_mut(named)
        .and_then(|mut node| {
            node.set_semantics(Some(
                SemanticsNode::default().with(|node| node.label = Some("Status".into())),
            ))
        })
        .unwrap();
    tree.node_mut(linked)
        .and_then(|mut node| {
            node.set_semantics(Some(
                SemanticsNode::default().with(|node| node.labelled_by = Some(label)),
            ))
        })
        .unwrap();

    let mut projection = Projection::new(TreeId::ROOT);
    let update = projection.update(&mut tree, root);
    assert_eq!(
        node(&update, projection.id(decorative)).role(),
        Role::GenericContainer
    );
    assert_eq!(node(&update, projection.id(named)).role(), Role::Image);
    assert_eq!(node(&update, projection.id(named)).label(), Some("Status"));
    assert_eq!(node(&update, projection.id(linked)).role(), Role::Image);
    assert_eq!(
        node(&update, projection.id(linked)).labelled_by(),
        [projection.id(label)]
    );
}

#[test]
fn large_label_and_description_relations_preserve_order_and_filter_ineligible_targets() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let source = box_node(&mut tree, Some(root));
    let targets: Vec<_> = (0..256).map(|_| box_node(&mut tree, Some(root))).collect();
    let secret = targets[0];
    tree.node_mut(secret)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(R::Text).with(|sem| {
            sem.flags.insert(F::SECRET);
        })))
        .unwrap();
    let hidden = targets[42];
    tree.set_control_hidden(hidden, true);
    let removed = targets[85];
    assert!(tree.remove_subtree(removed));
    let mut semantic = SemanticsNode::new(R::Button);
    semantic.set_labelled_by_targets(
        targets
            .iter()
            .rev()
            .copied()
            .chain([source])
            .chain(targets.iter().copied()),
    );
    semantic.set_described_by_targets(
        targets
            .iter()
            .copied()
            .chain([source])
            .chain(targets.iter().rev().copied()),
    );
    tree.node_mut(source)
        .unwrap()
        .set_semantics(Some(semantic))
        .unwrap();
    let mut projection = Projection::new(TreeId::ROOT);
    let update = projection.update(&mut tree, root);
    let projected = node(&update, projection.id(source));
    let expected: Vec<_> = targets
        .into_iter()
        .filter(|id| ![secret, hidden, removed].contains(id))
        .map(|id| projection.id(id))
        .collect();
    assert_eq!(projected.described_by(), expected);
    assert!(
        projected
            .labelled_by()
            .iter()
            .copied()
            .eq(expected.iter().rev().copied())
    );
}

#[test]
fn reverse_links_follow_scope_visibility_privacy_and_removal_without_touching_siblings() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let source = box_node(&mut tree, Some(root));
    let stable = box_node(&mut tree, Some(root));
    let unrelated = box_node(&mut tree, Some(root));
    let branch = box_node(&mut tree, None);
    let target = box_node(&mut tree, Some(branch));
    let removed = box_node(&mut tree, None);
    assert!(tree.remove_subtree(removed));
    tree.node_mut(source)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::new(R::ComboBox).with(|sem| {
                sem.labelled_by = Some(target);
                sem.described_by = Some(target);
                sem.active_descendant = Some(target);
                sem.controls = vec![stable, target, stable, source, removed];
                sem.owns = vec![target, target, source];
            })))
        })
        .unwrap();
    let mut projection = Projection::new(TreeId::ROOT);
    let check = |projection: &Projection, delta: TreeUpdate, displayed: bool, active: bool| {
        let projected = node(&delta, projection.id(source));
        let linked = displayed.then(|| projection.id(target));
        assert_eq!(projected.labelled_by(), linked.as_slice());
        assert_eq!(projected.described_by(), linked.as_slice());
        assert_eq!(projected.owns(), linked.as_slice());
        assert_eq!(
            projected.active_descendant(),
            active.then(|| projection.id(target))
        );
        let controls: Vec<_> = [projection.id(stable)].into_iter().chain(linked).collect();
        assert_eq!(projected.controls(), controls);
    };
    let delta = projection.update(&mut tree, root);
    check(&projection, delta, false, false);

    tree.append_child(root, branch).unwrap();
    let delta = projection.update(&mut tree, root);
    check(&projection, delta, true, true);
    for (flags, shown, active) in [
        (F::DISABLED, true, false),
        (F::SECRET, false, false),
        (F::empty(), true, true),
    ] {
        tree.node_mut(target)
            .and_then(|mut node| {
                node.set_semantics(Some(
                    SemanticsNode::new(R::Option).with(|sem| sem.flags = flags),
                ))
            })
            .unwrap();
        let delta = projection.update(&mut tree, root);
        assert!(
            !delta
                .nodes
                .iter()
                .any(|(id, _)| *id == projection.id(unrelated))
        );
        check(&projection, delta, shown, active);
    }
    tree.node_mut(branch)
        .and_then(|mut node| node.edit_style(|style| style.display = Display::None))
        .unwrap();
    let delta = projection.update(&mut tree, root);
    check(&projection, delta, false, false);
    tree.node_mut(branch)
        .and_then(|mut node| node.edit_style(|style| style.display = Display::Flex))
        .unwrap();
    let delta = projection.update(&mut tree, root);
    check(&projection, delta, true, true);
    assert!(tree.remove_subtree(target));
    let delta = projection.update(&mut tree, root);
    check(&projection, delta, false, false);

    tree.node_mut(source)
        .and_then(|mut node| node.set_semantics(None))
        .unwrap();
    projection.update(&mut tree, root);
    tree.node_mut(stable)
        .and_then(|mut node| {
            node.set_semantics(Some(
                SemanticsNode::default().with(|sem| sem.flags = F::SECRET),
            ))
        })
        .unwrap();
    // The target has no public payload to withdraw and the source no longer links it.
    assert!(projection.updates(&mut tree, root).is_empty());
}

#[test]
fn password_label_relation_follows_public_target_eligibility() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let password = box_node(&mut tree, Some(root));
    let label = box_node(&mut tree, Some(root));
    tree.node_mut(password)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::new(R::TextInput).with(|sem| {
                sem.flags = F::SECRET;
                sem.labelled_by = Some(label);
            })))
        })
        .unwrap();
    let mut projection = Projection::new(TreeId::ROOT);
    let initial = projection.update(&mut tree, root);
    assert_eq!(
        node(&initial, projection.id(password)).labelled_by(),
        [projection.id(label)]
    );

    for (flags, linked) in [
        (F::SECRET, false),
        (F::empty(), true),
        (F::AGENT_HIDDEN, false),
        (F::empty(), true),
    ] {
        tree.node_mut(label)
            .and_then(|mut node| {
                node.set_semantics(Some(SemanticsNode::default().with(|sem| sem.flags = flags)))
            })
            .unwrap();
        let update = projection.update(&mut tree, root);
        let expected = linked.then(|| projection.id(label));
        assert_eq!(
            node(&update, projection.id(password)).labelled_by(),
            expected.as_slice()
        );
    }
}

#[test]
fn projects_live_regions_virtual_collection_metadata_and_new_roles() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let list = box_node(&mut tree, Some(root));
    let item = box_node(&mut tree, Some(list));
    let combo = box_node(&mut tree, Some(root));
    tree.node_mut(list)
        .and_then(|mut node| {
            node.set_semantics(Some(
                SemanticsNode::new(R::ListBox).with(|sem| sem.size_of_set = Some(200)),
            ))
        })
        .unwrap();
    tree.node_mut(item)
        .and_then(|mut node| {
            node.set_semantics(Some(
                SemanticsNode::new(R::Option).with(|sem| sem.position_in_set = Some(143)),
            ))
        })
        .unwrap();
    tree.node_mut(combo)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::new(R::ComboBox).with(|sem| {
                sem.placeholder = Some("Choose a project".into());
                sem.has_popup = Some(HasPopup::ListBox);
                sem.orientation = Some(Orientation::Vertical);
                sem.flags = F::INVALID;
                sem.controls = vec![list];
                sem.active_descendant = Some(item);
            })))
        })
        .unwrap();
    let roles: Vec<_> = [
        (R::MultilineTextInput, Role::MultilineTextInput),
        (R::Switch, Role::Switch),
        (R::Slider, Role::Slider),
        (R::RadioButton, Role::RadioButton),
        (R::Table, Role::Table),
        (R::Row, Role::Row),
        (R::Cell, Role::Cell),
    ]
    .into_iter()
    .map(|(role, expected)| {
        let id = box_node(&mut tree, Some(root));
        tree.node_mut(id)
            .and_then(|mut node| node.set_semantics(Some(SemanticsNode::new(role))))
            .unwrap();
        (id, expected)
    })
    .collect();
    let status = box_node(&mut tree, Some(root));
    let alert = box_node(&mut tree, Some(root));
    for (id, role, live, label) in [
        (status, R::Status, LiveRegion::Polite, "Opening project"),
        (alert, R::Alert, LiveRegion::Assertive, "Connection lost"),
    ] {
        tree.node_mut(id)
            .and_then(|mut node| {
                node.set_semantics(Some(SemanticsNode::new(role).with(|sem| {
                    sem.live = Some(live);
                    sem.label = Some(label.into());
                })))
            })
            .unwrap();
    }
    let mut projection = Projection::new(TreeId::ROOT);
    let initial = projection.update(&mut tree, root);
    assert_eq!(node(&initial, projection.id(list)).size_of_set(), Some(200));
    let option = node(&initial, projection.id(item));
    assert_eq!(option.position_in_set(), Some(142));
    assert_eq!(option.size_of_set(), None);
    let combo_node = node(&initial, projection.id(combo));
    assert_eq!(combo_node.role(), Role::ComboBox);
    assert_eq!(combo_node.has_popup(), Some(accesskit::HasPopup::Listbox));
    assert_eq!(
        combo_node.orientation(),
        Some(accesskit::Orientation::Vertical)
    );
    assert_eq!(combo_node.placeholder(), Some("Choose a project"));
    assert_eq!(combo_node.invalid(), Some(accesskit::Invalid::True));
    assert_eq!(combo_node.active_descendant(), Some(projection.id(item)));
    for (id, role) in roles {
        let node = node(&initial, projection.id(id));
        assert_eq!(node.role(), role);
        if matches!(role, Role::Switch | Role::RadioButton) {
            assert_eq!(node.toggled(), Some(Toggled::False));
        }
    }
    for (id, role, live) in [
        (status, Role::Status, accesskit::Live::Polite),
        (alert, Role::Alert, accesskit::Live::Assertive),
    ] {
        let node = node(&initial, projection.id(id));
        assert_eq!(node.role(), role);
        assert_eq!(node.live(), Some(live));
    }

    tree.node_mut(item)
        .and_then(|mut node| {
            node.set_semantics(Some(
                SemanticsNode::new(R::Option).with(|sem| sem.position_in_set = Some(0)),
            ))
        })
        .unwrap();
    tree.node_mut(status)
        .and_then(|mut node| {
            node.set_semantics(Some(SemanticsNode::new(R::Status).with(|sem| {
                sem.label = Some("Project opened".into());
                sem.live = Some(LiveRegion::Polite);
            })))
        })
        .unwrap();
    let delta = projection.update(&mut tree, root);
    assert_eq!(delta.nodes.len(), 2);
    assert_eq!(node(&delta, projection.id(item)).position_in_set(), None);
    let status = node(&delta, projection.id(status));
    assert_eq!(status.label(), Some("Project opened"));
    assert_eq!(status.live(), Some(accesskit::Live::Polite));
}

#[test]
fn collection_members_inherit_counts_from_their_nearest_container() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let table = box_node(&mut tree, Some(root));
    let row_band = box_node(&mut tree, Some(table));
    let row = box_node(&mut tree, Some(row_band));
    let cell = box_node(&mut tree, Some(row));
    let list = box_node(&mut tree, Some(root));
    let content = box_node(&mut tree, Some(list));
    let item = box_node(&mut tree, Some(content));
    for (id, role, position, count) in [
        (table, R::Table, None, Some(12)),
        (row, R::Row, Some(10), Some(4)),
        (cell, R::Cell, Some(3), None),
        (list, R::ListBox, None, Some(200)),
        (item, R::Option, Some(143), None),
    ] {
        tree.node_mut(id)
            .and_then(|mut node| {
                node.set_semantics(Some(SemanticsNode::new(role).with(|sem| {
                    sem.position_in_set = position;
                    sem.size_of_set = count;
                })))
            })
            .unwrap();
    }

    let mut projection = Projection::new(TreeId::ROOT);
    let initial = projection.update(&mut tree, root);
    let mut consumer = Tree::new(initial, true);
    let check = |projection: &Projection, consumer: &Tree, rows, columns, items| {
        let get = |id| {
            consumer
                .state()
                .node_by_tree_local_id(projection.id(id), TreeId::ROOT)
                .unwrap()
        };
        assert_eq!(get(table).data().row_count(), Some(rows));
        assert_eq!(get(table).data().column_count(), Some(columns));
        assert_eq!(get(row).data().row_index(), Some(9));
        assert_eq!(get(cell).data().column_index(), Some(2));
        for (id, index, inherited) in [(row, 9, rows), (cell, 2, columns), (item, 142, items)] {
            let node = get(id);
            assert_eq!(node.position_in_set(), Some(index));
            assert_eq!(
                node.size_of_set_from_container(&common_filter),
                Some(inherited)
            );
        }
        assert_eq!(get(cell).size_of_set(), None);
        assert_eq!(get(item).size_of_set(), None);
    };
    check(&projection, &consumer, 12, 4, 200);

    for (id, size) in [(table, 13), (row, 6), (list, 250)] {
        let sem = tree.authored_semantics(id).unwrap().clone();
        tree.node_mut(id)
            .and_then(|mut node| {
                node.set_semantics(Some(sem.with(|sem| sem.size_of_set = Some(size))))
            })
            .unwrap();
    }
    let delta = projection.update(&mut tree, root);
    assert!(
        delta
            .nodes
            .iter()
            .all(|(id, _)| ![cell, item].map(|id| projection.id(id)).contains(id))
    );
    consumer.update_and_process_changes(delta, &mut IgnoreChanges);
    check(&projection, &consumer, 13, 6, 250);

    tree.node_mut(row)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(R::Row).with(|sem| {
            sem.position_in_set = Some(10);
            sem.size_of_set = Some(9);
        })))
        .unwrap();
    replay(&mut consumer, projection.update(&mut tree, root));
    check(&projection, &consumer, 13, 9, 250);

    assert!(tree.remove_subtree(row_band));
    replay(&mut consumer, projection.update(&mut tree, root));
    let state = consumer.state();
    let table = state
        .node_by_tree_local_id(projection.id(table), TreeId::ROOT)
        .unwrap();
    assert_eq!(table.data().row_count(), Some(13));
    assert_eq!(table.data().column_count(), None);
}

#[test]
fn explicit_column_counts_survive_empty_or_unmounted_rows() {
    for role in [R::Grid, R::Table] {
        let mut tree = UiTree::new();
        let root = box_node(&mut tree, None);
        let table = box_node(&mut tree, Some(root));
        tree.node_mut(table)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(role).with(|node| {
                node.size_of_set = Some(12);
                node.properties_mut().column_count = Some(8);
            })))
            .unwrap();
        let mut projection = Projection::new(TreeId::ROOT);
        let mut consumer = Tree::new(projection.update(&mut tree, root), true);
        let table_id = projection.id(table);
        let columns = |consumer: &Tree| {
            consumer
                .state()
                .node_by_tree_local_id(table_id, TreeId::ROOT)
                .unwrap()
                .data()
                .column_count()
        };
        assert_eq!(columns(&consumer), Some(8));

        let row = box_node(&mut tree, Some(table));
        tree.node_mut(row)
            .unwrap()
            .set_semantics(Some(
                SemanticsNode::new(R::Row).with(|node| node.size_of_set = Some(4)),
            ))
            .unwrap();
        replay(&mut consumer, projection.update(&mut tree, root));
        assert_eq!(columns(&consumer), Some(8));

        let mut semantic = ControlSemantics {
            role,
            ..Default::default()
        };
        semantic.properties_mut().column_count = Some(10);
        tree.set_control_semantics(table, Some(semantic));
        assert!(tree.remove_subtree(row));
        replay(&mut consumer, projection.update(&mut tree, root));
        assert_eq!(columns(&consumer), Some(10));
    }
}

#[test]
fn button_press_state_is_explicit_in_consumer_replay() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let toggle = box_node(&mut tree, Some(root));
    let plain = box_node(&mut tree, Some(root));
    let checked = box_node(&mut tree, Some(root));
    let mixed = box_node(&mut tree, Some(root));
    for (node, flags) in [(checked, F::CHECKED), (mixed, F::MIXED)] {
        let mut semantics = SemanticsNode::new(R::Button);
        semantics.flags = flags;
        tree.node_mut(node)
            .unwrap()
            .set_semantics(Some(semantics))
            .unwrap();
    }
    tree.node_mut(plain)
        .unwrap()
        .set_semantics(Some(SemanticsNode::new(R::Button)))
        .unwrap();
    let set_pressed = |tree: &mut UiTree, pressed: Option<bool>| {
        tree.set_control_semantics(
            toggle,
            Some(ControlSemantics {
                role: R::Button,
                pressed,
                ..Default::default()
            }),
        );
    };
    let projected = |consumer: &Tree, id| {
        let node = consumer
            .state()
            .node_by_tree_local_id(id, TreeId::ROOT)
            .unwrap();
        assert_eq!(node.role(), Role::Button);
        node.toggled()
    };
    set_pressed(&mut tree, Some(false));
    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = Tree::new(projection.update(&mut tree, root), true);
    let [toggle_id, plain_id, checked_id, mixed_id] =
        [toggle, plain, checked, mixed].map(|id| projection.id(id));
    assert_eq!(projected(&consumer, toggle_id), Some(Toggled::False));
    assert_eq!(projected(&consumer, plain_id), None);
    assert_eq!(projected(&consumer, checked_id), Some(Toggled::True));
    assert_eq!(projected(&consumer, mixed_id), Some(Toggled::Mixed));
    for (pressed, expected) in [(Some(true), Some(Toggled::True)), (None, None)] {
        set_pressed(&mut tree, pressed);
        replay(&mut consumer, projection.update(&mut tree, root));
        assert_eq!(projected(&consumer, toggle_id), expected);
        assert_eq!(projected(&consumer, plain_id), None);
    }
}

#[test]
fn table_columns_follow_intermediate_roles_and_child_order_incrementally() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let table = box_node(&mut tree, Some(root));
    let group = box_node(&mut tree, Some(table));
    let nested = box_node(&mut tree, Some(group));
    let narrow = box_node(&mut tree, Some(group));
    let wide = box_node(&mut tree, Some(nested));
    let set = |tree: &mut UiTree, node, role, columns| {
        let mut semantic = SemanticsNode::new(role);
        semantic.size_of_set = columns;
        tree.node_mut(node)
            .unwrap()
            .set_semantics(Some(semantic))
            .unwrap();
    };
    set(&mut tree, table, R::Table, None);
    set(&mut tree, wide, R::Row, Some(5));
    set(&mut tree, narrow, R::Row, Some(2));
    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = Tree::new(projection.update(&mut tree, root), true);
    let columns = |consumer: &Tree, table_id| {
        consumer
            .state()
            .node_by_tree_local_id(table_id, TreeId::ROOT)
            .unwrap()
            .data()
            .column_count()
    };
    assert_eq!(columns(&consumer, projection.id(table)), Some(5));

    for (role, order, expected) in [
        (R::Grid, [nested, narrow], 2),
        (R::Box, [nested, narrow], 5),
        (R::Box, [narrow, nested], 2),
    ] {
        set(&mut tree, nested, role, None);
        tree.reorder_children(group, &order).unwrap();
        replay(&mut consumer, projection.update(&mut tree, root));
        let mut fresh = Projection::new(TreeId::ROOT);
        let snapshot = Tree::new(fresh.update(&mut tree, root), true);
        assert_eq!(
            columns(&consumer, projection.id(table)),
            columns(&snapshot, fresh.id(table))
        );
        assert_eq!(columns(&consumer, projection.id(table)), Some(expected));
    }
}

#[test]
fn editable_combo_box_replays_native_text_edits_and_notifies_its_controller() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let trigger = box_node(&mut tree, Some(root));
    let editor = tree
        .spawn_child(
            root,
            NodeKind::Text("initial".into()),
            NodeStyle::default().with(|style| style.focus_mode = fret_core::FocusMode::All),
        )
        .unwrap();
    for id in [trigger, editor] {
        tree.node_mut(id)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(R::ComboBox)))
            .unwrap();
    }
    tree.set_text_input(editor, Some(Default::default()));
    assert!(tree.set_focus_in(root, editor));
    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = Tree::new(projection.update(&mut tree, root), true);
    let check = |projection: &Projection, consumer: &Tree, value| {
        let get = |id| {
            consumer
                .state()
                .node_by_tree_local_id(projection.id(id), TreeId::ROOT)
                .unwrap()
        };
        assert_eq!(get(trigger).role(), Role::ComboBox);
        assert_eq!(get(editor).role(), Role::EditableComboBox);
        assert_eq!(get(editor).raw_value(), Some(value));
        assert!(get(editor).data().supports_action(Action::SetValue));
        assert!(
            get(editor)
                .data()
                .supports_action(Action::ReplaceSelectedText)
        );
    };
    check(&projection, &consumer, "initial");

    for (action, value, expected) in [
        (Action::SetValue, "abc", "abc"),
        (Action::ReplaceSelectedText, "z", "azc"),
    ] {
        if action == Action::ReplaceSelectedText {
            assert!(tree.set_text_selection_utf16(editor, [1, 2]));
            replay(&mut consumer, projection.update(&mut tree, root));
        }
        let expected_notification =
            fret_core::semantics::SemanticActionRequest::new(&tree, editor, A::EDIT_TEXT, None);
        assert_eq!(
            projection.act(
                &mut tree,
                editor,
                action,
                Some(ActionData::Value(value.into())),
            ),
            ActionResult::Widget(expected_notification)
        );
        replay(&mut consumer, projection.update(&mut tree, root));
        check(&projection, &consumer, expected);
    }
}

#[test]
fn editable_spin_button_preserves_explicit_value_text_and_numeric_value() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let editor = tree
        .spawn_child(root, NodeKind::Text("12".into()), NodeStyle::default())
        .unwrap();
    tree.set_text_input(editor, Some(Default::default()));
    let set_valuetext = |tree: &mut UiTree, value: Option<&str>| {
        tree.node_mut(editor)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(R::SpinButton).with(|sem| {
                sem.numeric = Some(fret_core::semantics::SemanticsNumeric {
                    value: 12.0,
                    min: 0.0,
                    max: 24.0,
                    step: 1.0,
                });
                sem.properties_mut().valuetext = value.map(Into::into);
            })))
            .unwrap();
    };
    set_valuetext(&mut tree, Some("12 hours"));
    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = Tree::new(projection.update(&mut tree, root), true);
    let editor_id = projection.id(editor);
    let check = |consumer: &Tree, value| {
        let node = consumer
            .state()
            .node_by_tree_local_id(editor_id, TreeId::ROOT)
            .unwrap();
        assert_eq!(node.role(), Role::SpinButton);
        assert_eq!(node.raw_value(), Some(value));
        assert_eq!(node.numeric_value(), Some(12.0));
    };
    check(&consumer, "12 hours");

    set_valuetext(&mut tree, None);
    replay(&mut consumer, projection.update(&mut tree, root));
    check(&consumer, "12");
}

#[test]
fn flat_tree_item_keeps_model_metadata_and_rejects_a_recycled_disclosure_id() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let row = box_node(&mut tree, Some(root));
    let bind = |tree: &mut UiTree, level, position, size, open| {
        tree.node_mut(row)
            .unwrap()
            .set_semantics(Some(SemanticsNode::new(R::TreeItem).with(|sem| {
                sem.level = Some(level);
                sem.position_in_set = Some(position);
                sem.size_of_set = Some(size);
                (sem.flags, sem.actions) = if open {
                    (F::EXPANDED, A::COLLAPSE)
                } else {
                    (F::COLLAPSED, A::EXPAND)
                };
            })))
            .unwrap();
    };
    bind(&mut tree, 3, 2, 5, false);
    let mut projection = Projection::new(TreeId::ROOT);
    let mut consumer = Tree::new(projection.update(&mut tree, root), true);
    let old_id = projection.id(row);
    fn get(consumer: &Tree, id: AccessId) -> Option<NodeRef<'_>> {
        consumer.state().node_by_tree_local_id(id, TreeId::ROOT)
    }
    let (target_node, target_tree) = {
        let row = get(&consumer, old_id).unwrap();
        assert_eq!(row.role(), Role::TreeItem);
        assert_eq!(row.level(), Some(3));
        assert_eq!(row.position_in_set(), Some(1));
        assert_eq!(row.size_of_set(), Some(5));
        assert_eq!(row.data().is_expanded(), Some(false));
        assert!(row.data().supports_action(Action::Expand));
        row.locate()
    };
    let request = ActionRequest {
        action: Action::Expand,
        target_node,
        target_tree,
        data: None,
    };
    assert!(matches!(
        projection.bridge.action(&mut tree, request.clone()),
        ActionResult::Widget(request) if request.target == row && request.action == A::EXPAND
    ));

    tree.retire_occupant(row).unwrap();
    bind(&mut tree, 0, 1, 2, true);
    assert_eq!(
        projection.bridge.action(&mut tree, request.clone()),
        ActionResult::Ignored
    );
    consumer.update_and_process_changes(projection.update(&mut tree, root), &mut IgnoreChanges);
    assert!(get(&consumer, old_id).is_none());
    let new_id = projection.id(row);
    let published = get(&consumer, new_id).unwrap();
    assert_eq!(published.level(), Some(0));
    assert_eq!(published.position_in_set(), Some(0));
    assert_eq!(published.size_of_set(), Some(2));
    assert_eq!(published.data().is_expanded(), Some(true));
    assert!(published.data().supports_action(Action::Collapse));
    assert_eq!(
        projection.bridge.action(&mut tree, request),
        ActionResult::Ignored
    );
}

#[test]
fn tree_grid_exposes_rows_and_distinct_visible_column_labels() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let mut add = |parent, sem| {
        let id = box_node(&mut tree, Some(parent));
        tree.node_mut(id).unwrap().set_semantics(Some(sem)).unwrap();
        id
    };
    let grid = add(
        root,
        SemanticsNode::new(R::Table).with(|s| {
            s.tree_grid = true;
            s.size_of_set = Some(100000);
            s.properties_mut().column_count = Some(3);
        }),
    );
    let wrapper = add(grid, SemanticsNode::new(R::Box));
    let outer = add(
        wrapper,
        SemanticsNode::new(R::ColumnHeader).with(|s| {
            s.col_span = Some(3);
            s.row_span = Some(2);
        }),
    );
    let leaf = add(grid, SemanticsNode::new(R::ColumnHeader));
    let group = add(
        grid,
        SemanticsNode::new(R::Row).with(|s| {
            s.level = Some(0);
            s.flags.insert(F::EXPANDED);
        }),
    );
    let row = add(
        grid,
        SemanticsNode::new(R::Row).with(|s| {
            s.level = Some(1);
            s.row_parent = Some(group);
            s.position_in_set = Some(42);
        }),
    );
    let cell = add(
        row,
        SemanticsNode::new(R::Cell).with(|s| {
            s.position_in_set = Some(2);
            s.set_column_header_targets([outer, leaf, outer, leaf]);
        }),
    );
    let mut projection = Projection::new(TreeId::ROOT);
    let initial = projection.update(&mut tree, root);
    let get = |id| node(&initial, projection.id(id));
    assert_eq!(get(outer).column_span(), Some(3));
    assert_eq!(get(outer).row_span(), Some(2));
    assert_eq!(get(grid).role(), Role::TreeGrid);
    assert_eq!(get(grid).row_count(), Some(100000));
    assert_eq!(get(grid).column_count(), Some(3));
    assert_eq!(get(row).level(), Some(1));
    assert_eq!(get(row).row_index(), Some(41));
    assert_eq!(get(group).is_expanded(), Some(true));
    assert_eq!(get(row).member_of(), Some(projection.id(group)));
    assert_eq!(get(cell).column_index(), Some(1));
    assert_eq!(
        get(cell).labelled_by(),
        [projection.id(outer), projection.id(leaf)]
    );
    tree.set_aria_hidden(outer, true);
    let delta = projection.update(&mut tree, root);
    assert_eq!(
        node(&delta, projection.id(cell)).labelled_by(),
        [projection.id(leaf)]
    );
    assert!(!delta.nodes.iter().any(|(id, _)| *id == projection.id(row)));
    tree.set_aria_hidden(outer, false);
    projection.update(&mut tree, root);
    tree.set_aria_hidden(wrapper, true);
    assert_eq!(
        tree.semantic_node(cell)
            .unwrap()
            .column_header_targets()
            .collect::<Vec<_>>(),
        [leaf]
    );
    let delta = projection.update(&mut tree, root);
    assert_eq!(
        node(&delta, projection.id(cell)).labelled_by(),
        [projection.id(leaf)]
    );
}

#[test]
fn password_recovers_controller_and_feedback_relations_after_privacy_changes() {
    let mut tree = UiTree::new();
    let root = box_node(&mut tree, None);
    let password = box_node(&mut tree, Some(root));
    let label = box_node(&mut tree, Some(root));
    tree.node_mut(password)
        .unwrap()
        .set_semantics(Some(
            SemanticsNode::new(R::TextInput).with(|s| s.flags = F::SECRET),
        ))
        .unwrap();
    tree.set_control_semantics(
        password,
        Some(ControlSemantics {
            role: R::TextInput,
            labelled_by: Some(label),
            ..Default::default()
        }),
    );
    tree.set_control_semantic_feedback(
        password,
        Some(ControlSemantics {
            additional_descriptions: [label].into_iter().collect(),
            ..Default::default()
        }),
    );
    let mut projection = Projection::new(TreeId::ROOT);
    for hidden in [true, false, true, false] {
        tree.node_mut(label)
            .unwrap()
            .set_semantics(Some(
                SemanticsNode::default().with(|s| s.flags.set(F::AGENT_HIDDEN, hidden)),
            ))
            .unwrap();
        let update = projection.update(&mut tree, root);
        let field = node(&update, projection.id(password));
        let expected = (!hidden).then(|| projection.id(label));
        assert_eq!(field.labelled_by(), expected.as_slice());
        assert_eq!(field.described_by(), expected.as_slice());
    }
}
