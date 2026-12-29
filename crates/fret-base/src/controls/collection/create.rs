use crate::controls::ControlAdmission;
use crate::typeahead::fold_case;

use super::*;

#[derive(Debug, Default)]
pub(super) struct CreateOption {
    enabled: Option<bool>,
    template: Option<SmolStr>,
    candidate: Option<(SmolStr, SmolStr)>,
    pub(super) active_seat: Option<SeatId>,
}

impl CreateOption {
    pub(super) fn configure(&mut self, enabled: Option<bool>, template: Option<SmolStr>) {
        if self.enabled != enabled || self.template != template {
            self.enabled = enabled;
            self.template = template;
            self.candidate = None;
        }
    }

    pub(super) fn refresh(
        &mut self,
        query: &str,
        items: &[OptionItem],
        selected: &FxHashMap<RowKey, remote::ChipMetadata>,
    ) {
        let query = query.trim();
        if self.enabled != Some(true)
            || query.is_empty()
            || items.iter().any(|item| {
                equal_ignoring_case(query, &item.label)
                    || equal_ignoring_case(query, &key_text(&item.value))
            })
            || selected_match(selected, query)
        {
            self.candidate = None;
            self.active_seat = None;
        } else if self.candidate.as_ref().is_none_or(|(old, _)| old != query) {
            let template = self.template.as_deref().unwrap_or(r#"Create "{query}""#);
            let mut label = smol_str::SmolStrBuilder::new();
            let mut pieces = template.split("{query}");
            if let Some(first) = pieces.next() {
                label.push_str(first);
            }
            for piece in pieces {
                label.push_str(query);
                label.push_str(piece);
            }
            self.candidate = Some((query.into(), label.finish()));
        }
    }
}

fn selected_match(selected: &FxHashMap<RowKey, remote::ChipMetadata>, query: &str) -> bool {
    selected.iter().any(|(key, item)| {
        equal_ignoring_case(query, &key_text(&key.to_value()))
            || item
                .label
                .as_deref()
                .is_some_and(|label| equal_ignoring_case(query, label))
    })
}

fn equal_ignoring_case(left: &str, right: &str) -> bool {
    if left.is_ascii() && right.is_ascii() {
        left.eq_ignore_ascii_case(right)
    } else {
        fold_case(left) == fold_case(right)
    }
}

impl Collection {
    pub(super) fn create_row(&self) -> Option<(NodeId, &SmolStr, &SmolStr)> {
        let (query, label) = self.create.candidate.as_ref()?;
        (!self.blocked() && self.open.presented).then_some((
            self.parts.create_option?,
            query,
            label,
        ))
    }

    pub(super) fn create_is_active(&self, tree: &UiTree, seat: SeatId) -> bool {
        self.create_row().is_some()
            && self.active_chip(tree).is_none()
            && (self.create.active_seat == Some(seat) || self.len() == 0)
    }

    // Existing multi-select skins without a create part use a verbatim Enter intent.
    pub(super) fn implicit_create_query(&self) -> Option<&str> {
        (self.create.enabled.is_none()
            && self.parts.create_option.is_none()
            && self.multi_combobox()
            && !self.filter_query.is_empty()
            && !selected_match(&self.selected_items, self.filter_query.trim()))
        .then_some(self.filter_query())
    }
}

impl BaseRuntime {
    pub(super) fn highlight_create(
        &mut self,
        tree: &mut UiTree,
        surface: NodeId,
        id: ControlId,
        seat: SeatId,
        reveal: bool,
    ) {
        let Some(collection) = self.collection_mut(id) else {
            return;
        };
        let Some((row, _, _)) = collection.create_row() else {
            return;
        };
        let changed = collection.create.active_seat.replace(seat) != Some(seat);
        collection.focus.cancel(seat);
        if changed {
            self.project(tree, id);
        }
        if reveal
            && let Some(content) = self
                .collection(id)
                .and_then(|collection| collection.content)
        {
            if tree.has_pending_layer_reveal(content) {
                tree.reveal_after_layout(content, row);
            } else {
                let _ = tree.scroll_into_view(surface, row);
            }
        }
    }

    pub(super) fn create_origin(
        &self,
        tree: &UiTree,
        id: ControlId,
        origin: EditOrigin,
    ) -> Option<EditOrigin> {
        let collection = self.collection(id)?;
        let (row, _, _) = collection.create_row()?;
        let editor = collection.parts.input?;
        if collection.composing(tree)
            || tree.semantic_flags(editor).contains(F::SECRET)
            || !ControlAdmission::Routed(origin.surface, origin.seat).allows(
                tree,
                editor,
                Interaction::Edit,
            )
            || !ControlAdmission::Routed(origin.surface, origin.seat).allows(
                tree,
                row,
                Interaction::Edit,
            )
        {
            return None;
        }
        [row, editor].into_iter().find_map(|target| {
            self.control_action_route(id, target, CREATE)
                .map(|_| EditOrigin { target, ..origin })
        })
    }

    pub(super) fn activate_create(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        let origin = self.create_origin(tree, id, origin)?;
        let (_, query, _) = self.collection(id)?.create_row()?;
        self.emit_control_action(
            tree,
            id,
            origin,
            CREATE,
            Some(UiValue::from(query.as_str())),
        )
    }
}
