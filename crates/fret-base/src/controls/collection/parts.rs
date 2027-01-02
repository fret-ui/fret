use crate::runtime::layers::interactive_modal_close;

use super::*;

#[derive(Debug, Default)]
pub(super) struct GroupParts {
    pub(super) label: Option<NodeId>,
    pub(super) separator: Option<NodeId>,
}

#[derive(Debug, Default)]
pub(super) struct CollectionParts {
    pub(super) input: Option<NodeId>,
    pub(super) anchor: Option<NodeId>,
    pub(super) trigger: Option<NodeId>,
    pub(super) clear: Option<NodeId>,
    pub(super) content: Option<NodeId>,
    pub(super) results: Option<NodeId>,
    pub(super) empty: Option<NodeId>,
    pub(super) value_label: Option<NodeId>,
    pub(super) close: Option<NodeId>,
    pub(super) create_option: Option<NodeId>,
    pub(super) create_label: Option<NodeId>,
    pub(super) authored_chips: bool,
    pub(super) chips: FxHashMap<RowKey, NodeId>,
    pub(super) chip_cursor: Option<(SeatId, RowKey)>,
    pub(super) groups: FxHashMap<NodeId, GroupParts>,
    pub(super) separators: FxHashSet<NodeId>,
    pub(super) separator_parents: FxHashSet<NodeId>,
    pub(super) visible_paths: FxHashMap<NodeId, bool>,
    pub(super) loading: Option<NodeId>,
    pub(super) failure: Option<NodeId>,
}

impl CollectionParts {
    fn index_groups(
        &mut self,
        tree: &UiTree,
        parts: impl Iterator<Item = (NodeId, PartId)> + Clone,
    ) {
        self.groups.clear();
        self.separators.clear();
        self.separator_parents.clear();
        self.groups.extend(
            parts.clone().filter_map(|(node, part)| {
                (part == GROUP).then_some((node, GroupParts::default()))
            }),
        );
        for (node, part) in parts.filter(|(_, part)| matches!(*part, GROUP_LABEL | GROUP_SEPARATOR))
        {
            if part == GROUP_LABEL {
                if let Some(group) = successors(tree.parent(node), |&node| tree.parent(node))
                    .find(|ancestor| self.groups.contains_key(ancestor))
                {
                    self.groups
                        .get_mut(&group)
                        .expect("indexed group")
                        .label
                        .get_or_insert(node);
                }
            } else if let Some(parent) = tree.parent(node) {
                if let Some(group) = self.groups.get_mut(&parent)
                    && tree.children(parent).first() == Some(&node)
                {
                    group.separator = Some(node);
                } else {
                    self.separators.insert(node);
                    self.separator_parents.insert(parent);
                }
            }
        }
    }
}

#[test]
fn nested_group_labels_follow_part_order_and_removal() {
    let mut tree = UiTree::new();
    let [outer, inner, first, last, nested] =
        std::array::from_fn(|_| tree.spawn(fret_core::NodeKind::Box, Default::default()));
    for (parent, child) in [
        (outer, inner),
        (outer, first),
        (outer, last),
        (inner, nested),
    ] {
        tree.append_child(parent, child).unwrap();
    }
    let groups = [(outer, GROUP), (inner, GROUP), (nested, GROUP_LABEL)];
    let mut parts = CollectionParts::default();
    for labels in [vec![first, last], vec![last, first], vec![]] {
        parts.index_groups(
            &tree,
            groups
                .into_iter()
                .chain(labels.iter().map(|&id| (id, GROUP_LABEL))),
        );
        assert_eq!(parts.groups[&outer].label, labels.first().copied());
        assert_eq!(parts.groups[&inner].label, Some(nested));
    }
}

