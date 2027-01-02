use fret_core::{
    FocusMode, NodeKind,
    behaviors::LogicalFocusRow,
    input::FocusOnPointer,
    semantics::HasPopup,
    text::{FontWeight, RichText, TextContent, TextSpan},
};

use crate::{
    ControlProjector,
    projector::{Projection, activatable, activation},
};

use super::*;

const LISTBOX_TABLE_PROJECTION: [crate::ProjectionSpec; 1] = [project(
    None,
    Role::Table,
    P::INVALID.union(P::READ_ONLY),
    STATUS,
)];
const LISTBOX_GROUP_PROJECTION: [crate::ProjectionSpec; 1] = [project(
    None,
    Role::Group,
    P::INVALID.union(P::READ_ONLY),
    STATUS,
)];
const LISTBOX_ROW_PROJECTION: [crate::ProjectionSpec; 1] =
    [project(Some(OPTION), Role::Row, P::SELECTED, ROW_STATUS)];

fn authored_hidden(tree: &UiTree, node: NodeId) -> bool {
    tree.layout_display(node) == Some(fret_core::layout::Display::None)
        || tree
            .style(node)
            .is_some_and(|style| style.display_mode == fret_core::layout::DisplayMode::None)
}

impl Collection {
    fn select_described_by(&self, tree: &UiTree, root: NodeId) -> Option<NodeId> {
        if self.kind != ControlKind::Select {
            return None;
        }
        let trigger = self.parts.trigger?;
        if tree
            .authored_semantics(trigger)
            .is_some_and(|s| s.described_by.is_some())
        {
            return None;
        }
        self.parts
            .value_label
            .filter(|&node| crate::controls::semantic_relation_target(tree, root, node))
    }

    pub(in crate::runtime) fn relation_targets_changed(
        &self,
        tree: &UiTree,
        control: &ControlState,
    ) -> bool {
        self.kind == ControlKind::Select
            && self.projected_described_by != self.select_described_by(tree, control.root)
    }

