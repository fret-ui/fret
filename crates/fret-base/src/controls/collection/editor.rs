use super::*;

#[derive(Clone, Copy)]
pub(super) enum QueryUpdate {
    Preedit,
    Edited,
    Committed,
}

impl Collection {
    /// The temporary editor contents, including any current IME preedit.
    pub fn inline_input_value(&self) -> &str {
        &self.inline_input_value
    }

    /// The committed search query used to filter options or commands.
    pub fn filter_query(&self) -> &str {
        &self.filter_query
    }

    /// Whether the popup content is currently running its exit transition.
    pub fn is_exiting(&self) -> bool {
        self.exiting
    }

    pub(super) fn editable(&self) -> bool {
        matches!(
            self.kind,
            ControlKind::Combobox | ControlKind::Autocomplete | ControlKind::CommandPalette
        )
    }

    pub(in crate::runtime) fn multi_combobox(&self) -> bool {
        self.kind == ControlKind::Combobox && self.multiple
    }

    pub(super) fn mounted_chip(&self, tree: &UiTree, key: &RowKey) -> Option<NodeId> {
        let node = *self.parts.chips.get(key)?;
        (self.selection.contains(key)
            && tree.is_painted(node)
            && !tree.is_exiting_snapshot(node)
            && !tree
                .pseudo_state(node)
                .intersects(P::DISABLED | P::READ_ONLY))
        .then_some(node)
    }

    pub(super) fn repair_chip_cursor(&mut self, tree: &UiTree) {
        if self.parts.chip_cursor.is_some() && self.active_chip(tree).is_none() {
            self.parts.chip_cursor = None;
        }
    }

    pub(super) fn active_chip(&self, tree: &UiTree) -> Option<NodeId> {
        let (seat, key) = self.parts.chip_cursor.as_ref()?;
        if tree.focused_for_seat(*seat) != self.parts.input {
            return None;
        }
        self.mounted_chip(tree, key)
    }

    pub(super) fn composing(&self, tree: &UiTree) -> bool {
        self.parts
            .input
            .is_some_and(|input| tree.marked_range_utf16(input).is_some())
    }

    pub(super) fn has_active_ime(&self, tree: &UiTree) -> bool {
        self.parts
            .input
            .is_some_and(|input| tree.text_commit_is_ime(input))
    }

    pub(in crate::runtime) fn clear_pending_clear(&mut self, key: EditKey) {
        self.pending_clear.take_if(|pending| *pending == key);
    }

    pub(in crate::runtime) fn preserves_editor_on_accept(
        &self,
        tree: &UiTree,
        key: EditKey,
    ) -> bool {
        self.multi_combobox()
            || self.pending_clear == Some(key)
            || self.query_changed_since_submit(key)
            || self.has_active_ime(tree)
    }

    pub(super) fn has_clearable_selection(&self, tree: &UiTree, accepted: &UiValue) -> bool {
        if self.multiple {
            accepted.as_list().is_some_and(|keys| {
                keys.iter().any(|value| {
                    RowKey::from_value(value).is_none_or(|key| self.removable(tree, &key))
                })
            })
        } else {
            !self.selection.is_empty() || *accepted != UiValue::Null
        }
    }

    pub(super) fn has_clearable_query(&self) -> bool {
        !self.filter_query.is_empty()
            || self.querying
            || self.editor_edited && !self.inline_input_value.is_empty()
            || self.multi_combobox() && !self.inline_input_value.is_empty()
    }

    pub(super) fn clear_value_for(&self, tree: &UiTree, accepted: &UiValue) -> UiValue {
        if self.multiple {
            let Some(keys) = accepted.as_list() else {
                return self.default_value();
            };
            let retained: Arc<[UiValue]> = keys
                .iter()
                .filter(|value| {
                    RowKey::from_value(value).is_some_and(|key| !self.removable(tree, &key))
                })
                .cloned()
                .collect();
            UiValue::List(retained)
        } else {
            self.default_value()
        }
    }

    pub(super) fn clear_allowed(&self, tree: &UiTree, control: &ControlState) -> bool {
        self.editable()
            && !self.palette()
            && !self.has_active_ime(tree)
            && !tree
                .pseudo_state(control.root)
                .intersects(P::DISABLED | P::READ_ONLY)
            && self.parts.input.is_none_or(|input| {
                !tree
                    .pseudo_state(input)
                    .intersects(P::DISABLED | P::READ_ONLY)
                    && !tree
                        .semantic_flags(input)
                        .intersects(F::SECRET | F::DISABLED | F::READ_ONLY)
            })
    }