impl BaseRuntime {
    pub(in crate::runtime) fn configure_collection_parts(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mount: &fret_data::runtime::MountedBundle,
        id: ControlId,
    ) {
        if let Some(request) = self
            .collection(id)
            .and_then(|collection| collection.open_request.as_ref())
            && let Some(receipt) = store.edit_settlement_for(request.root, request.origin.key)
        {
            self.settle_collection_open_request(
                tree,
                receipt.occupant(),
                receipt.tx(),
                receipt.outcome(),
            );
        }
        let open_port = self
            .collection(id)
            .filter(|collection| collection.popup())
            .map(|collection| {
                let root = self.controls[id].root;
                let spec = if collection.palette() {
                    PALETTE_OPEN
                } else {
                    VISIBILITY
                };
                let port = ValuePort::resolve_live(tree, store, mount, root, id, spec);
                let writer = port.writer_authority(store);
                (port, writer)
            });
        let control = &mut self.controls[id];
        let Behavior::Collection(collection) = &mut control.behavior else {
            return;
        };
        if collection.multi_combobox() && mount.has_controller_output(control.root, SELECTED_LABELS)
        {
            collection
                .selected_labels
                .get_or_insert_with(Default::default)
                .set_source(
                    mount
                        .active_prop(store, control.root, LOCAL_CHIP_ITEMS)
                        .unwrap_or_default(),
                );
        } else {
            collection.selected_labels = None;
        }
        let mut parts = CollectionParts {
            authored_chips: control
                .parts
                .iter()
                .any(|part| matches!(part.owner.part, CHIP | CHIP_REMOVE)),
            chip_cursor: collection.parts.chip_cursor.take(),
            ..Default::default()
        };
        for binding in &control.parts {
            let slot = match binding.owner.part {
                INPUT => &mut parts.input,
                ANCHOR => &mut parts.anchor,
                TRIGGER => &mut parts.trigger,
                CLEAR => &mut parts.clear,
                CONTENT => &mut parts.content,
                RESULTS => &mut parts.results,
                EMPTY => &mut parts.empty,
                LOADING => &mut parts.loading,
                FAILURE => &mut parts.failure,
                VALUE_LABEL => &mut parts.value_label,
                CLOSE => &mut parts.close,
                CREATE_OPTION => &mut parts.create_option,
                CREATE_LABEL => &mut parts.create_label,
                _ => continue,
            };
            slot.get_or_insert(binding.node);
        }
        parts.chips = std::mem::take(&mut collection.parts.chips);
        parts.chips.clear();
        parts.groups = std::mem::take(&mut collection.parts.groups);
        parts.separators = std::mem::take(&mut collection.parts.separators);
        parts.separator_parents = std::mem::take(&mut collection.parts.separator_parents);
        parts.visible_paths = std::mem::take(&mut collection.parts.visible_paths);
        parts.index_groups(tree, control.parts.iter().map(|p| (p.node, p.owner.part)));
        if parts.create_option != collection.parts.create_option
            || parts.input != collection.parts.input
        {
            collection.create.active_seat = None;
        }
        if let Some(row) = parts.create_option {
            if !parts
                .content
                .is_some_and(|content| within(tree, row, content))
            {
                tree.set_control_hidden(row, true);
                parts.create_option = None;
            }
            parts.create_label = parts.create_label.filter(|&label| within(tree, label, row));
        }
        collection.parts = parts;
        if collection.kind == ControlKind::Combobox {
            let is_chip_part =
                |owner: &PartOwner| owner.control == id && matches!(owner.part, CHIP | CHIP_REMOVE);
            collection
                .chip_keys
                .retain(|node, _| self.owners.get(node).is_some_and(is_chip_part));
            for binding in control
                .parts
                .iter()
                .filter(|part| is_chip_part(&part.owner))
            {
                let node = binding.node;
                let key = mount
                    .active_prop(store, node, "item-key")
                    .or_else(|| {
                        if binding.owner.part != CHIP_REMOVE {
                            return None;
                        }
                        let chip = successors(tree.parent(node), |&node| tree.parent(node))
                            .take_while(|&node| node != control.root)
                            .find(|ancestor| {
                                self.owners
                                    .get(ancestor)
                                    .is_some_and(|part| part.control == id && part.part == CHIP)
                            })?;
                        mount.active_prop(store, chip, "item-key")
                    })
                    .as_ref()
                    .and_then(RowKey::from_value);
                // Prefer the chip itself, including when its remove affordance is hidden.
                if let Some(key) = &key {
                    if binding.owner.part == CHIP {
                        collection.parts.chips.insert(key.clone(), node);
                    } else {
                        collection.parts.chips.entry(key.clone()).or_insert(node);
                    }
                }
                if collection.chip_keys.get(&node) == key.as_ref() {
                    continue;
                }
                if collection.chip_keys.remove(&node).is_some() && binding.owner.part == CHIP_REMOVE
                {
                    tree.reset_interactive_state(node);
                    let _ = tree.retire_occupant(node);
                }
                if let Some(key) = key {
                    collection.chip_keys.insert(node, key);
                }
            }
        }
        collection.repair_chip_cursor(tree);
        if let Some((port, writer)) = open_port {
            // Optional two-way bindings can have a destination before their first value.
            if matches!(port, ValuePort::TwoWay { .. }) && collection.authored_open.is_none() {
                collection.authored_open = Some(false);
            }
            if collection.open_port.as_ref() != Some(&port) || collection.open_writer != writer {
                collection.open_writer_generation =
                    collection.open_writer_generation.wrapping_add(1);
            }
            collection.open_port = Some(port);
            collection.open_writer = writer;
        }
        if collection.palette() {
            let root_query = mount.write_binding(control.root, QUERY.name());
            let input_authored = collection
                .parts
                .input
                .and_then(|input| mount.write_binding(input, "value"));
            if let Some(previous) = collection.projected_query_input
                && (Some(previous) != collection.parts.input
                    || input_authored.is_some()
                    || root_query.is_none())
            {
                if tree.occupant_id(previous).is_some()
                    && mount.write_binding(previous, "value").is_none()
                {
                    tree.set_write_binding(previous, "value", None);
                }
                collection.projected_query_input = None;
            }
            if input_authored.is_none() {
                collection.input_value_conflict = false;
                collection.query_binding = root_query;
                if let (Some(input), Some(binding)) = (collection.parts.input, root_query) {
                    if tree.text_edit(input).is_none() {
                        tree.set_text_input(
                            input,
                            Some(fret_core::text::TextEditConfig::default().with(|config| {
                                config.multiline = false;
                                config.clear_on_escape = false;
                            })),
                        );
                    }
                    tree.set_write_binding(input, "value", Some(binding));
                    collection.projected_query_input = Some(input);
                }
            } else {
                // Preserve the Input part's own authored value channel instead of clobbering it.
                collection.query_binding = None;
                collection.input_value_conflict =
                    root_query.is_some() && root_query != input_authored;
            }
            collection.palette_dismiss = collection.parts.content.is_some_and(|content| {
                mount
                    .request_route(tree, store, content, &EventKind::Dismiss)
                    .is_some()
            });
            if !collection.exiting {
                collection.sync_bound_query(tree, Some(store));
            }
        }
        if collection.editable() {
            let declarative = collection.remote.versioned && !collection.external
                || mount.has_authored_prop(store, control.root, "results-revision");
            collection.remote.configure(
                TypedProps::new(&|name: &str| {
                    mount
                        .active_prop(store, control.root, name)
                        .unwrap_or_default()
                }),
                collection.query_revision,
                declarative,
                || {
                    control
                        .parts
                        .iter()
                        .filter(|p| p.owner.part == OPTION)
                        .filter_map(|p| {
                            mount
                                .active_prop(store, p.node, "item-key")
                                .as_ref()
                                .and_then(RowKey::from_value)
                        })
                        .collect()
                },
            );
            if collection.remote.stale_delivery && !collection.external {
                // The host may have reused even a matching key with different
                // text or permissions. Keep the accepted model, detach all slots.
                for binding in control.parts.iter().filter(|p| p.owner.part == OPTION) {
                    tree.set_control_hidden(binding.node, true);
                    tree.set_control_pointer_focus(binding.node, None);
                    tree.set_control_semantics(binding.node, None);
                }
                collection.rows.clear();
                collection.index_rows();
                collection.deferred_items = None;
                return;
            }
        }
        collection.authored_virtual |= control.parts.iter().any(|part| {
            part.owner.part == OPTION && mount.virtual_row_lease_for_node(tree, part.node).is_some()
        });
        if collection.external && !collection.authored_virtual {
            return;
        }
        let was_authored_palette = collection.authored_palette;
        if collection.palette() && !collection.external {
            collection.authored_palette =
                control.parts.iter().any(|part| {
                    part.owner.part == OPTION
                        && mount.active_prop(store, part.node, "item-key").is_some()
                }) || mount.active_prop(store, control.root, "authored-results")
                    == Some(UiValue::Bool(true));
        }
        let boundary = collection
            .parts
            .content
            .filter(|_| collection.popup())
            .unwrap_or(control.root);
        let focus_owner = match collection.kind {
            ControlKind::Listbox => Some(control.root),
            ControlKind::Select => collection.parts.trigger,
            _ => collection.parts.input,
        };
        let mut items = Vec::new();
        let mut rows = Vec::new();
        let mut keys = FxHashSet::default();
        let mut authored_keys = FxHashMap::default();
        for binding in control
            .parts
            .iter()
            .filter(|part| part.owner.part == OPTION)
        {
            let node = binding.node;
            if !within(tree, node, boundary) {
                tree.set_control_hidden(node, true);
                continue;
            }
            let index = rows.len();
            let mut row = Row {
                node,
                occupant: tree.occupant_id(node),
                index,
                ..Default::default()
            };
            if collection.external {
                let Some(lease) = mount.virtual_row_lease_for_node(tree, node) else {
                    continue;
                };
                let Some(fret_data::patch::VirtualItemKey::Row(key)) =
                    mount.virtual_item_key(tree, lease.occupant().node())
                else {
                    continue;
                };
                let key = match key {
                    fret_data::ValueKey::Str(key) => RowKey::from(key.as_ref()),
                    fret_data::ValueKey::I64(key) => RowKey::from(*key),
                    fret_data::ValueKey::U64(key) => RowKey::from(*key),
                    _ => continue,
                };
                let Some(&index) = collection
                    .indices
                    .get(&key)
                    .filter(|_| keys.insert(key.clone()))
                else {
                    tree.set_control_hidden(node, true);
                    continue;
                };
                row.index = index;
                if let Some(owner) = focus_owner {
                    tree.set_logical_focus_item(node, owner, key.focus_key(), index);
                }
            } else if !collection.registered_palette() {
                let value = mount
                    .active_prop(store, node, "item-key")
                    .filter(is_row_key)
                    .or_else(|| mount.active_prop(store, node, "key"))
                    .or_else(|| tree.key(node).map(UiValue::from));
                let Some((key, value)) = value
                    .and_then(|value| Some((RowKey::from_value(&value)?, value)))
                    .filter(|(key, _)| key.as_str() != Some("") && keys.insert(key.clone()))
                else {
                    tree.set_control_hidden(node, true);
                    continue;
                };
                let label = tree
                    .authored_semantics(node)
                    .and_then(|semantics| semantics.label.clone())
                    .or_else(|| text_label(tree, node))
                    .unwrap_or_else(|| key_text(&value));
                authored_keys.insert(node, key.clone());
                items.push(OptionItem {
                    key,
                    value,
                    label,
                    visible_label: None,
                    disabled: false,
                    matched: FuzzyMatch::default(),
                    match_graphemes: SmolStr::default(),
                });
            }
            rows.push(row);
        }
        let replaced: SmallVec<[NodeId; 4]> = collection
            .authored_keys
            .iter()
            .filter_map(|(&node, previous)| {
                (!collection.authored_virtual
                    && mount.is_live_node(node)
                    && self
                        .owners
                        .get(&node)
                        .is_some_and(|owner| owner.control == id)
                    && authored_keys.get(&node) != Some(previous))
                .then_some(node)
            })
            .collect();
        tree.reset_interactive_subtrees(replaced.iter().copied());
        for node in replaced {
            let _ = tree.retire_occupant(node);
            if let Some(row) = rows.iter_mut().find(|row| row.node == node) {
                row.occupant = tree.occupant_id(node);
            }
        }
        collection.authored_keys = authored_keys;
        let row_index: FxHashMap<_, _> = rows
            .iter()
            .enumerate()
            .map(|(index, row)| (row.node, index))
            .collect();
        for row in &collection.rows {
            if !row_index.contains_key(&row.node)
                && self
                    .owners
                    .get(&row.node)
                    .is_none_or(|owner| owner.control == id)
            {
                tree.set_control_pointer_focus(row.node, None);
            }
        }
        let mut part_metadata = FxHashMap::<RowKey, remote::ItemMetadata>::default();
        for part in control.parts.iter().filter(|binding| {
            matches!(
                binding.owner.part,
                OPTION_LABEL | SHORTCUT | DISABLED_REASON | OPTION_KEYWORDS | OPTION_ALWAYS_VISIBLE
            )
        }) {
            let Some(index) = successors(tree.parent(part.node), |&node| tree.parent(node))
                .take_while(|&node| node != control.root)
                .find_map(|node| row_index.get(&node).copied())
            else {
                continue;
            };
            let row = &mut rows[index];
            match part.owner.part {
                OPTION_LABEL => {
                    row.label = Some(part.node);
                    if let Some(item) = items.get_mut(index)
                        && let Some(label) = tree
                            .text_content(part.node)
                            .map(|text| SmolStr::new(text.as_str()))
                    {
                        if !label.is_empty()
                            && tree
                                .authored_semantics(row.node)
                                .is_none_or(|semantics| semantics.label.is_none())
                        {
                            item.label = label.clone();
                        }
                        item.visible_label = Some(label);
                    }
                }
                SHORTCUT => row.shortcut = Some(part.node),
                DISABLED_REASON => row.reason = Some(part.node),
                OPTION_KEYWORDS | OPTION_ALWAYS_VISIBLE => {
                    let key = items.get(index).map(|item| &item.key).or_else(|| {
                        collection
                            .external
                            .then(|| collection.items.get(row.index).map(|item| &item.key))
                            .flatten()
                    });
                    let Some(key) = key else {
                        continue;
                    };
                    if part.owner.part == OPTION_KEYWORDS {
                        if let Some(text) = tree.text_content(part.node) {
                            let entry = part_metadata.entry(key.clone()).or_default();
                            remote::push_keywords_from_text(text.as_str(), &mut entry.keywords);
                        }
                    } else {
                        let entry = part_metadata.entry(key.clone()).or_default();
                        entry.always_visible = true;
                    }
                }
                _ => {}
            }
        }
        part_metadata.retain(|_, meta| !meta.keywords.is_empty() || meta.always_visible);
        let part_metadata_changed =
            collection.palette() && collection.configure_part_item_metadata(part_metadata);
        collection
            .result_slots
            .retain(|node, _| row_index.contains_key(node));
        let styles = collection
            .match_styles
            .get_mut()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        styles.retain(|node, style| {
            let Some(fret_core::NodeKind::RichText(current)) = tree.kind(*node) else {
                return false;
            };
            style.as_ptr() == Arc::as_ptr(current)
        });
        collection.rows = rows;
        let mut previous = None;
        if !collection.external && !collection.registered_palette() {
            if collection.exiting {
                collection.deferred_items =
                    (collection.items != items).then_some((collection.remote.revision, items));
            } else if collection.items != items {
                previous = Some(collection.replace_items(items));
            } else if part_metadata_changed {
                collection.filter_options();
            }
        }
        collection.index_rows();
        if collection.kind == ControlKind::Listbox && !collection.external {
            // Only a newly mounted editor may take focus. Reconciliation of the same
            // option must leave the current caret, composition and focus intact.
            let seat = collection.focus_seat.unwrap_or(SeatId::PRIMARY);
            let editor = tree
                .autofocus_in(mount.root(), control.root, seat)
                .filter(|&node| {
                    tree.text_edit(node)
                        .is_some_and(|edit| edit.config().is_some())
                        && successors(tree.parent(node), |&node| tree.parent(node))
                            .take_while(|&node| node != control.root)
                            .any(|node| collection.row_nodes.contains_key(&node))
                });
            if editor != collection.inline_editor {
                collection.inline_editor = editor;
                if let Some(editor) = editor {
                    let _ = tree.set_focus_for_seat(mount.root(), seat, editor);
                }
            }
        }
        if !collection.exiting {
            collection.sync_row_visibility(tree, control.root);
        }
        if let Some(previous) = previous {
            collection.items_replaced(tree, &previous);
        }
        if !was_authored_palette && collection.authored_palette {
            collection.results.clear();
            collection.command_indices.clear();
            collection.result_slots.clear();
            collection.result_offset = 0;
        }
        if was_authored_palette && collection.registered_palette() {
            collection.items.clear();
            collection.indices.clear();
            collection.deferred_items = None;
            collection.visible = None;
            collection.positions.clear();
            collection.focus.clear();
            collection.focus.clear_cursors();
            collection.active = None;
            collection.explicit_highlight = false;
            collection.result_offset = 0;
            collection.wheel_remainder = 0.0;
            if collection.open.presented
                && collection.content == collection.parts.content
                && !collection.sync_bound_query(tree, Some(store))
            {
                collection.refresh_commands(tree);
            }
        }
        self.refresh_palette_close(tree, store, id);
    }

