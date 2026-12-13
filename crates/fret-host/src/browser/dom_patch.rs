use std::collections::HashMap;

use fret_core::{
    NodeId,
    semantics::{
        HasPopup, SemanticsActions as Actions, SemanticsFlags as Flags, SemanticsNode,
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
    ids: &HashMap<NodeId, String>,
    children: &[String],
    mut apply: impl FnMut(&str, Option<&str>) -> Result<(), E>,
) -> Result<(), E> {
    let role = semantic.and_then(|semantic| match semantic.role {
        Role::Auto | Role::Box | Role::Custom | Role::Text => None,
        Role::MultilineTextInput => Some("textbox"),
        Role::ScrollView | Role::Viewport => Some("group"),
        Role::Splitter => Some("separator"),
        role => Role::AUTHORED_NAMES
            .iter()
            .copied()
            .find(|name| Role::from_name(name) == Some(role)),
    });
    let flags = semantic.map_or_else(Flags::empty, |semantic| semantic.flags);
    let flag = |flag| flags.contains(flag).then_some("true");
    let toggle = |value| {
        if flags.contains(Flags::MIXED) {
            "mixed"
        } else {
            boolean(value)
        }
    };
    let checked = semantic
        .filter(|semantic| {
            matches!(
                semantic.role,
                Role::CheckBox
                    | Role::RadioButton
                    | Role::Switch
                    | Role::MenuItemCheckBox
                    | Role::MenuItemRadio
            )
        })
        .map(|_| toggle(flags.contains(Flags::CHECKED)));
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
            flags.intersects(Flags::EXPANDED | Flags::COLLAPSED)
                || semantic
                    .actions
                    .intersects(Actions::EXPAND | Actions::COLLAPSE)
        })
        .map(|_| boolean(flags.contains(Flags::EXPANDED)));
    let numeric = semantic
        .and_then(|semantic| semantic.numeric)
        .filter(|value| value.is_valid());
    let value = numeric.map(|n| n.value.to_string());
    let min = numeric.map(|n| n.min.to_string());
    let max = numeric.map(|n| n.max.to_string());
    let properties = semantic.and_then(|semantic| semantic.properties.as_deref());
    let position = semantic
        .and_then(|semantic| semantic.position_in_set)
        .map(|n| n.to_string());
    let size = semantic
        .and_then(|semantic| semantic.size_of_set)
        .map(|n| n.to_string());
    let target = |id: NodeId| ids.get(&id).map(String::as_str);
    let active = semantic.and_then(|semantic| target(semantic.active_descendant?));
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
    for (name, value) in [
        ("role", role),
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
            properties.and_then(|props| props.valuetext.as_deref()),
        ),
        ("aria-activedescendant", active),
        (
            "aria-controls",
            controls.as_deref().filter(|controls| !controls.is_empty()),
        ),
        ("aria-haspopup", popup),
        ("aria-posinset", position.as_deref()),
        ("aria-setsize", size.as_deref()),
        ("aria-modal", flag(Flags::MODAL)),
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

    use fret_core::{FocusMode, NodeKind, NodeStyle, UiTree, semantics::SemanticsNumeric};
    use fret_data::{ValueKey, patch::VirtualItemKey};

    use super::super::{AriaId, AriaProjector};
    use super::*;

    #[derive(Default)]
    struct Attributes(HashMap<String, String>);

    impl Attributes {
        fn apply(&mut self, semantic: Option<&SemanticsNode>, ids: &HashMap<NodeId, String>) {
            attributes(
                semantic,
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
    fn checked_and_pressed_publish_all_three_states_and_clear_on_role_change() {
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
            for (flags, expected) in [
                (Flags::empty(), "false"),
                (Flags::CHECKED, "true"),
                (Flags::CHECKED | Flags::MIXED, "mixed"),
            ] {
                semantic.flags = flags;
                dom.apply(Some(&semantic), &ids);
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
        let project = |tree: &UiTree, key: u64| {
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
        let project = |tree: &UiTree| {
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
            order(&initial)
                .map(|node| node.target.node)
                .collect::<Vec<_>>(),
        );
        assert_eq!(*dom.borrow(), [root, first, editor, last]);

        tree.reorder_children(root, &[last, editor, first]).unwrap();
        let current = project(&tree);
        let moves = Cell::new(0);
        let reconcile = || {
            reconcile_order(
                order(&current).map(|node| node.target.node),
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
}