    pub(super) fn clear_part_blocked(&self, tree: &UiTree, clear: NodeId) -> bool {
        let previous = tree
            .control_semantics(clear)
            .map_or(P::empty(), |s| s.state);
        (tree.pseudo_state(clear) - previous).intersects(P::DISABLED | P::READ_ONLY)
    }

    pub(super) fn query_changed_since_submit(&self, key: EditKey) -> bool {
        self.submitted_query
            .is_some_and(|(pending, revision)| pending == key && revision != self.query_revision)
    }

    pub(super) fn filter_options(&mut self) {
        self.create
            .refresh(&self.filter_query, &self.items, &self.selected_items);
        self.remote.ordered_keys = None;
        self.positions.clear();
        let query = self.filter_query.trim();
        if query.is_empty() {
            for item in &mut self.items {
                item.set_match(None);
            }
            self.visible = None;
            return;
        }
        let mut visible = self.visible.take().unwrap_or_default();
        visible.clear();
        for (index, item) in self.items.iter_mut().enumerate() {
            let meta = self.item_metadata.get(&item.key);
            let aliases = meta.map_or(&[][..], |meta| meta.keywords.as_slice());
            let matched = self.matcher.match_command(&item.label, aliases, query);
            if self.filter_locally
                && (matched.is_some() || meta.is_some_and(|meta| meta.always_visible))
            {
                visible.push(index);
            }
            let visible_match = match item.visible_label.as_deref() {
                Some(label) if label != item.label => self.matcher.match_command(label, &[], query),
                _ => matched,
            };
            item.set_match(visible_match);
        }
        if !self.filter_locally {
            return;
        }
        self.positions.extend(
            visible
                .iter()
                .copied()
                .enumerate()
                .map(|(position, index)| (index, position)),
        );
        self.visible = Some(visible);
    }

    pub(super) fn reset_search(&mut self) {
        self.focus.clear();
        self.focus.clear_cursors();
        self.querying = false;
        self.editor_edited = false;
        self.explicit_highlight = false;
        self.inline_input_value = SmolStr::default();
        self.clear_query();
        self.visible = None;
        self.positions.clear();
        self.active = None;
        self.result_offset = 0;
        self.results.clear();
        self.command_indices.clear();
    }

    pub(super) fn clear_query(&mut self) {
        if !self.filter_query.is_empty() {
            self.commit_query(SmolStr::default());
            self.filter_options();
        }
    }

    fn commit_query(&mut self, query: SmolStr) {
        if self.remote.versioned && !self.blocked() {
            self.remote.last_settled_highlight_key = self.cursor_key().cloned();
        }
        self.query_revision = self.query_revision.saturating_add(1);
        self.filter_query = query;
        self.create.active_seat = None;
        self.remote.ordered_keys = None;
        self.remote.failure_pending = false;
    }

    fn apply_query(&mut self, tree: &UiTree, query: SmolStr) {
        self.commit_query(query);
        self.querying = true;
        self.request_active_reveal();
        self.explicit_highlight = false;
        self.result_offset = 0;
        self.wheel_remainder = 0.0;
        self.active = None;
        self.focus.clear();
        self.focus.clear_cursors();
        if self.registered_palette() {
            self.refresh_commands(tree);
        } else {
            self.filter_options();
        }
    }

    pub(super) fn sync_bound_query(
        &mut self,
        tree: &mut UiTree,
        store: Option<&DataStore>,
    ) -> bool {
        if self.composing(tree) || !self.query_read_pending {
            return false;
        }
        if !(self.bound_query.is_some() || self.kind == ControlKind::Select) {
            self.query_read_pending = false;
            return false;
        }
        if self.palette() && self.input_value_conflict {
            self.query_read_pending = false;
            return false;
        }
        let mut query = self.bound_query.clone().unwrap_or_default();
        if self.palette()
            && let Some(input) = self.parts.input
            && tree.text_value_binding(input).is_some()
        {
            if let Some(origin) = store.and_then(|store| store.mounted_text_origin(tree, input)) {
                self.query_read_pending = false;
                let _ = tree.apply_bound_editor_text(input, query.as_str(), origin);
                if let Some(edit) = tree.text_edit(input) {
                    query = SmolStr::from(edit.draft());
                }
            } else if tree.pending_text_edits(input).next().is_some() {
                // Keep the readback pending until a store-backed sync can settle it safely.
                return false;
            } else {
                self.query_read_pending = false;
            }
        } else {
            self.query_read_pending = false;
        }
        if self.editable() {
            self.inline_input_value = query.clone();
        }
        if self.filter_query != query {
            self.apply_query(tree, query);
            return true;
        }
        false
    }
}

