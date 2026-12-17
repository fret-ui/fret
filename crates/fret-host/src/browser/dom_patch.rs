use std::collections::HashMap;

use fret_core::{
    NodeId,
    semantics::{
        HasPopup, LiveRegion, SemanticsActions as Actions, SemanticsFlags as Flags, SemanticsNode,
        SemanticsRole as Role,
    },
};

use super::{AriaNode, AriaProjection};

pub(in crate::browser) fn order(
    projection: &AriaProjection,
) -> impl DoubleEndedIterator<Item = &AriaNode> {
    let (before, after) = projection
        .nodes
        .split_at(projection.ime_proxy_index.min(projection.nodes.len()));
    before.iter().chain(&projection.ime_proxy).chain(after)
}

/// Places keyboard stops in Core's sequential order while preserving the positions
/// of the other semantic elements. The browser's Tab order then follows DOM order.
pub(in crate::browser) fn tab_order(projection: &AriaProjection) -> Vec<&AriaNode> {
    let mut nodes: Vec<_> = order(projection).collect();
    let mut stops: Vec<_> = nodes
        .iter()
        .copied()
        .filter(|node| node.tab_order.is_some())
        .collect();
    stops.sort_unstable_by_key(|node| node.tab_order);
    for (slot, stop) in nodes
        .iter_mut()
        .filter(|node| node.tab_order.is_some())
        .zip(stops)
    {
        *slot = stop;
    }
    nodes
}

/// Place each element before its successor. The focused element stays attached while its
/// siblings move around it, so reordering does not interrupt native focus or composition.
pub(in crate::browser) fn reconcile_order<T: PartialEq, E>(
    order: impl DoubleEndedIterator<Item = T>,
    focused: Option<&T>,
    mut is_placed: impl FnMut(&T, Option<&T>) -> bool,
    mut insert_before: impl FnMut(&T, Option<&T>) -> Result<(), E>,
) -> Result<(), E> {
    let mut next = None;
    for element in order.rev() {
        if focused != Some(&element) && !is_placed(&element, next.as_ref()) {
            insert_before(&element, next.as_ref())?;
        }
        next = Some(element);
    }
    Ok(())
}

fn boolean(value: bool) -> &'static str {
    if value { "true" } else { "false" }
}

fn relation_ids(nodes: impl Iterator<Item = NodeId>, ids: &HashMap<NodeId, String>) -> String {
    let mut result = String::new();
    for id in nodes.filter_map(|node| ids.get(&node)) {
        if !result.is_empty() {
            result.push(' ');
        }
        result.push_str(id);
    }
    result
}