    pub(in crate::runtime) fn refresh_palette_close(
        &mut self,
        tree: &UiTree,
        store: &DataStore,
        id: ControlId,
    ) {
        let Some(collection) = self.collection(id).filter(|c| c.palette()) else {
            return;
        };
        let deliverable = |node, event: &EventKind| {
            crate::runtime::layers::live_exit_event(tree, store, node, event)
        };
        let available = collection
            .parts
            .content
            .zip(collection.parts.close)
            .is_some_and(|(content, close)| {
                if Collection::is_display_contents(tree, close) {
                    self.wrapped_modal_exit(tree, close, content, deliverable)
                } else {
                    interactive_modal_close(tree, close, content)
                        && deliverable(close, &EventKind::Click)
                }
            });
        if let Some(collection) = self.collection_mut(id) {
            collection.palette_close = available;
        }
    }

    pub(in crate::runtime) fn sync_collection_wrapped_trigger(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
    ) {
        let Some(collection) = self.collection_mut(id) else {
            return;
        };
        if !collection.palette() {
            return;
        }
        let next = collection.find_wrapped_trigger(tree);
        let previous = std::mem::replace(&mut collection.wrapped_trigger, next);
        if let Some(old) = previous.filter(|&old| Some(old) != next) {
            self.reproject_wrapped_popup(tree, old, Some(id));
        }
        if let Some(target) = next
            && (previous != Some(target)
                || !self.wrapped_popup_matches_current(tree, target.node()))
        {
            self.reproject_wrapped_popup(tree, target, Some(id));
        }
    }