impl BaseRuntime {
    pub(super) fn submit_autocomplete_text(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        let collection = self.collection(id)?;
        if !collection.editor_edited {
            if collection.open.presented && collection.close_on_select {
                self.close_collection(tree, store, id, origin.source);
            }
            return self.collection_event_key(id, origin.seat);
        }
        let value = UiValue::from(collection.inline_input_value.as_str());
        self.submit_collection_value(tree, store, id, origin, value, None)
    }

    pub(super) fn remove_combobox_key(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
        key: &RowKey,
    ) -> Option<EditKey> {
        let collection = self.collection(id)?;
        if !collection.multi_combobox()
            || collection.composing(tree)
            || !collection.removable(tree, key)
        {
            return None;
        }
        let keys = self.state(id)?.accepted_value().as_list()?;
        let key = key.to_value();
        if !keys.contains(&key) {
            return None;
        }
        let value = without_key(keys, &key);
        let input = collection.parts.input;
        let edit = self.submit_collection_value(tree, store, id, origin, value, None)?;
        if let Some(input) = input
            && tree.is_painted(input)
            && tree.focused_for_seat(origin.seat) != Some(input)
        {
            let _ = tree.set_focus_for_seat(origin.surface, origin.seat, input);
        }
        Some(edit)
    }

    pub(super) fn clear_collection_selection(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        let (clear_selection, clear_query, next_value, input) = {
            let control = self.state(id)?;
            let collection = self.collection(id)?;
            if !collection.clear_allowed(tree, control)
                || collection
                    .parts
                    .clear
                    .is_some_and(|clear| collection.clear_part_blocked(tree, clear))
            {
                return None;
            }
            let clear_selection = collection
                .has_clearable_selection(tree, control.accepted_value())
                && collection.selection_writable(tree, control);
            let clear_query = collection.has_clearable_query();
            let next_value =
                clear_selection.then(|| collection.clear_value_for(tree, control.accepted_value()));
            (
                clear_selection,
                clear_query,
                next_value,
                collection.parts.input,
            )
        };
        if !clear_selection && !clear_query {
            return None;
        }
        let edit = if let Some(next_value) = next_value {
            let edit = self.submit_collection_value(tree, store, id, origin, next_value, None)?;
            if let Some(collection) = self.collection_mut(id) {
                collection.pending_clear = Some(edit);
            }
            self.project(tree, id);
            edit
        } else {
            if let Some(collection) = self.collection_mut(id) {
                collection.inline_input_value = SmolStr::default();
                collection.clear_query();
                collection.querying = false;
                collection.editor_edited = false;
                collection.parts.chip_cursor = None;
            }
            self.project(tree, id);
            self.collection_event_key(id, origin.seat)?
        };
        if let Some(input) = input
            && tree.is_painted(input)
            && tree.focused_for_seat(origin.seat) != Some(input)
        {
            let _ = tree.set_focus_for_seat(origin.surface, origin.seat, input);
        }
        Some(edit)
    }

    pub(in crate::runtime) fn sync_collection_editor_text(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        node: NodeId,
    ) {
        let mut changed_palette = false;
        if let Some(collection) = self
            .collection_mut(id)
            .filter(|collection| collection.parts.input == Some(node))
            && let Some(edit) = tree.text_edit(node)
        {
            let draft = SmolStr::from(edit.draft());
            collection.inline_input_value = draft.clone();
            if collection.palette() && collection.filter_query != draft {
                collection.apply_query(tree, draft);
                changed_palette = true;
            }
        }
        if changed_palette {
            self.project(tree, id);
        }
    }