/// Emits a complete patch, including removals for values absent on the current occupant.
pub(in crate::browser) fn attributes<E>(
    semantic: Option<&SemanticsNode>,
    surface_modal: bool,
    ids: &HashMap<NodeId, String>,
    children: &[String],
    mut apply: impl FnMut(&str, Option<&str>) -> Result<(), E>,
) -> Result<(), E> {
    let flags = semantic.map_or_else(Flags::empty, |semantic| semantic.flags);
    let role = semantic.map(|semantic| match semantic.role {
        Role::Auto | Role::Box if flags.contains(Flags::MODAL) => Role::Dialog,
        Role::MultilineTextInput => Role::TextInput,
        Role::ScrollView | Role::Viewport => Role::Group,
        Role::Splitter => Role::Separator,
        role => role,
    });
    let role_name = match role {
        None | Some(Role::Auto | Role::Box | Role::Custom | Role::Text) => None,
        Some(Role::SearchBox) => Some("searchbox"),
        Some(role) => Role::AUTHORED_NAMES
            .iter()
            .copied()
            .find(|name| Role::from_name(name) == Some(role)),
    };
    let flag = |flag| flags.contains(flag).then_some("true");
    let toggle = |value| {
        if flags.contains(Flags::MIXED) {
            "mixed"
        } else {
            boolean(value)
        }
    };
    let is_checked = flags.contains(Flags::CHECKED);
    let checked = match role {
        Some(Role::CheckBox | Role::MenuItemCheckBox) => Some(toggle(is_checked)),
        Some(Role::RadioButton | Role::MenuItemRadio | Role::Switch) => Some(boolean(is_checked)),
        _ => None,
    };
    let pressed = semantic
        .filter(|semantic| semantic.role == Role::Button)
        .and_then(|semantic| {
            semantic
                .pressed
                .or_else(|| flags.contains(Flags::MIXED).then_some(false))
        })
        .map(toggle);
    let expanded = semantic
        .filter(|semantic| {
            matches!(
                role,
                Some(
                    Role::Button
                        | Role::CheckBox
                        | Role::ComboBox
                        | Role::ColumnHeader
                        | Role::GridCell
                        | Role::Link
                        | Role::ListBox
                        | Role::MenuItem
                        | Role::MenuItemCheckBox
                        | Role::MenuItemRadio
                        | Role::Row
                        | Role::Switch
                        | Role::Tab
                        | Role::TreeItem
                )
            ) && (flags.intersects(Flags::EXPANDED | Flags::COLLAPSED)
                || semantic
                    .actions
                    .intersects(Actions::EXPAND | Actions::COLLAPSE))
        })
        .map(|_| boolean(flags.contains(Flags::EXPANDED)));
    let range = semantic.filter(|_| match role {
        Some(
            Role::Meter
            | Role::ProgressIndicator
            | Role::ScrollBar
            | Role::Slider
            | Role::SpinButton,
        ) => true,
        Some(Role::Separator) => flags.contains(Flags::FOCUSABLE),
        _ => false,
    });
    let numeric = range
        .and_then(|semantic| semantic.numeric)
        .filter(|value| value.is_valid());
    let value = numeric.map(|n| n.value.to_string());
    let min = numeric.map(|n| n.min.to_string());
    let max = numeric.map(|n| n.max.to_string());
    let properties = semantic.and_then(|semantic| semantic.properties.as_deref());
    let collection_item = semantic.filter(|_| {
        matches!(
            role,
            Some(
                Role::ListItem
                    | Role::MenuItem
                    | Role::MenuItemCheckBox
                    | Role::MenuItemRadio
                    | Role::Option
                    | Role::RadioButton
                    | Role::Row
                    | Role::Tab
                    | Role::TreeItem
            )
        )
    });
    let position = collection_item
        .and_then(|semantic| semantic.position_in_set)
        .map(|n| n.to_string());
    let size = collection_item
        .and_then(|semantic| semantic.size_of_set)
        .map(|n| n.to_string());
    let target = |id: NodeId| ids.get(&id).map(String::as_str);
    let active = semantic
        .filter(|_| {
            matches!(
                role,
                Some(
                    Role::ComboBox
                        | Role::Grid
                        | Role::Group
                        | Role::ListBox
                        | Role::Menu
                        | Role::MenuBar
                        | Role::RadioGroup
                        | Role::Row
                        | Role::Tabs
                        | Role::TextInput
                        | Role::Toolbar
                        | Role::Tree
                )
            )
        })
        .and_then(|semantic| target(semantic.active_descendant?));
    let modal = matches!(role, Some(Role::Dialog | Role::AlertDialog)) && surface_modal;
    let label = semantic.map(|semantic| relation_ids(semantic.labelled_by_targets(), ids));
    let description = semantic.map(|semantic| relation_ids(semantic.described_by_targets(), ids));
    let controls = semantic.map(|semantic| relation_ids(semantic.controls.iter().copied(), ids));
    let popup = semantic
        .and_then(|semantic| semantic.has_popup)
        .map(|popup| match popup {
            HasPopup::Menu => "menu",
            HasPopup::ListBox => "listbox",
            HasPopup::Tree => "tree",
            HasPopup::Grid => "grid",
            HasPopup::Dialog => "dialog",
        });
    let owns = (!children.is_empty()).then(|| children.join(" "));
    let live = semantic
        .and_then(|node| node.live)
        .map(|priority| match priority {
            LiveRegion::Polite => "polite",
            LiveRegion::Assertive => "assertive",
            LiveRegion::Off => "off",
        });
    for (name, value) in [
        ("role", role_name),
        ("aria-live", live),
        (
            "aria-label",
            semantic.and_then(|semantic| semantic.label.as_deref()),
        ),
        (
            "aria-description",
            semantic.and_then(|semantic| semantic.description.as_deref()),
        ),
        (
            "aria-labelledby",
            label.as_deref().filter(|label| !label.is_empty()),
        ),
        (
            "aria-describedby",
            description
                .as_deref()
                .filter(|description| !description.is_empty()),
        ),
        (
            "aria-multiline",
            semantic
                .filter(|semantic| semantic.role == Role::MultilineTextInput)
                .map(|_| "true"),
        ),
        ("aria-disabled", flag(Flags::DISABLED)),
        ("aria-readonly", flag(Flags::READ_ONLY)),
        ("aria-invalid", flag(Flags::INVALID)),
        (
            "aria-errormessage",
            properties.and_then(|p| target(p.error_message?)),
        ),
        ("aria-selected", flag(Flags::SELECTED)),
        (
            "aria-required",
            properties.and_then(|props| props.required).map(boolean),
        ),
        ("aria-checked", checked),
        ("aria-pressed", pressed),
        ("aria-expanded", expanded),
        ("aria-valuenow", value.as_deref()),
        ("aria-valuemin", min.as_deref()),
        ("aria-valuemax", max.as_deref()),
        (
            "aria-valuetext",
            range.and_then(|semantic| semantic.properties.as_deref()?.valuetext.as_deref()),
        ),
        ("aria-activedescendant", active),
        (
            "aria-controls",
            controls.as_deref().filter(|controls| !controls.is_empty()),
        ),
        ("aria-haspopup", popup),
        ("aria-posinset", position.as_deref()),
        ("aria-setsize", size.as_deref()),
        ("aria-modal", modal.then_some("true")),
        ("aria-owns", owns.as_deref()),
    ] {
        apply(name, value)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        convert::Infallible,
    };

    use fret_base::BaseRuntime;
    use fret_core::{
        FocusMode, NodeKind, NodeStyle, PseudoState, SeatId, UiTree,
        behaviors::{FocusScope, Layer, LayerKind, NavTarget},
        semantics::SemanticsNumeric,
    };
    use fret_data::{DataStore, ValueKey, patch::VirtualItemKey};

    use super::super::{AriaId, AriaProjector};
    use super::*;

    #[derive(Default)]
    struct Attributes(HashMap<String, String>);

    impl Attributes {
        fn apply(&mut self, semantic: Option<&SemanticsNode>, ids: &HashMap<NodeId, String>) {
            self.apply_with_scope(
                semantic,
                semantic.is_some_and(|node| node.flags.contains(Flags::MODAL)),
                ids,
            );
        }

        fn apply_with_scope(
            &mut self,
            semantic: Option<&SemanticsNode>,
            surface_modal: bool,
            ids: &HashMap<NodeId, String>,
        ) {
            attributes(
                semantic,
                surface_modal,
                ids,
                &[],
                |name, value| -> Result<(), Infallible> {
                    if let Some(value) = value {
                        self.0.insert(name.into(), value.into());
                    } else {
                        self.0.remove(name);
                    }
                    Ok(())
                },
            )
            .unwrap();
        }

        fn get(&self, name: &str) -> Option<&str> {
            self.0.get(name).map(String::as_str)
        }
    }

    #[test]
    fn searchbox_error_follows_live_dom_ids_and_is_removed_on_clear() {
        let mut tree = UiTree::new();
        let error = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut dom = Attributes::default();
        let mut search = SemanticsNode::new(Role::SearchBox);
        dom.apply(Some(&search), &HashMap::new());
        assert_eq!(dom.get("role"), Some("searchbox"));
        assert_eq!(dom.get("aria-errormessage"), None);
        for id in ["error-1", "error-2"] {
            let ids = HashMap::from([(error, id.to_owned())]);
            search.properties_mut().error_message = Some(error);
            dom.apply(Some(&search), &ids);
            assert_eq!(dom.get("aria-errormessage"), Some(id));
            dom.apply(Some(&search), &HashMap::new());
            assert_eq!(dom.get("aria-errormessage"), None);
            dom.apply(Some(&search), &ids);
            search.properties = None;
            dom.apply(Some(&search), &ids);
            assert_eq!(dom.get("aria-errormessage"), None);
        }
        dom.apply(None, &HashMap::new());
        assert_eq!(dom.get("role"), None);
    }

    #[test]
    fn only_the_surface_wide_dialog_advertises_aria_modal() {
        use std::sync::Arc;

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let panel = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let inside = tree
            .spawn_child(
                panel,
                NodeKind::Text("Panel content".into()),
                NodeStyle::default(),
            )
            .unwrap();
        let outside = tree
            .spawn_child(
                root,
                NodeKind::Text("Sibling mount".into()),
                NodeStyle::default(),
            )
            .unwrap();
        let local = tree
            .spawn_child(panel, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let global = tree.spawn(NodeKind::Box, NodeStyle::default());
        let lifetime = Arc::new(());
        tree.set_mount_interaction_limits(panel, Arc::downgrade(&lifetime), 1, 1)
            .unwrap();
        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root,
            Layer::new(local, LayerKind::Modal),
        ))
        .unwrap();
        let mut projector = AriaProjector::default();
        projector.activate();
        let mut dom = Attributes::default();
        for (dialog, surface_wide) in [(local, false), (global, true)] {
            if surface_wide {
                assert!(tree.close_layer(local));
                tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
                    root,
                    Layer::new(global, LayerKind::Modal),
                ))
                .unwrap();
            }
            assert_eq!(tree.modal_allows(root, outside), !surface_wide);
            let projection = projector.project(&tree, root, Default::default(), None, |_| None);
            assert!(
                !projection
                    .nodes
                    .iter()
                    .any(|node| node.target.node == inside)
            );
            assert_eq!(
                projection
                    .nodes
                    .iter()
                    .any(|node| node.target.node == outside),
                !surface_wide
            );
            let node = projection
                .nodes
                .iter()
                .find(|node| node.target.node == dialog)
                .unwrap();
            assert!(node.semantics.flags.contains(Flags::MODAL));
            dom.apply_with_scope(Some(&node.semantics), node.surface_modal, &HashMap::new());
            assert_eq!(dom.get("role"), Some("dialog"));
            assert_eq!(dom.get("aria-modal"), surface_wide.then_some("true"));
        }
    }

    #[test]
    fn checked_is_tristate_only_for_checkbox_roles_and_pressed_stays_tristate() {
        let mut dom = Attributes::default();
        let ids = HashMap::new();
        for role in [
            Role::CheckBox,
            Role::Switch,
            Role::MenuItemCheckBox,
            Role::MenuItemRadio,
            Role::RadioButton,
        ] {
            let mut semantic = SemanticsNode::new(role);
            for (flags, binary) in [
                (Flags::empty(), "false"),
                (Flags::CHECKED, "true"),
                (Flags::MIXED, "false"),
                (Flags::CHECKED | Flags::MIXED, "true"),
            ] {
                semantic.flags = flags;
                dom.apply(Some(&semantic), &ids);
                let expected = if flags.contains(Flags::MIXED)
                    && matches!(role, Role::CheckBox | Role::MenuItemCheckBox)
                {
                    "mixed"
                } else {
                    binary
                };
                assert_eq!(dom.get("aria-checked"), Some(expected));
                assert_eq!(dom.get("aria-pressed"), None);
            }
        }
        let mut semantic = SemanticsNode::new(Role::Button);
        for (pressed, flags, expected) in [
            (Some(true), Flags::empty(), Some("true")),
            (Some(false), Flags::empty(), Some("false")),
            (Some(false), Flags::MIXED, Some("mixed")),
            (None, Flags::empty(), None),
        ] {
            semantic.pressed = pressed;
            semantic.flags = flags;
            dom.apply(Some(&semantic), &ids);
            assert_eq!(dom.get("aria-pressed"), expected);
            assert_eq!(dom.get("aria-checked"), None);
        }
    }

    #[test]
    fn role_changes_remove_attributes_even_when_semantic_fields_are_retained() {
        let mut tree = UiTree::new();
        let child = tree.spawn(NodeKind::Box, NodeStyle::default());
        let ids = HashMap::from([(child, "child".into())]);
        let mut dom = Attributes::default();
        let mut semantic = SemanticsNode::new(Role::Box).with(|semantic| {
            semantic.flags = Flags::EXPANDED | Flags::MODAL;
            semantic.active_descendant = Some(child);
            semantic.position_in_set = Some(1);
            semantic.size_of_set = Some(5);
            semantic.numeric = Some(SemanticsNumeric {
                value: 1.0,
                min: 0.0,
                max: 4.0,
                step: 1.0,
            });
            semantic.properties_mut().valuetext = Some("one".into());
        });
        for (role, expected) in [
            (
                Role::ComboBox,
                &["aria-expanded", "aria-activedescendant"][..],
            ),
            (
                Role::TreeItem,
                &["aria-expanded", "aria-posinset", "aria-setsize"],
            ),
            (
                Role::Slider,
                &[
                    "aria-valuenow",
                    "aria-valuemin",
                    "aria-valuemax",
                    "aria-valuetext",
                ],
            ),
            (Role::Dialog, &["aria-modal"]),
            (Role::Text, &[]),
        ] {
            semantic.role = role;
            dom.apply(Some(&semantic), &ids);
            for attr in [
                "aria-expanded",
                "aria-activedescendant",
                "aria-posinset",
                "aria-setsize",
                "aria-valuenow",
                "aria-valuemin",
                "aria-valuemax",
                "aria-valuetext",
                "aria-modal",
            ] {
                assert_eq!(
                    dom.get(attr).is_some(),
                    expected.contains(&attr),
                    "{role:?}: {attr}"
                );
            }
        }
    }

    #[test]
    fn box_projects_a_dialog_only_while_its_modal_layer_is_active() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let panel = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let ids = HashMap::new();
        let mut dom = Attributes::default();
        dom.apply(tree.semantic_node(panel).as_ref(), &ids);
        assert_eq!(dom.get("role"), None);
        assert_eq!(dom.get("aria-modal"), None);

        tree.open_presentation(fret_core::behaviors::OpenPresentation::surface(
            root,
            Layer::new(panel, LayerKind::Modal),
        ))
        .unwrap();
        let mut semantic = tree.semantic_node(panel).unwrap();
        assert_eq!(semantic.role, Role::Box);
        for role in [Role::Auto, Role::Box] {
            semantic.role = role;
            dom.apply(Some(&semantic), &ids);
            assert_eq!(dom.get("role"), Some("dialog"));
            assert_eq!(dom.get("aria-modal"), Some("true"));
        }

        tree.unregister_layer(panel);
        let ordinary = tree.semantic_node(panel).unwrap();
        dom.apply(Some(&ordinary), &ids);
        assert_eq!(dom.get("role"), None);
        assert_eq!(dom.get("aria-modal"), None);
    }

    #[test]
    fn expansion_range_and_modal_attributes_are_withdrawn_when_cleared() {
        let mut dom = Attributes::default();
        let ids = HashMap::new();
        for role in [Role::Button, Role::ComboBox, Role::TreeItem, Role::MenuItem] {
            let mut semantic = SemanticsNode::new(role);
            for (flags, actions, expected) in [
                (Flags::EXPANDED, Actions::COLLAPSE, Some("true")),
                (Flags::COLLAPSED, Actions::empty(), Some("false")),
                (Flags::empty(), Actions::EXPAND, Some("false")),
                (Flags::empty(), Actions::empty(), None),
            ] {
                semantic.flags = flags;
                semantic.actions = actions;
                dom.apply(Some(&semantic), &ids);
                assert_eq!(dom.get("aria-expanded"), expected);
            }
        }
        for role in [Role::Slider, Role::SpinButton, Role::ProgressIndicator] {
            let mut semantic = SemanticsNode::new(role);
            semantic.numeric = Some(SemanticsNumeric {
                value: 2.5,
                min: -1.0,
                max: 5.0,
                step: 0.5,
            });
            semantic.properties_mut().valuetext = Some("half".into());
            dom.apply(Some(&semantic), &ids);
            let range = [
                ("aria-valuenow", "2.5"),
                ("aria-valuemin", "-1"),
                ("aria-valuemax", "5"),
                ("aria-valuetext", "half"),
            ];
            for (key, value) in range {
                assert_eq!(dom.get(key), Some(value));
            }
            semantic.numeric = None;
            semantic.properties = None;
            dom.apply(Some(&semantic), &ids);
            for (key, _) in range {
                assert_eq!(dom.get(key), None);
            }
        }
        let mut semantic = SemanticsNode::new(Role::Dialog);
        semantic.flags.insert(Flags::MODAL);
        dom.apply(Some(&semantic), &ids);
        assert_eq!(dom.get("aria-modal"), Some("true"));
        semantic.flags.remove(Flags::MODAL);
        dom.apply(Some(&semantic), &ids);
        assert_eq!(dom.get("aria-modal"), None);
        dom.apply(None, &ids);
        assert!(dom.0.is_empty());
    }

    #[test]
    fn active_descendant_tracks_current_dom_ids_and_reused_items_clear_collection_state() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let first = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let second = tree
            .spawn_child(root, NodeKind::Box, NodeStyle::default())
            .unwrap();
        let mut owner = SemanticsNode::new(Role::ListBox);
        let mut owner_dom = Attributes::default();
        for (priority, expected) in [
            (Some(LiveRegion::Polite), Some("polite")),
            (Some(LiveRegion::Assertive), Some("assertive")),
            (Some(LiveRegion::Off), Some("off")),
            (None, None),
        ] {
            owner.live = priority;
            owner_dom.apply(Some(&owner), &HashMap::new());
            assert_eq!(owner_dom.get("aria-live"), expected);
        }
        let mut row_dom = Attributes::default();
        let mut ids = HashMap::from([(first, "item-1".into()), (second, "item-2".into())]);
        for (node, expected) in [(first, "item-1"), (second, "item-2")] {
            owner.active_descendant = Some(node);
            owner_dom.apply(Some(&owner), &ids);
            assert_eq!(owner_dom.get("aria-activedescendant"), Some(expected));
        }

        let set_row = |tree: &mut UiTree, position, size| {
            let row = SemanticsNode::new(Role::Option).with(|row| {
                row.position_in_set = position;
                row.size_of_set = size;
            });
            tree.node_mut(second)
                .unwrap()
                .set_semantics(Some(row))
                .unwrap();
        };
        let mut projector = AriaProjector::default();
        projector.activate();
        let mut project = |tree: &UiTree, key: u64| {
            projector.project(tree, root, Default::default(), None, |node| {
                (node == second).then_some((root, VirtualItemKey::Row(ValueKey::U64(key))))
            })
        };
        set_row(&mut tree, Some(57), Some(250));
        let old = project(&tree, 57);
        let row = old.nodes.last().unwrap();
        row_dom.apply(Some(&row.semantics), &ids);
        assert_eq!(row_dom.get("aria-posinset"), Some("57"));
        assert_eq!(row_dom.get("aria-setsize"), Some("250"));

        tree.retire_occupant(second).unwrap();
        set_row(&mut tree, None, None);
        let current = project(&tree, 58);
        let recycled = current.nodes.last().unwrap();
        assert_eq!(recycled.target.node, row.target.node);
        assert_ne!(recycled.target, row.target);
        assert_ne!(recycled.id, row.id);
        row_dom.apply(Some(&recycled.semantics), &ids);
        assert_eq!(row_dom.get("aria-posinset"), None);
        assert_eq!(row_dom.get("aria-setsize"), None);
        ids.insert(second, "item-3".into());
        owner_dom.apply(Some(&owner), &ids);
        assert_eq!(owner_dom.get("aria-activedescendant"), Some("item-3"));
        ids.remove(&second);
        owner_dom.apply(Some(&owner), &ids);
        assert_eq!(owner_dom.get("aria-activedescendant"), None);
        owner.active_descendant = None;
        ids.insert(second, "item-4".into());
        owner_dom.apply(Some(&owner), &ids);
        assert_eq!(owner_dom.get("aria-activedescendant"), None);
    }

    #[test]
    fn dom_tab_order_follows_retained_order_through_moves_and_the_ime_proxy() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let [first, editor, last] = std::array::from_fn(|_| {
            tree.spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.focus_mode = FocusMode::All;
                }),
            )
            .unwrap()
        });
        assert!(tree.set_focus_in(root, editor));
        let mut projector = AriaProjector::default();
        projector.activate();
        let mut project = |tree: &UiTree| {
            projector.project(
                tree,
                root,
                Default::default(),
                tree.occupant_id(editor),
                |_| None,
            )
        };
        let initial = project(&tree);
        assert_eq!(initial.focus, Some(AriaId::ImeProxy));
        let dom = RefCell::new(
            tab_order(&initial)
                .into_iter()
                .map(|node| node.target.node)
                .collect::<Vec<_>>(),
        );
        assert_eq!(*dom.borrow(), [root, first, editor, last]);

        tree.reorder_children(root, &[last, editor, first]).unwrap();
        let current = project(&tree);
        let moves = Cell::new(0);
        let reconcile = || {
            reconcile_order(
                tab_order(&current).into_iter().map(|node| node.target.node),
                Some(&editor),
                |node, next| {
                    let dom = dom.borrow();
                    dom.iter()
                        .position(|item| item == node)
                        .is_some_and(|index| dom.get(index + 1) == next)
                },
                |node, next| -> Result<(), Infallible> {
                    assert_ne!(*node, editor, "the focused editor must stay attached");
                    let mut dom = dom.borrow_mut();
                    dom.retain(|item| item != node);
                    let index = next
                        .and_then(|next| dom.iter().position(|item| item == next))
                        .unwrap_or(dom.len());
                    dom.insert(index, *node);
                    moves.set(moves.get() + 1);
                    Ok(())
                },
            )
            .unwrap()
        };
        reconcile();
        assert_eq!(*dom.borrow(), [root, last, editor, first]);
        assert_eq!(moves.get(), 2);
        reconcile();
        assert_eq!(moves.get(), 2);
    }

    #[test]
    fn dom_keeps_accessibility_focus_but_only_keyboard_stops_participate_in_tab() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let [accessible, programmatic, second, first] = [
            (FocusMode::Accessibility, None),
            (FocusMode::All, Some(-1)),
            (FocusMode::All, Some(2)),
            (FocusMode::All, Some(1)),
        ]
        .map(|(mode, index)| {
            tree.spawn_child(
                root,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.focus_mode = mode;
                    style.tab_index = index;
                }),
            )
            .unwrap()
        });
        let mut projector = AriaProjector::default();
        projector.activate();
        let projected = projector.project(&tree, root, Default::default(), None, |_| None);
        let order: Vec<_> = tab_order(&projected)
            .iter()
            .map(|node| (node.target.node, node.tab_index()))
            .collect();
        assert_eq!(
            order,
            [
                (root, -1),
                (accessible, -1),
                (programmatic, -1),
                (first, 0),
                (second, 0)
            ]
        );
        let mut controls = BaseRuntime::default();
        let mut store = DataStore::new();
        for node in [accessible, programmatic] {
            let target = projected
                .nodes
                .iter()
                .find(|item| item.target.node == node)
                .unwrap()
                .action_target;
            assert!(projector.focus_from_dom(&mut tree, &mut store, &mut controls, root, target));
            assert_eq!(tree.focused(), Some(node));
        }
        tree.clear_focus_for_seat(SeatId::PRIMARY);
        for stop in [first, second] {
            assert!(tree.tab_focus(root, false));
            assert_eq!(tree.focused(), Some(stop));
        }
    }

    #[test]
    fn projected_tab_stops_follow_roving_radio_and_forwarded_focus() {
        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut spawn = |parent, focus_mode| {
            tree.spawn_child(
                parent,
                NodeKind::Box,
                NodeStyle::default().with(|style| {
                    style.focus_mode = focus_mode;
                }),
            )
            .unwrap()
        };
        let scope = spawn(root, FocusMode::None);
        let wrapper = spawn(scope, FocusMode::All);
        let forwarded = spawn(wrapper, FocusMode::All);
        let other = spawn(scope, FocusMode::All);
        let radio = spawn(root, FocusMode::None);
        let unchecked = spawn(radio, FocusMode::All);
        let checked = spawn(radio, FocusMode::All);
        let after = spawn(root, FocusMode::All);
        tree.set_focus_scope(
            scope,
            Some(FocusScope {
                roving: true,
                tab_order: vec![wrapper, other],
                ..Default::default()
            }),
        );
        tree.set_forward_focus(wrapper, Some(NavTarget::Node(forwarded)));
        for (id, role) in [
            (radio, Role::RadioGroup),
            (unchecked, Role::RadioButton),
            (checked, Role::RadioButton),
        ] {
            tree.node_mut(id)
                .unwrap()
                .set_semantics(Some(SemanticsNode::new(role)))
                .unwrap();
        }
        tree.set_pseudo_state(checked, PseudoState::CHECKED, true);
        let mut projector = AriaProjector::default();
        projector.activate();
        let mut stops = |tree: &UiTree| {
            let projected = projector.project(tree, root, Default::default(), None, |_| None);
            tab_order(&projected)
                .into_iter()
                .filter(|node| node.tab_index() == 0)
                .map(|node| node.target.node)
                .collect::<Vec<_>>()
        };
        assert_eq!(stops(&tree), [forwarded, checked, after]);
        assert_eq!(tree.focused(), None);
        for stop in [forwarded, checked, after] {
            assert!(tree.tab_focus(root, false));
            assert_eq!(tree.focused(), Some(stop));
        }
        assert!(tree.set_focus_in(root, other));
        tree.set_pseudo_state(checked, PseudoState::CHECKED, false);
        assert_eq!(stops(&tree), [other, unchecked, after]);
    }
}