    pub(in crate::runtime) fn sync_collection_wrapped_close_buttons(
        &self,
        tree: &mut UiTree,
        id: ControlId,
    ) {
        use crate::runtime::layers::visit_subtree_mut;
        let Some(control) = self.controls.get(id) else {
            return;
        };
        let Behavior::Collection(collection) = &control.behavior else {
            return;
        };
        if !collection.palette() {
            return;
        }
        let Some(close) = collection
            .parts
            .close
            .filter(|&node| Collection::is_display_contents(tree, node))
        else {
            return;
        };
        let Some(projector) = &self.projector else {
            return;
        };
        visit_subtree_mut(tree, close, |tree, node| {
            if tree.layers().is_layer_root(node) {
                return false;
            }
            if let Some(btn_id) = self.wrapped_close_button_control(node)
                && btn_id != id
            {
                let needs_update = self
                    .wrapped_button_expected_activate(tree, node)
                    .is_none_or(|expected| {
                        tree.control_semantics(node).is_none_or(|sem| {
                            sem.actions
                                .contains(fret_core::semantics::SemanticsActions::ACTIVATE)
                                != expected
                        })
                    });
                if needs_update {
                    let btn = &self.controls[btn_id];
                    btn.behavior.project(projector, tree, btn);
                    self.project_decorator_anchor(tree, btn.root);
                    for part in &btn.parts {
                        self.project_decorator_anchor(tree, part.node);
                    }
                }
            }
            true
        });
    }