    pub(in crate::runtime) fn settle_published_palette_editors(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        mount: &fret_data::runtime::MountedBundle,
    ) {
        let instance = mount.root_instance();
        let Some(controls) = self.mount_controls.get(&instance) else {
            return;
        };
        let ids: SmallVec<[ControlId; 4]> = controls
            .ids
            .iter()
            .copied()
            .filter(|&id| {
                self.collection(id).is_some_and(|collection| {
                    collection.palette()
                        && !collection.input_value_conflict
                        && collection.parts.input.is_some()
                })
            })
            .collect();
        for id in ids {
            let Some((root, draft)) = self.state(id).and_then(|control| {
                let Behavior::Collection(collection) = &control.behavior else {
                    return None;
                };
                if collection.composing(tree) {
                    return None;
                }
                let input = collection.parts.input?;
                tree.text_value_binding(input)?;
                let draft = SmolStr::from(tree.text_edit(input)?.draft());
                (collection.inline_input_value != draft || collection.filter_query != draft)
                    .then_some((control.root, draft))
            }) else {
                continue;
            };
            if let Some(collection) = self.collection_mut(id) {
                collection.inline_input_value = draft.clone();
                if collection.filter_query != draft {
                    collection.apply_query(tree, draft.clone());
                }
            }
            self.project(tree, id);
            if mount.has_controller_output(root, "query") {
                mount.publish_controller_output(store, root, "query", &UiValue::from(draft));
            }
        }
    }

    pub(super) fn read_collection_editor(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        input: NodeId,
        update: QueryUpdate,
    ) -> bool {
        let Some(text) = text_label(tree, input)
            .or_else(|| tree.text_edit(input).map(|edit| edit.draft().into()))
        else {
            return false;
        };
        let Some(control) = self.controls.get_mut(id) else {
            return false;
        };
        let Behavior::Collection(collection) = &mut control.behavior else {
            return false;
        };
        let changed = collection.inline_input_value != text;
        if collection.exiting {
            if matches!(update, QueryUpdate::Preedit)
                || !changed && !matches!(update, QueryUpdate::Committed)
            {
                return false;
            }
            collection.end_exit(tree, &mut self.owners);
        }
        collection.inline_input_value = text.clone();
        if matches!(update, QueryUpdate::Preedit)
            || collection.querying
                && collection.filter_query == text
                && !matches!(update, QueryUpdate::Committed)
            || !(changed || collection.querying || matches!(update, QueryUpdate::Committed))
        {
            return false;
        }
        collection.editor_edited = true;
        collection.apply_query(tree, text);
        self.track_collection_reveal(id);
        true
    }

    pub(super) fn update_collection_query(
        &mut self,
        input: &mut RoutedInput<'_>,
        id: ControlId,
        target: NodeId,
    ) -> bool {
        let update = if matches!(input.event, InputEvent::TextCommit(_)) {
            QueryUpdate::Committed
        } else {
            QueryUpdate::Edited
        };
        self.apply_collection_editor(input.tree, input.surface, input.seat, id, target, update)
    }

    pub(in crate::runtime) fn semantic_collection_edit(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatId,
        id: ControlId,
        target: NodeId,
    ) -> bool {
        if !self.collection(id).is_some_and(|collection| {
            collection.editable() && collection.parts.input == Some(target)
        }) || tree.marked_range_utf16(target).is_some()
        {
            return false;
        }
        self.apply_collection_editor(tree, surface, seat, id, target, QueryUpdate::Committed);
        true
    }

    fn apply_collection_editor(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        seat: SeatId,
        id: ControlId,
        target: NodeId,
        update: QueryUpdate,
    ) -> bool {
        if !self.read_collection_editor(tree, id, target, update) {
            return false;
        }
        let source = tree.active_input_device_for_seat(seat).source();
        if !matches!(update, QueryUpdate::Preedit)
            && let Some(control) = self.state(id)
            && let Behavior::Collection(collection) = &control.behavior
            && collection.palette()
        {
            let root = control.root;
            let payload = UiValue::from(collection.filter_query());
            let _ = self.emit_control_action(
                tree,
                id,
                EditOrigin {
                    target: root,
                    surface,
                    seat,
                    source,
                },
                "query_change",
                Some(payload),
            );
        }
        self.clear_pending_ime_announcement(id);
        self.request_collection_open(tree, surface, id, seat, source);
        self.project(tree, id);
        true
    }
}
