use super::*;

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

    pub(in crate::runtime) fn preserves_editor_on_accept(
        &self,
        tree: &UiTree,
        key: EditKey,
    ) -> bool {
        self.multi_combobox() || self.query_changed_since_submit(key) || self.has_active_ime(tree)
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
        self.reveal_after_layout = true;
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

    pub(super) fn sync_bound_query(&mut self, tree: &UiTree) -> bool {
        if !self.composing(tree)
            && std::mem::take(&mut self.query_read_pending)
            && (self.bound_query.is_some() || self.kind == ControlKind::Select)
        {
            let query = self.bound_query.clone().unwrap_or_default();
            if self.editable() {
                self.inline_input_value = query.clone();
            }
            if self.filter_query != query {
                self.apply_query(tree, query);
                return true;
            }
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

    pub(in crate::runtime) fn sync_collection_editor_text(
        &mut self,
        tree: &UiTree,
        id: ControlId,
        node: NodeId,
    ) {
        if let Some(collection) = self
            .collection_mut(id)
            .filter(|collection| collection.parts.input == Some(node))
            && let Some(edit) = tree.text_edit(node)
        {
            collection.inline_input_value = edit.draft().into();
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
        self.clear_pending_ime_announcement(id);
        self.request_collection_open(
            tree,
            surface,
            id,
            seat,
            tree.active_input_device_for_seat(seat).source(),
        );
        self.project(tree, id);
        true
    }
}