    pub(in crate::runtime) fn sync_projected_described_by(&mut self, tree: &UiTree, root: NodeId) {
        self.projected_described_by = self.select_described_by(tree, root);
    }

    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        if self.kind == ControlKind::Listbox
            && !self.external
            && let Some(&marker) = tree.children(control.root).first()
            && tree.key(marker) == Some("indent-step")
            && let Some(fret_core::layout::AxisSizing::Length(fret_core::layout::Length::Px(step))) =
                tree.style(marker).and_then(|s| s.w)
            && step > 0.0
        {
            self.project_inline_guides(tree, step);
        }
        let owner = self.editor_owner(control);
        if self.exiting {
            self.project_owner(projector, tree, control);
            self.project_trigger_accessories(projector, tree, control);
            return;
        }
        self.project_groups(projector, tree, control);
        for &row in &self.rows {
            if !self.external || self.live_row(tree, row) {
                self.project_row(projector, tree, control, owner, row);
            }
        }
        self.project_create(projector, tree, control);
        self.project_owner(projector, tree, control);
        if self.editable() {
            if let Some(content) = self.content {
                tree.set_focus_on_pointer(content, FocusOnPointer::KeepPrior);
            }
            for node in [self.parts.input, self.parts.close].into_iter().flatten() {
                tree.set_focus_on_pointer(node, FocusOnPointer::Local);
            }
        }
        if let Some(empty) = self.parts.empty {
            tree.set_control_hidden(empty, self.blocked() || self.result_count() != 0);
        }
        if let Some(loading) = self.parts.loading {
            tree.set_control_hidden(loading, !self.loading());
        }
        if let Some(failure) = self.parts.failure {
            tree.set_control_hidden(failure, !self.results_error());
        }
        for part in control
            .parts
            .iter()
            .filter(|part| matches!(part.owner.part, CONTENT | RESULTS))
        {
            let mut projection = Projection::default();
            projection.semantics.multiselectable = part.owner.part == CONTENT && self.multiple;
            self.project_status(tree, &mut projection);
            projector.project(
                tree,
                control.spec,
                part.node,
                Some(part.owner.part),
                projection,
            );
        }
        self.project_trigger_accessories(projector, tree, control);
        if let Some(close) = self.parts.close {
            activation(tree, close, FocusMode::All, ControlKeys::empty());
        }
    }

    fn project_trigger_accessories(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let frozen_in_content = |tree: &UiTree, node: NodeId| {
            self.exiting
                && self
                    .content
                    .is_some_and(|content| within(tree, node, content))
        };
        let chip = self.active_chip(tree);
        for part in control
            .parts
            .iter()
            .filter(|part| matches!(part.owner.part, CHIP | CHIP_REMOVE))
        {
            if frozen_in_content(tree, part.node) {
                continue;
            }
            let mut projection = Projection::default();
            match part.owner.part {
                CHIP => {
                    projection.active = chip == Some(part.node);
                    if let Some(key) = self.chip_keys.get(&part.node) {
                        let metadata = self.selected_items.get(key);
                        let label = self.item_label(key);
                        let fallback = (self.has_chip_metadata && label.is_none())
                            .then(|| key_text(&key.to_value()));
                        if let Some(label) = label.or(fallback.as_ref()) {
                            projection.attr("data-label", label.clone());
                            if self.has_chip_metadata
                                || tree
                                    .authored_semantics(part.node)
                                    .is_none_or(|s| s.label.is_none())
                            {
                                projection.semantics.label = Some(label.clone());
                            }
                            if self.has_chip_metadata && tree.text_content(part.node).is_some() {
                                set_text(tree, part.node, label);
                            }
                        }
                        if !self.removable(tree, key) {
                            projection.attr_static("data-disabled", "true");
                            projection.semantics.aria_disabled = true;
                        }
                        if let Some(reason) = metadata.and_then(|item| item.reason.as_ref()) {
                            projection.attr("data-disabled-reason", reason.clone());
                            projection.semantics.description = Some(reason.clone());
                        }
                    }
                }
                CHIP_REMOVE => {
                    // Resolve the affordance from the same retained key as the chip.
                    let key = self.chip_keys.get(&part.node);
                    let removable = key.is_some_and(|key| self.removable(tree, key));
                    projection.pseudo.set(P::DISABLED, !removable);
                    if let (Some(prefix), Some(key)) = (&self.remove_prefix, key) {
                        let label = self
                            .item_label(key)
                            .cloned()
                            .unwrap_or_else(|| key_text(&key.to_value()));
                        projection.semantics.label =
                            Some(smol_str::format_smolstr!("{prefix} {label}"));
                    }
                    // A previous denial must not latch when the host restores permission.
                    let previous = tree
                        .control_semantics(part.node)
                        .map_or(P::empty(), |s| s.state);
                    let enabled = self.multi_combobox()
                        && self.selection_writable(tree, control)
                        && removable
                        && key.is_some_and(|key| self.selection.contains(key))
                        && !(tree.pseudo_state(part.node) - previous)
                            .intersects(P::DISABLED | P::READ_ONLY);
                    activation(tree, part.node, FocusMode::None, ControlKeys::empty());
                    tree.set_focus_on_pointer(part.node, FocusOnPointer::KeepPrior);
                    projection.semantics.actions = activatable(enabled);
                    projection.semantics.aria_disabled = !enabled;
                }
                _ => continue,
            }
            projector.project(
                tree,
                control.spec,
                part.node,
                Some(part.owner.part),
                projection,
            );
        }
        if let Some(label) = self.parts.value_label
            && !frozen_in_content(tree, label)
        {
            let resolved = self.value_label(&control.accepted);
            let fallback = resolved
                .is_empty()
                .then(|| {
                    tree.authored_semantics(label)
                        .and_then(|semantics| semantics.placeholder.as_deref())
                        .or_else(|| {
                            self.parts
                                .trigger
                                .and_then(|trigger| tree.authored_semantics(trigger))
                                .and_then(|semantics| semantics.placeholder.as_deref())
                        })
                        .map(SmolStr::new)
                })
                .flatten();
            let placeholder = fallback.is_some();
            set_text(tree, label, fallback.as_deref().unwrap_or(&resolved));
            let mut projection = Projection::default();
            if placeholder {
                projection.attr_static("data-placeholder", "true");
            }
            projector.project(tree, control.spec, label, Some(VALUE_LABEL), projection);
        }
        if let Some(close) = self.parts.close {
            let close_wrapper = self.palette() && Self::is_display_contents(tree, close);
            tree.set_control_suppress_default_click(close, close_wrapper);
            if close_wrapper {
                activation(tree, close, FocusMode::None, ControlKeys::empty());
                let mut projection = Projection::default();
                self.project_status(tree, &mut projection);
                projector.project_rules(
                    tree,
                    close,
                    &PALETTE_CLOSE_WRAPPER,
                    Some(CLOSE),
                    projection,
                );
            } else {
                activation(tree, close, FocusMode::All, ControlKeys::empty());
            }
        }
        if let Some(clear) = self.parts.clear
            && !frozen_in_content(tree, clear)
        {
            let has_clearable_selection = self.has_clearable_selection(tree, &control.accepted);
            let has_clearable_query = self.has_clearable_query();
            let has_clearable = has_clearable_selection || has_clearable_query;
            let actionable = has_clearable_selection && self.selection_writable(tree, control)
                || has_clearable_query;
            let enabled = actionable
                && self.clear_allowed(tree, control)
                && !self.clear_part_blocked(tree, clear);
            tree.set_control_hidden(clear, !has_clearable);
            activation(tree, clear, FocusMode::None, ControlKeys::empty());
            tree.set_focus_on_pointer(clear, FocusOnPointer::KeepPrior);
            let mut projection = Projection::default();
            projection.pseudo.set(P::DISABLED, !enabled);
            if !enabled {
                projection.attr_static("data-disabled", "true");
            }
            projection.semantics.actions = activatable(enabled);
            projection.semantics.aria_disabled = !enabled;
            projector.project(tree, control.spec, clear, Some(CLEAR), projection);
        }
    }

    pub(in crate::runtime) fn project_groups(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        if self.parts.groups.is_empty() && self.parts.separators.is_empty() {
            return;
        }
        let visible_paths = &self.parts.visible_paths;
        let mut first = true;
        for part in control.parts.iter().filter(|part| part.owner.part == GROUP) {
            let visible = visible_paths.get(&part.node) == Some(&true);
            let at_start = visible && std::mem::take(&mut first);
            let mut projection = Projection::default();
            if visible {
                projection.attr(
                    "data-group-position",
                    if at_start { "first" } else { "subsequent" },
                );
            }
            let parts = &self.parts.groups[&part.node];
            projection.semantics.labelled_by = parts.label;
            tree.set_control_hidden(part.node, !visible);
            if let Some(separator) = parts.separator {
                tree.set_control_hidden(separator, !visible || at_start);
            }
            projector.project(tree, control.spec, part.node, Some(GROUP), projection);
        }
        if !self.parts.separators.is_empty() {
            self.project_sibling_separators(tree, visible_paths);
        }
    }

    fn project_sibling_separators(&self, tree: &mut UiTree, visible: &FxHashMap<NodeId, bool>) {
        for &parent in &self.parts.separator_parents {
            let mut seen_visible = false;
            let mut pending = None;
            for index in 0..tree.children(parent).len() {
                let child = tree.children(parent)[index];
                if self.parts.separators.contains(&child) {
                    if seen_visible && !authored_hidden(tree, child) {
                        pending = Some(child);
                        seen_visible = false;
                    } else {
                        tree.set_control_hidden(child, true);
                    }
                } else if visible.get(&child) == Some(&true) {
                    if let Some(separator) = pending.take() {
                        tree.set_control_hidden(separator, false);
                    }
                    seen_visible = true;
                }
            }
            if let Some(separator) = pending {
                tree.set_control_hidden(separator, true);
            }
        }
    }

    // Cache each ancestor once. A previous projection may have hidden a whole group,
    // so only authored display and the current filter can invalidate a live row.
    pub(in crate::runtime) fn index_visible_paths(&mut self, tree: &UiTree, root: NodeId) {
        self.parts.visible_paths.clear();
        if self.blocked() {
            return;
        }
        let mut paths = std::mem::take(&mut self.parts.visible_paths);
        let boundary = self.parts.content.unwrap_or(root);
        for &row in &self.rows {
            if !self.live_row(tree, row) || self.position(self.row_index(row)).is_none() {
                continue;
            }
            let path = || {
                successors(Some(row.node), |&node| tree.parent(node))
                    .take_while(|&node| node != boundary && node != root)
            };
            let mut visible = true;
            let mut through = None;
            for node in path() {
                if let Some(&known) = paths.get(&node) {
                    visible = known;
                    break;
                }
                through = Some(node);
                if authored_hidden(tree, node)
                    || [self.parts.empty, self.parts.loading, self.parts.failure]
                        .contains(&Some(node))
                {
                    visible = false;
                    break;
                }
            }
            if let Some(last) = through {
                for node in path() {
                    paths.insert(node, visible);
                    if node == last {
                        break;
                    }
                }
            }
        }
        self.parts.visible_paths = paths;
    }

    pub(super) fn project_create(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let Some(row) = self.parts.create_option else {
            return;
        };
        let candidate = self.create_row();
        tree.set_control_hidden(row, candidate.is_none());
        activation(tree, row, FocusMode::None, ControlKeys::empty());
        tree.set_control_pointer_focus(row, self.parts.input);
        let mut projection = Projection::default();
        if let Some((_, _, label)) = candidate {
            projection.active = self.active_chip(tree).is_none()
                && (self.create.active_seat.is_some() || self.len() == 0);
            projection.semantics.label = Some(label.clone());
            projection.semantics.actions = activatable(
                !self.composing(tree)
                    && self.parts.input.is_some_and(|input| {
                        !tree
                            .semantic_flags(input)
                            .intersects(F::SECRET | F::DISABLED | F::READ_ONLY)
                    }),
            );
            projection.semantics.position_in_set = Some(self.result_count());
            projection.semantics.size_of_set = Some(self.result_count());
            if let Some(node) = self.parts.create_label {
                set_text(tree, node, label);
            }
        }
        projector.project(tree, control.spec, row, Some(CREATE_OPTION), projection);
    }

    // Walking backwards, a later sibling continues a guide only until the
    // traversal exits its parent. Deeper descendants never extend that guide.
    fn project_inline_guides(&self, tree: &mut UiTree, step: f32) {
        use fret_core::layout::{AxisSizing, Length};
        let mut following = SmallVec::<[bool; 16]>::new();
        for row in self.rows.iter().rev() {
            let Some(indent) = tree.find_by_key(row.node, "indent-guides") else {
                continue;
            };
            let Some(AxisSizing::Length(Length::Px(width))) = tree.style(indent).and_then(|s| s.w)
            else {
                continue;
            };
            let depth = ((width / step).round() as usize).min(self.rows.len());
            following.resize(depth + 1, false);
            if let Some(layer) = tree.find_by_key(indent, "guide-strokes") {
                let spans = (0..depth).filter_map(|i| {
                    let continues = following[i + 1];
                    (continues || i + 1 == depth).then_some((i, if continues { 1.0 } else { 0.5 }))
                });
                crate::runtime::tree_view::project_guides(tree, layer, step, spans);
            }
            following[depth] = true;
        }
    }

    fn project_status(&self, tree: &UiTree, projection: &mut Projection) {
        projection.pseudo.set(P::OPEN, self.open.presented);
        projection.state = Some(if self.open.presented {
            "open"
        } else if self.popup() {
            "closed"
        } else {
            "idle"
        });
        projection.attr(
            "data-open",
            if self.open.presented { "true" } else { "false" },
        );
        projection.attr(
            "data-empty",
            if !self.blocked() && self.result_count() == 0 {
                "true"
            } else {
                "false"
            },
        );
        if self.results_error() {
            projection.attr_static("data-error", "true");
            projection.semantics.description = self.remote.failure.clone();
        }
        if self.loading() {
            projection.attr_static("data-loading", "true");
            let mut properties = fret_core::semantics::SemanticsProperties::default();
            properties.busy = Some(true);
            projection.semantics.properties = Some(Arc::new(properties));
        }
        if self.composing(tree) {
            projection.attr_static("data-composing", "true");
        }
        let count = if self.remote.stale_delivery {
            0
        } else {
            self.result_count()
        };
        projection.attr("data-count", smol_str::format_smolstr!("{count}"));
        projection.attr("data-query", self.filter_query.clone());
    }

    fn projected_option(&self, tree: &UiTree, control: &ControlState) -> Option<NodeId> {
        if self.blocked()
            || self.active_chip(tree).is_some()
            || self.popup() && !self.open.presented
        {
            None
        } else if let Some((row, _, _)) = self.create_row()
            && self.create_is_active(tree, SeatId::PRIMARY)
        {
            Some(row)
        } else if self
            .focus
            .cursors()
            .any(|(seat, _)| seat != SeatId::PRIMARY)
        {
            self.activation_index(tree, &control.accepted, SeatId::PRIMARY)
                .and_then(|index| self.eligible_bound_node(tree, index))
        } else {
            self.active_node(tree)
        }
    }

    // Roving between chips changes only the navigation target. Never reinitialize the
    // input or publish a cached query over a native edit in progress.
    pub(super) fn project_chip_navigation(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let Some(input) = self.parts.input else {
            return;
        };
        let chip = self.active_chip(tree);
        for part in control.parts.iter().filter(|part| part.owner.part == CHIP) {
            tree.set_state_attr(
                part.node,
                projector.channel(),
                "data-active",
                (chip == Some(part.node)).then_some("true"),
            );
        }
        if self.open.presented && !self.exiting {
            for &row in &self.rows {
                if self.active == Some(self.row_index(row))
                    && (!self.external || self.live_row(tree, row))
                {
                    self.project_row(projector, tree, control, Some(input), row);
                }
            }
        }
        let mut keys = self.keys();
        if chip.is_some() {
            keys |= ControlKeys::HORIZONTAL | ControlKeys::DELETE;
        }
        activation(tree, input, FocusMode::All, keys);
        self.project_opener(
            projector,
            tree,
            control,
            input,
            INPUT,
            chip.or_else(|| self.projected_option(tree, control)),
        );
    }

    pub(in crate::runtime) fn project_owner(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        let mut root = Projection {
            pseudo: control.projected_state(),
            ..Default::default()
        };
        self.project_status(tree, &mut root);
        root.pseudo
            .set(P::READ_ONLY, !self.editable() && !control.writable());
        if let Some(value) = control.accepted.as_str() {
            root.attr("data-value", value);
        }
        let active = self.projected_option(tree, control);
        if self.external
            && let Some(owner) = self.editor_owner(control)
        {
            let row =
                |index: usize| LogicalFocusRow::new(self.items[index].key.focus_key(), index, None);
            let default = self
                .selected_index(tree, &control.accepted)
                .or_else(|| self.initial_active(tree))
                .map(row);
            let cursors: SmallVec<[_; 4]> = self
                .focus
                .cursors()
                .filter_map(|(seat, key)| Some((seat, row(self.focus_index(tree, key)?))))
                .collect();
            tree.set_logical_focus_cursors(owner, default, cursors);
        }
        if !self.popup() {
            let focus = if self.parts.empty.is_some() && self.len() == 0 {
                FocusMode::None
            } else {
                FocusMode::All
            };
            activation(tree, control.root, focus, self.keys());
            root.semantics.active_descendant = active;
            root.semantics.multiselectable = self.multiple;
            root.semantics.actions = activatable(control.writable() && active.is_some());
        }
        if self.kind == ControlKind::Listbox {
            match tree.authored_semantics(control.root).map(|s| s.role) {
                Some(Role::Table) => {
                    projector.project_rules(
                        tree,
                        control.root,
                        &LISTBOX_TABLE_PROJECTION,
                        None,
                        root,
                    );
                }
                Some(Role::Group) => {
                    projector.project_rules(
                        tree,
                        control.root,
                        &LISTBOX_GROUP_PROJECTION,
                        None,
                        root,
                    );
                }
                _ => {
                    projector.project(tree, control.spec, control.root, None, root);
                }
            }
        } else {
            projector.project(tree, control.spec, control.root, None, root);
        }

        let frozen_input = self.parts.input.filter(|&input| {
            self.exiting
                && self
                    .content
                    .is_some_and(|content| within(tree, input, content))
        });
        if let Some(input) = frozen_input {
            set_text(tree, input, &self.inline_input_value);
            self.project_opener(projector, tree, control, input, INPUT, None);
        }
        if let Some(input) = self
            .parts
            .input
            .filter(|&input| Some(input) != frozen_input)
        {
            if !matches!(tree.text_content(input), Some(TextContent::Plain(_))) {
                set_text(tree, input, "");
            }
            let config = tree
                .text_edit(input)
                .and_then(|edit| edit.config())
                .unwrap_or_default();
            tree.set_text_input(
                input,
                Some(config.with(|config| {
                    config.multiline = false;
                    config.clear_on_escape = false;
                })),
            );
            if let Some(binding) = self.query_binding {
                // Publish through the native editor so IME, commit policy and undo remain intact.
                tree.set_write_binding(input, "value", Some(binding));
            } else if !self.palette() {
                tree.set_write_binding(input, "value", None);
            }
            let chip = self.active_chip(tree);
            let mut keys = self.keys();
            if chip.is_some() {
                keys |= ControlKeys::HORIZONTAL | ControlKeys::DELETE;
            }
            activation(tree, input, FocusMode::All, keys);
            if !tree.text_commit_is_ime(input) && !(self.palette() && self.input_value_conflict) {
                set_text(tree, input, self.inline_input_value.as_str());
            }
            self.project_opener(projector, tree, control, input, INPUT, chip.or(active));
            if tree.focused() == Some(input)
                && tree.window_has_focus(input)
                && !tree.is_text_editing(input)
            {
                tree.set_text_editing(input, true);
            }
        }
        if let Some(trigger) = self.parts.trigger {
            let trigger_wrapper = self.palette() && Self::is_display_contents(tree, trigger);
            tree.set_control_suppress_default_click(trigger, trigger_wrapper);
            if trigger_wrapper {
                activation(tree, trigger, FocusMode::None, ControlKeys::empty());
                tree.set_focus_on_pointer(trigger, FocusOnPointer::Default);
                let mut projection = Projection {
                    pseudo: control.projected_state(),
                    ..Default::default()
                };
                self.project_status(tree, &mut projection);
                projector.project_rules(
                    tree,
                    trigger,
                    &PALETTE_TRIGGER_WRAPPER,
                    Some(TRIGGER),
                    projection,
                );
            } else {
                let inline_toggle = self.has_inline_input(tree) && !self.multi_combobox();
                let mode = if self.multi_combobox()
                    && self
                        .parts
                        .input
                        .is_some_and(|input| within(tree, input, trigger))
                {
                    FocusMode::Click
                } else if inline_toggle {
                    FocusMode::None
                } else {
                    FocusMode::All
                };
                activation(
                    tree,
                    trigger,
                    mode,
                    if inline_toggle {
                        ControlKeys::empty()
                    } else {
                        self.navigation_keys()
                    },
                );
                tree.set_focus_on_pointer(
                    trigger,
                    if inline_toggle {
                        FocusOnPointer::KeepPrior
                    } else {
                        FocusOnPointer::Default
                    },
                );
                self.project_opener(
                    projector,
                    tree,
                    control,
                    trigger,
                    TRIGGER,
                    (!self.editable()).then_some(active).flatten(),
                );
            }
        }
    }

    fn project_opener(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
        node: NodeId,
        part: PartId,
        active: Option<NodeId>,
    ) {
        let mut projection = Projection {
            pseudo: control.projected_state(),
            ..Default::default()
        };
        self.project_status(tree, &mut projection);
        projection.active =
            part == INPUT && self.multi_combobox() && self.active_chip(tree).is_some();
        projection.pseudo.set(
            P::READ_ONLY,
            part != INPUT && !self.palette() && !control.writable(),
        );
        let inline_toggle = self.has_inline_input(tree) && !self.multi_combobox();
        let inline_button = part == TRIGGER && inline_toggle;
        let results = (self.palette() && part == INPUT)
            .then_some(self.parts.results)
            .flatten();
        projection.semantics.has_popup =
            (!inline_button).then_some(if self.palette() && part != INPUT {
                HasPopup::Dialog
            } else {
                HasPopup::ListBox
            });
        let single_control = results.or(self.content);
        if (!self.palette() || part == INPUT) && !inline_button {
            projection.semantics.active_descendant = active;
        }
        let mut actions = activatable(
            part == TRIGGER && (!inline_button || !tree.pseudo_state(node).contains(P::DISABLED)),
        );
        if self.popup()
            && ((part == TRIGGER && !inline_toggle)
                || (part == INPUT
                    && (self.parts.trigger.is_none() || inline_toggle)
                    && !self.palette()))
        {
            actions.set(
                fret_core::semantics::SemanticsActions::EXPAND,
                !self.open.presented,
            );
            actions.set(
                fret_core::semantics::SemanticsActions::COLLAPSE,
                self.open.presented,
            );
        }
        projection.semantics.actions = actions;
        if self.kind == ControlKind::Select && part == TRIGGER {
            let described_by = self.select_described_by(tree, control.root);
            if tree
                .authored_semantics(node)
                .is_none_or(|s| s.described_by.is_none())
            {
                projection.semantics.described_by = described_by;
            }
            let label = self.value_label(&control.accepted);
            if let Some(existing) = tree
                .control_semantics(node)
                .and_then(|s| s.properties.as_ref())
                .filter(|props| props.valuetext.as_deref() == Some(label.as_str()))
            {
                projection.semantics.properties = Some(Arc::clone(existing));
            } else {
                projection.semantics.properties_mut().valuetext = Some(label);
            }
        }
        if let Some(value) = control.accepted.as_str() {
            projection.attr("data-value", value);
        }
        if let Some(feedback) = &self.field_feedback {
            feedback.apply(node, &mut projection);
        }
        if inline_button {
            projector.project_rules_with_single_control(
                tree,
                node,
                &[INLINE_TRIGGER_PROJECTION],
                Some(part),
                projection,
                single_control,
            );
        } else {
            projector.project_with_single_control(
                tree,
                control.spec,
                node,
                Some(part),
                projection,
                single_control,
            );
        }
    }

    pub(super) fn project_row(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
        owner: Option<NodeId>,
        row: Row,
    ) {
        let index = self.row_index(row);
        let command = self
            .registered_palette()
            .then(|| self.results.get(index))
            .flatten();
        let option = (!self.registered_palette())
            .then(|| self.items.get(index))
            .flatten();
        let position = self.position(index);
        let visible =
            !self.blocked() && position.is_some() && (command.is_some() || option.is_some());
        tree.set_control_hidden(row.node, !visible);
        activation(tree, row.node, FocusMode::None, ControlKeys::empty());
        tree.set_control_pointer_focus(row.node, owner);
        let highlighted = !self.blocked()
            && self.active_chip(tree).is_none()
            && (!self.popup() || self.open.presented)
            && self.active == Some(index)
            && self.create.active_seat.is_none();
        let eligibility = self.eligibility(tree, index);
        let enabled = eligibility.is_selectable();
        let selected = if self.palette() {
            enabled && highlighted
        } else {
            option.is_some_and(|item| self.selection.contains(&item.key))
        };
        let mut projection = Projection {
            active: highlighted,
            state: Some(if selected { "selected" } else { "idle" }),
            ..Default::default()
        };
        projection.pseudo.set(P::SELECTED, selected);
        projection.attr_bool("data-selected", selected);
        if let Some(position) = position {
            let edge = match (position == 0, position + 1 == self.len()) {
                (true, true) => "only",
                (true, false) => "first",
                (false, true) => "last",
                _ => "middle",
            };
            projection.attr_static("data-member-edge", edge);
        }
        projection.semantics.actions = activatable(
            visible
                && enabled
                && (self.palette() || self.selection_writable(tree, control))
                && !(self.multi_combobox() && tree.pseudo_state(row.node).contains(P::READ_ONLY)),
        );
        projection.semantics.position_in_set = position.map(|index| index + 1);
        projection.semantics.size_of_set = visible.then(|| self.result_count());
        projection.semantics.inert = self.blocked();
        projection.semantics.aria_disabled = visible && !enabled;
        if visible && !enabled {
            projection.attr_static("data-disabled", "true");
        }
        if let Some(item) = option {
            projection.semantics.label = Some(item.label.clone());
            projection.attr("data-key", key_text(&item.value));
            projection.attr("data-label", item.label.clone());
            if self.editable() || self.kind == ControlKind::Select {
                if !item.match_graphemes.is_empty() {
                    projection.attr("data-match-graphemes", item.match_graphemes.clone());
                }
                if let Some(label_node) = row.label {
                    self.project_match(tree, label_node, item);
                }
            }
        }
        if let Some(result) = command {
            Self::project_command_row(tree, row, result, &mut projection);
        }
        if self.registered_palette() {
            for (part, node) in [(OPTION_LABEL, row.label), (SHORTCUT, row.shortcut)] {
                let Some(node) = node else { continue };
                let mut ink = Projection::default();
                if visible && !enabled {
                    ink.attr_static("data-disabled", "true");
                }
                projector.project(tree, control.spec, node, Some(part), ink);
            }
        }
        if self.kind == ControlKind::Listbox
            && tree
                .authored_semantics(row.node)
                .is_some_and(|semantics| semantics.role == Role::Row)
        {
            projector.project_rules(
                tree,
                row.node,
                &LISTBOX_ROW_PROJECTION,
                Some(OPTION),
                projection,
            );
        } else {
            projector.project(tree, control.spec, row.node, Some(OPTION), projection);
        }
    }

    fn project_command_row(
        tree: &mut UiTree,
        row: Row,
        result: &CommandMatch,
        projection: &mut Projection,
    ) {
        projection.semantics.label = Some(result.label.clone());
        projection.attr("data-label", result.label.clone());
        projection.attr("data-key", smol_str::format_smolstr!("{}", result.action.0));
        if let Some(shortcut) = &result.shortcut {
            projection.attr("data-shortcut", shortcut.clone());
            let properties = projection
                .semantics
                .properties
                .get_or_insert_with(Default::default);
            std::sync::Arc::make_mut(properties).keyshortcuts = Some(shortcut.clone());
        }
        if let Some(node) = row.label.or_else(|| {
            matches!(
                tree.text_content(row.node),
                Some(TextContent::Plain(_) | TextContent::Rich(_))
            )
            .then_some(row.node)
        }) {
            apply_match_highlight(tree, node, &result.label, result.matched.byte_ranges());
        }
        if let Some(node) = row.shortcut {
            set_text(tree, node, result.shortcut.as_deref().unwrap_or_default());
        }
        let reason = match &result.availability {
            CommandAvailability::Disabled { reason } => reason.as_ref(),
            _ => None,
        };
        if let Some(reason) = reason {
            projection.semantics.description = Some(reason.clone());
            projection.attr("data-disabled-reason", reason.clone());
        }
        if let Some(node) = row.reason {
            set_text(tree, node, reason.map_or("", SmolStr::as_str));
        }
        if !result.matched.grapheme_ranges().is_empty() {
            projection.attr(
                "data-match-graphemes",
                match_ranges(result.matched.grapheme_ranges()),
            );
        }
    }

    fn project_match(&self, tree: &mut UiTree, node: NodeId, item: &OptionItem) {
        let label = item.visible_label.as_deref().unwrap_or(&item.label);
        let current = tree.text_content(node);
        // Virtual adapters supply the display label for recycled plain-text slots.
        if let Some(TextContent::Plain(text)) = current
            && (item.matched.byte_ranges().is_empty() || !self.external && text != label)
        {
            return;
        }
        let mut styles = self
            .match_styles
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Only undo the exact rich-text value installed by this controller.
        match current {
            Some(TextContent::Plain(_)) => {}
            Some(TextContent::Rich(rich))
                if styles
                    .get(&node)
                    .is_some_and(|style| style.as_ptr() == Arc::as_ptr(rich)) => {}
            _ => return,
        }
        apply_match_highlight(tree, node, label, item.matched.byte_ranges());
        if let Some(NodeKind::RichText(current)) = tree.kind(node) {
            styles.insert(node, Arc::downgrade(current));
        } else {
            styles.remove(&node);
        }
    }

    pub(super) fn value_label(&self, value: &UiValue) -> SmolStr {
        if let Some(text) = &self.free_text
            && value.as_str() == Some(text.as_str())
        {
            return text.clone();
        }
        let mut labels = row_keys(value).filter_map(|key| self.item_label(&key));
        if self.multiple {
            labels
                .map(SmolStr::as_str)
                .collect::<Vec<_>>()
                .join(", ")
                .into()
        } else {
            labels.next().cloned().unwrap_or_default()
        }
    }
}

