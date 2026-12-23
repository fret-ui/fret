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

impl Collection {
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
            && let Some(fret_core::layout::AxisSizing::Fixed(fret_core::layout::Length::Px(step))) =
                tree.style(marker).and_then(|s| s.w)
            && step > 0.0
        {
            self.project_inline_guides(tree, step);
        }
        let owner = self.editor_owner(control);
        if !self.exiting {
            for &row in &self.rows {
                if !self.external || self.live_row(tree, row) {
                    self.project_row(projector, tree, control, owner, row);
                }
            }
        }
        self.project_owner(projector, tree, control);
        if self.exiting {
            return;
        }
        if self.editable() {
            if let Some(content) = self.content {
                tree.set_focus_on_pointer(content, FocusOnPointer::KeepPrior);
            }
            for node in [self.parts.input, self.parts.close].into_iter().flatten() {
                tree.set_focus_on_pointer(node, FocusOnPointer::Local);
            }
        }
        if let Some(empty) = self.parts.empty {
            tree.set_control_hidden(empty, self.blocked() || self.len() != 0);
        }
        if let Some(loading) = control.part(LOADING) {
            tree.set_control_hidden(loading, !self.loading());
        }
        if let Some(failure) = control.part(FAILURE) {
            tree.set_control_hidden(failure, !self.results_error());
        }
        let chip = self.active_chip(tree);
        let group_nodes: SmallVec<[NodeId; 16]> = control
            .parts
            .iter()
            .filter_map(|part| (part.owner.part == GROUP).then_some(part.node))
            .collect();
        let mut visible_groups: SmallVec<[NodeId; 16]> = SmallVec::new();
        if !group_nodes.is_empty() && !self.blocked() {
            for &row in &self.rows {
                let index = self.row_index(row);
                let visible = self.position(index).is_some()
                    && (if self.registered_palette() {
                        self.results.get(index).is_some()
                    } else {
                        self.items.get(index).is_some()
                    });
                if !visible {
                    continue;
                }
                for ancestor in successors(tree.parent(row.node), |&id| tree.parent(id))
                    .take_while(|&id| id != control.root)
                {
                    if group_nodes.contains(&ancestor) && !visible_groups.contains(&ancestor) {
                        visible_groups.push(ancestor);
                    }
                }
            }
        }
        let mut seen_visible_group = false;
        for part in control.parts.iter().filter(|part| {
            matches!(
                part.owner.part,
                GROUP | CONTENT | RESULTS | CHIP | CHIP_REMOVE
            )
        }) {
            let mut projection = Projection::default();
            match part.owner.part {
                GROUP | CONTENT | RESULTS => {
                    projection.semantics.multiselectable =
                        part.owner.part == CONTENT && self.multiple;
                    self.project_status(tree, &mut projection);
                    if part.owner.part == GROUP {
                        projection.semantics.labelled_by =
                            self.parts.labels.get(&part.node).copied();
                        let group_visible = !self.blocked() && visible_groups.contains(&part.node);
                        tree.set_control_hidden(part.node, !group_visible);
                        if group_visible {
                            projection.attr(
                                "data-group-position",
                                if !seen_visible_group {
                                    seen_visible_group = true;
                                    "first"
                                } else {
                                    "subsequent"
                                },
                            );
                        }
                    }
                }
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
                            projection.attr("data-disabled", "true");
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
        if let Some(label) = self.parts.value_label {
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
                projection.attr("data-placeholder", "true");
            }
            projector.project(tree, control.spec, label, Some(VALUE_LABEL), projection);
        }
        if let Some(close) = self.parts.close {
            activation(tree, close, FocusMode::All, ControlKeys::empty());
        }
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
            let Some(AxisSizing::Fixed(Length::Px(width))) = tree.style(indent).and_then(|s| s.w)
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
            if !self.blocked() && self.len() == 0 {
                "true"
            } else {
                "false"
            },
        );
        if self.results_error() {
            projection.attr("data-error", "true");
            projection.semantics.description = self.remote.failure.clone();
        }
        if self.loading() {
            projection.attr("data-loading", "true");
            let mut properties = fret_core::semantics::SemanticsProperties::default();
            properties.busy = Some(true);
            projection.semantics.properties = Some(Arc::new(properties));
        }
        if self.composing(tree) {
            projection.attr("data-composing", "true");
        }
        let count = if self.remote.stale_delivery {
            0
        } else {
            self.len()
        };
        projection.attr("data-count", count.to_string());
        projection.attr("data-query", self.filter_query.clone());
    }

    fn projected_option(&self, tree: &UiTree, control: &ControlState) -> Option<NodeId> {
        if self.blocked()
            || self.active_chip(tree).is_some()
            || self.popup() && !self.open.presented
        {
            None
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
            let row = |index: usize| LogicalFocusRow {
                key: self.items[index].key.focus_key(),
                index,
                parent: None,
            };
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
        projector.project(tree, control.spec, control.root, None, root);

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
            if !self.palette() {
                tree.set_write_bindings(input, &[]);
            }
            let chip = self.active_chip(tree);
            let mut keys = self.keys();
            if chip.is_some() {
                keys |= ControlKeys::HORIZONTAL | ControlKeys::DELETE;
            }
            activation(tree, input, FocusMode::All, keys);
            if !tree.text_commit_is_ime(input) {
                set_text(tree, input, self.inline_input_value.as_str());
            }
            self.project_opener(projector, tree, control, input, INPUT, chip.or(active));
            if tree.focused() == Some(input) && !tree.is_text_editing(input) {
                tree.set_text_editing(input, true);
            }
        }
        if let Some(trigger) = self.parts.trigger {
            let mode = if self.multi_combobox()
                && self
                    .parts
                    .input
                    .is_some_and(|input| within(tree, input, trigger))
            {
                FocusMode::Click
            } else {
                FocusMode::All
            };
            activation(tree, trigger, mode, self.navigation_keys());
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
        let results = (self.palette() && part == INPUT)
            .then_some(self.parts.results)
            .flatten();
        projection.semantics.has_popup = Some(if self.palette() && part != INPUT {
            HasPopup::Dialog
        } else {
            HasPopup::ListBox
        });
        projection
            .semantics
            .controls
            .extend(results.or(self.content));
        if !self.palette() || part == INPUT {
            projection.semantics.active_descendant = active;
        }
        let mut actions = activatable(part == TRIGGER);
        if self.popup() && (part == TRIGGER || self.parts.trigger.is_none() && !self.palette()) {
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
            projection.semantics.properties_mut().valuetext =
                Some(self.value_label(&control.accepted));
        }
        if let Some(value) = control.accepted.as_str() {
            projection.attr("data-value", value);
        }
        if let Some(feedback) = &self.field_feedback {
            feedback.apply(node, &mut projection);
        }
        projector.project(tree, control.spec, node, Some(part), projection);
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
            && self.active == Some(index);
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
        projection.attr("data-selected", if selected { "true" } else { "false" });
        if let Some(position) = position {
            let edge = match (position == 0, position + 1 == self.len()) {
                (true, true) => "only",
                (true, false) => "first",
                (false, true) => "last",
                _ => "middle",
            };
            projection.attr("data-member-edge", edge);
        }
        projection.semantics.actions = activatable(
            visible
                && enabled
                && (self.palette() || self.selection_writable(tree, control))
                && !(self.multi_combobox() && tree.pseudo_state(row.node).contains(P::READ_ONLY)),
        );
        projection.semantics.position_in_set = position.map(|index| index + 1);
        projection.semantics.size_of_set = visible.then(|| self.len());
        projection.semantics.inert = self.blocked();
        projection.semantics.aria_disabled = visible && !enabled;
        if visible && !enabled {
            projection.attr("data-disabled", "true");
        }
        if let Some(item) = option {
            projection.semantics.label = Some(item.label.clone());
            projection.attr("data-key", key_text(&item.value));
            projection.attr("data-label", item.label.clone());
            if self.palette() {
                if !item.matched.grapheme_ranges.is_empty() {
                    projection.attr(
                        "data-match-graphemes",
                        match_ranges(&item.matched.grapheme_ranges),
                    );
                }
                if let Some(label_node) = row.label {
                    apply_match_highlight(tree, label_node, &item.label, &item.matched.byte_ranges);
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
                    ink.attr("data-disabled", "true");
                }
                projector.project(tree, control.spec, node, Some(part), ink);
            }
        }
        projector.project(tree, control.spec, row.node, Some(OPTION), projection);
    }

    fn project_command_row(
        tree: &mut UiTree,
        row: Row,
        result: &CommandMatch,
        projection: &mut Projection,
    ) {
        projection.semantics.label = Some(result.label.clone());
        projection.attr("data-label", result.label.clone());
        projection.attr("data-key", result.action.0.to_string());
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
            apply_match_highlight(tree, node, &result.label, &result.matched.byte_ranges);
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
        if !result.matched.grapheme_ranges.is_empty() {
            projection.attr(
                "data-match-graphemes",
                match_ranges(&result.matched.grapheme_ranges),
            );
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

fn match_ranges(ranges: &[Range<usize>]) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    for range in ranges {
        if !text.is_empty() {
            text.push(',');
        }
        let _ = write!(text, "{}:{}", range.start, range.end);
    }
    text
}

fn apply_match_highlight(
    tree: &mut UiTree,
    node: NodeId,
    label: &str,
    byte_ranges: &[Range<usize>],
) {
    if byte_ranges.is_empty() {
        if matches!(tree.kind(node), Some(NodeKind::RichText(_))) {
            let _ = tree
                .node_mut(node)
                .and_then(|mut node| node.set_inline_text_alt(None));
        }
        set_text(tree, node, label);
        return;
    }
    let valid_ranges = byte_ranges.iter().filter(|range| {
        range.start < range.end
            && range.end <= label.len()
            && label.is_char_boundary(range.start)
            && label.is_char_boundary(range.end)
    });
    let bold = Some(FontWeight::new(700.0));
    if let Some(NodeKind::RichText(current)) = tree.kind(node)
        && current.text == label
        && current.inline_boxes.is_empty()
        && current.spans.len() == valid_ranges.clone().count()
        && current
            .spans
            .iter()
            .zip(valid_ranges.clone())
            .all(|(span, range)| {
                *span
                    == TextSpan {
                        range: range.clone(),
                        weight: bold,
                        ..TextSpan::default()
                    }
            })
    {
        return;
    }
    let spans: Vec<TextSpan> = valid_ranges
        .map(|range| TextSpan {
            range: range.clone(),
            weight: bold,
            ..TextSpan::default()
        })
        .collect();
    if spans.is_empty() {
        set_text(tree, node, label);
        return;
    }
    let rich = RichText {
        text: SmolStr::new(label),
        spans,
        inline_boxes: Vec::new(),
    };
    let _ = tree.set_rich_inline_text(node, rich, label, Vec::new());
}

fn set_text(tree: &mut UiTree, node: NodeId, text: &str) {
    if !matches!(tree.text_content(node), Some(TextContent::Plain(current)) if current == text) {
        let _ = tree.node_mut(node).and_then(|mut node| node.set_text(text));
    }
}