    pub(in crate::runtime) fn sync_collection(&mut self, tree: &mut UiTree, id: ControlId) {
        if self.collection(id).is_some_and(|collection| {
            collection.open.presented
                && (!collection.has_palette_exit()
                    || !collection.embedded
                        && !collection.layer_live(tree)
                        && !collection
                            .content
                            .is_some_and(|content| self.floating.is_suspended(tree, content)))
        }) {
            self.retire_collection_presentation(tree, id);
        }
        let control = &mut self.controls[id];
        let focus_owner = match &control.behavior {
            Behavior::Collection(collection) => collection.editor_owner(control),
            _ => None,
        };
        let Behavior::Collection(collection) = &mut control.behavior else {
            return;
        };
        if let Some(labels) = &mut collection.selected_labels {
            labels.sync(&control.value_state.accepted);
        }
        if collection.results_height.is_some() || collection.applied_height.is_some() {
            use crate::controls::props::LayoutOverride;
            use fret_core::layout::{AxisSizing, Length};
            let target = collection
                .parts
                .results
                .or(collection.parts.content)
                .and_then(|node| tree.occupant_id(node));
            if let Some(height) = collection.results_height {
                LayoutOverride::apply(
                    &mut collection.applied_height,
                    tree,
                    target,
                    |style| &mut style.h,
                    Some(AxisSizing::Length(Length::Px(height))),
                );
            } else {
                LayoutOverride::clear(&mut collection.applied_height, tree, |style| &mut style.h);
            }
        }
        let content = collection.parts.content;
        let previous_opening = collection
            .content
            .and_then(|node| self.floating.opening(tree, node));
        collection.reconcile_select_press(tree, previous_opening);
        match (collection.content, content) {
            (old, new) if old == new => {}
            (None, Some(new)) => {
                // Initial panel attach: park the floating surface without running exit teardown.
                debug_assert!(!collection.exiting);
                if collection.popup() && !collection.embedded {
                    self.floating.park(tree, new);
                }
                collection.content = Some(new);
                collection.focus.clear();
                collection.focus.clear_cursors();
            }
            (Some(previous), next) => {
                // Detach or replace an existing panel: retire live presentation and run exit teardown.
                collection.clear_select_press(tree);
                self.floating.select_presses.retain(|other| *other != id);
                self.floating
                    .exiting_collections
                    .retain(|&other| other != id);
                collection.open_request = None;
                self.floating.collections.remove(&id);
                if collection.popup() {
                    self.floating.unregister(tree, previous);
                    collection.open.retire();
                    collection.remote.failure_pending = false;
                    self.active
                        .pending_ime_announcements
                        .retain(|(pending, _)| *pending != id);
                    collection.end_exit(tree, &mut self.owners);
                    if !collection.embedded
                        && let Some(next) = next
                    {
                        self.floating.park(tree, next);
                    }
                }
                collection.content = next;
                collection.focus.clear();
                collection.focus.clear_cursors();
            }
            (None, None) => unreachable!(),
        }
        let suspended = !collection.embedded
            && content.is_some_and(|content| self.floating.is_suspended(tree, content));
        if suspended {
            collection.open.retire();
            collection.remote.failure_pending = false;
            self.active
                .pending_ime_announcements
                .retain(|(pending, _)| *pending != id);
        } else if !collection.embedded
            && collection.open.requested_open
            && !collection.open.presented
            && content.is_some_and(|content| self.floating.opening(tree, content).is_some())
        {
            collection.open.set_presented(true);
            collection.request_active_reveal();
        }
        let trigger = collection
            .parts
            .trigger
            .or(collection.parts.input)
            .unwrap_or(control.root);
        if collection.open_request.as_ref().is_some_and(|request| {
            request.open
                && (!collection.palette() && !request.is_live(tree, trigger)
                    || request.has_typeahead() && !request.typeahead_focus_is_current(tree))
        }) {
            collection.open_request = None;
            collection.clear_select_press(tree);
        }
        if collection.exiting
            && !content.is_some_and(|node| tree.pseudo_state(node).contains(P::EXITING))
        {
            collection.end_exit(tree, &mut self.owners);
            self.floating
                .exiting_collections
                .retain(|&other| other != id);
        }
        let open_changed = collection.observed_open != collection.authored_open;
        let should_close = collection.observed_open.is_some()
            && open_changed
            && collection.authored_open == Some(false)
            && collection.accepts_close_readback(tree, &mut self.menus);
        if open_changed {
            collection.observed_open = collection.authored_open;
            collection.execution_frame = None;
        }
        if should_close {
            self.finish_collection_close(tree, id);
        }
        let control = &mut self.controls[id];
        let Behavior::Collection(collection) = &mut control.behavior else {
            return;
        };
        if collection.embedded
            && let Some(content) = content
        {
            tree.set_control_hidden(content, !collection.open.presented);
        }
        let current_opening = content.and_then(|c| self.floating.opening(tree, c));
        collection.reconcile_select_press(tree, current_opening);
        if collection.select_press.is_none() {
            self.floating.select_presses.retain(|other| *other != id);
        }
        let selection_changed = collection
            .selection_stamp
            .as_ref()
            .is_none_or(|old| !same_selection(old, &control.value_state.accepted));
        if selection_changed {
            collection.sync_selection(tree, &control.value_state.accepted);
        }
        if !collection.palette()
            && !collection.has_active_ime(tree)
            && (!collection.querying || (collection.exiting && selection_changed))
        {
            collection.inline_input_value =
                if collection.has_inline_input(tree) && !collection.multi_combobox() {
                    collection.value_label(&control.value_state.accepted)
                } else {
                    SmolStr::default()
                };
            if collection.exiting && selection_changed {
                collection.querying = false;
                collection.editor_edited = false;
            }
        }
        let open_requested = (collection.authored_open == Some(true)
            || collection.wants_initial_open())
            && !collection.open.presented
            && !suspended;
        if collection.authored_open.is_some() || collection.open.presented {
            collection.settle_initial_open();
        }
        if collection.exiting && !open_requested {
            return;
        }
        collection.sync_bound_query(tree, None);
        let mut focus = std::mem::take(&mut collection.focus);
        focus.retain(|request| {
            Some(request.owner()) == focus_owner && collection.reveal_index(tree, request).is_some()
        });
        collection.focus = focus;
        if !collection.popup()
            && let Some(owner) = focus_owner
        {
            let seat = collection.focus_seat.unwrap_or(SeatId::PRIMARY);
            if tree.focused_for_seat(seat) == Some(owner) {
                collection.focus_seat = Some(seat);
            } else if collection.focus_seat.is_some()
                && !tree
                    .focused_for_seat(seat)
                    .is_some_and(|focus| within(tree, focus, owner))
            {
                collection.leave_focus(tree, owner, seat);
            }
        }
        collection.sync_row_visibility(tree, control.root);
        if !collection.blocked()
            && let Some(key) = collection.remote.last_settled_highlight_key.take()
        {
            collection.active = collection.focus_index(tree, &key);
            collection.explicit_highlight &= collection.active.is_some();
        }
        if (!collection.registered_palette() || collection.remote.versioned)
            && !collection.blocked()
            && (collection.focus_seat.is_some() || collection.open.presented)
            && collection.pending_focus_index(tree).is_none()
            && collection
                .active
                .is_none_or(|index| !collection.enabled_live(tree, index))
        {
            collection.active = collection
                .selected_index(tree, &control.value_state.accepted)
                .or_else(|| collection.initial_active(tree));
        }
        let defer_announcement = self
            .active
            .pending_ime_announcements
            .iter()
            .any(|(pending_id, _)| *pending_id == id);
        collection.sync_announcement(
            tree,
            control.root,
            &self.floating.announcements,
            defer_announcement,
        );
        if collection.registered_palette() {
            collection.fit_command_window(collection.has_pending_reveal());
            collection.sync_command_slots(tree);
            collection.index_rows();
        }
        if collection.open.presented
            && !collection.embedded
            && let Some(content) = collection.content
        {
            let palette = collection.palette();
            let scrim = collection
                .scrim_color
                .unwrap_or(fret_render::Color::TRANSPARENT);
            let backdrop = collection.backdrop_blur;
            let inset = collection.placement_inset;
            let gap = collection.placement_gap;
            let has_parent_page = collection.has_parent_page;
            let controlled = collection.is_controlled_open();
            if palette {
                self.floating.update_layer(tree, content, |layer| {
                    layer.focus_outside_requires_receipt = controlled;
                    layer.scrim_color = scrim;
                    layer.backdrop_blur = backdrop;
                    layer.placement_target = Some(PlacementTarget::ViewportTop(inset));
                    layer.dismiss_on_escape = !has_parent_page;
                });
            } else if let Some(placement_anchor) =
                collection.popup_placement_anchor(tree, control.root, content)
            {
                let logical_opener =
                    collection.popup_logical_opener(tree, control.root, content, placement_anchor);
                self.floating.update_layer(tree, content, |layer| {
                    layer.focus_outside_requires_receipt = controlled;
                    layer.anchor = Some(logical_opener);
                    layer.placement_target = Some(PlacementTarget::Anchor(placement_anchor));
                    if let Some(placement) = &mut layer.placement {
                        placement.gap = gap;
                    }
                });
            } else {
                self.finish_collection_close(tree, id);
            }
        }
        if open_requested {
            let Some(control) = self.controls.get_mut(id) else {
                return;
            };
            let Behavior::Collection(collection) = &mut control.behavior else {
                return;
            };
            if collection.palette()
                && collection.open_request.as_ref().is_some_and(|request| {
                    request.open
                        && (!request.is_live(tree, trigger) || !request.focus_is_current(tree))
                })
            {
                // Keep the request associated with its readback across subsequent syncs.
                collection.open.set_requested_open(true);
                return;
            }
            let request = collection.open_request.as_ref().filter(|request| {
                request.open && (request.origin.payload.is_none() || request.focus_is_current(tree))
            });
            let queued_opener = request
                .is_none()
                .then(|| {
                    content.and_then(|panel| tree.peek_next_layer_command_context(panel).cloned())
                })
                .flatten();
            let (surface, seat) = request.map_or_else(
                || {
                    let default_seat = queued_opener
                        .as_ref()
                        .map_or(SeatId::PRIMARY, |opener| opener.seat());
                    (
                        tree.interaction_root(control.root),
                        self.floating.seat_for_request(
                            tree,
                            content.unwrap_or(control.root),
                            default_seat,
                        ),
                    )
                },
                |request| (request.origin.surface.node(), request.seat),
            );
            let transaction = request.map(|request| request.origin.key);
            let admitted_tx = request
                .filter(|request| request.applied)
                .map(|request| request.origin.key);
            let context = request
                .and_then(|request| request.command_context.clone())
                .or(queued_opener);
            if self.present_collection(tree, surface, id, seat, context, admitted_tx)
                && self
                    .collection(id)
                    .is_some_and(|collection| collection.open.presented)
            {
                if let Some(collection) = self.collection_mut(id) {
                    collection.settle_initial_open();
                }
                let intent = self
                    .collection_mut(id)
                    .and_then(|collection| collection.open_request.take())
                    .filter(|request| request.applied && Some(request.origin.key) == transaction)
                    .and_then(|request| request.origin.payload);
                if let Some(intent) = intent {
                    self.apply_collection_open_intent(tree, surface, id, seat.seat(), intent);
                }
            }
        }
        self.sync_collection_wrapped_trigger(tree, id);
        self.sync_collection_wrapped_close_buttons(tree, id);
    }
}

pub(super) fn text_label(tree: &UiTree, node: NodeId) -> Option<SmolStr> {
    let text = tree.text_content(node)?.as_str();
    (!text.is_empty()).then(|| text.into())
}