pub(super) fn match_ranges(ranges: &[Range<usize>]) -> SmolStr {
    use std::fmt::Write;
    let mut text = smol_str::SmolStrBuilder::new();
    for (index, range) in ranges.iter().enumerate() {
        if index != 0 {
            text.push_str(",");
        }
        let _ = write!(text, "{}:{}", range.start, range.end);
    }
    text.finish()
}

fn apply_match_highlight(
    tree: &mut UiTree,
    node: NodeId,
    label: &str,
    byte_ranges: &[Range<usize>],
) {
    let valid_ranges = byte_ranges
        .iter()
        .filter(|range| range.start < range.end && label.get((*range).clone()).is_some());
    if valid_ranges.clone().next().is_none() {
        if matches!(tree.kind(node), Some(NodeKind::RichText(_))) {
            let _ = tree
                .node_mut(node)
                .and_then(|mut node| node.set_inline_text_alt(None));
        }
        set_text(tree, node, label);
        return;
    }
    let bold = Some(FontWeight::new(700.0));
    if let Some(NodeKind::RichText(current)) = tree.kind(node)
        && current.text() == label
        && current.inline_boxes().is_empty()
        && current.spans().len() == valid_ranges.clone().count()
        && current
            .spans()
            .iter()
            .zip(valid_ranges.clone())
            .all(|(span, range)| *span == TextSpan::new(range.clone()).with_weight(bold))
    {
        return;
    }
    let spans: Vec<TextSpan> = valid_ranges
        .map(|range| TextSpan::new(range.clone()).with_weight(bold))
        .collect();
    let rich = RichText::new(SmolStr::new(label)).with_spans(spans);
    let _ = tree.set_rich_inline_text(node, rich, label, Vec::new());
}

fn set_text(tree: &mut UiTree, node: NodeId, text: &str) {
    if !matches!(tree.text_content(node), Some(TextContent::Plain(current)) if current == text) {
        let _ = tree.node_mut(node).and_then(|mut node| node.set_text(text));
    }
}
