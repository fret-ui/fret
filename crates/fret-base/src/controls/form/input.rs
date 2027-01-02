//! Text binding, edit notifications and keyboard routing for fields and PINs.

use super::spec::SLOT;
use super::submission::SubmitWrite;
use super::target::{FieldTargets, FieldValueOwner};
use super::{FormBehavior, PinPasteSnapshot};
use crate::controls::Behavior;
use crate::runtime::input::RoutedInput;
use crate::runtime::{BaseRuntime, ControlEvent, ControlInput};
use crate::{ControlId, ControlKind, ControlState, EditOrigin, ValuePort};
use fret_core::semantics::SemanticsFlags;
use fret_core::{
    ChangeReason, ChangeSource, CommitPolicy, EventKind, InputEvent, KeyCode, NodeId, SeatId,
    UiTree,
};
use fret_data::{DataStore, UiValue};
use unicode_segmentation::UnicodeSegmentation;

impl ControlState {
    pub(super) fn text_channel(
        &self,
        store: &DataStore,
    ) -> crate::controls::controlled::ControlledChannel<&str> {
        self.edit_channel(
            store,
            self.accepted_value().as_str().unwrap_or_default(),
            self.draft_value()
                .map(|value| value.as_str().unwrap_or_default()),
        )
    }
}

pub(super) fn primary_multiline_submit(tree: &UiTree, node: NodeId, event: &InputEvent) -> bool {
    matches!(event, InputEvent::KeyDown { stroke, repeat: false }
        if matches!(stroke.key, KeyCode::Enter | KeyCode::NumpadEnter)
            && tree.shortcut_platform().is_primary(stroke.modifiers))
        && primary_multiline_enabled(tree, node)
}

fn primary_multiline_enabled(tree: &UiTree, node: NodeId) -> bool {
    tree.text_edit(node)
        .and_then(|edit| edit.config())
        .is_some_and(|config| config.multiline && config.submit_on_primary_enter)
}

impl BaseRuntime {
    pub(in crate::runtime) fn configure_text_field(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        mount: &fret_data::runtime::MountedBundle,
        id: ControlId,
    ) -> bool {
        match self.controls[id].spec.kind {
            ControlKind::PinInput => {
                let editor_changed = self.configure_pin_input(tree, store, mount, id);
                if !editor_changed
                    && let Some(pin) = self.pin_input(id)
                    && let Some(draft) = self.controls[id].draft_value().and_then(UiValue::as_str)
                    && !pin.accepts(draft)
                {
                    self.cancel(tree, id, true);
                }
                return editor_changed;
            }
            ControlKind::Field => {}
            _ => return false,
        }
        let target = self.field_target(tree, id);
        let editor = target.and_then(|target| target.editor);
        let control = &mut self.controls[id];
        let Behavior::Form(behavior) = &mut control.behavior else {
            return false;
        };
        let FormBehavior::Field(field) = behavior.as_mut() else {
            return false;
        };
        let native_write =
            editor.and_then(|node| Some((node, mount.write_binding(node, "value")?)));
        let native_accepted = native_write
            .filter(|(node, _)| !tree.semantic_flags(*node).contains(SemanticsFlags::SECRET))
            .and_then(|(_, write)| store.public_value(write.path()));
        if field.native_accepted.as_ref() != native_accepted {
            field.native_accepted = native_accepted.cloned();
            field.invalidate_dependents = true;
        }
        if std::mem::replace(&mut field.native_write, native_write) != native_write
            && field
                .pending_submit
                .get()
                .is_some_and(|pending| matches!(pending.key, SubmitWrite::NativeText(_)))
        {
            field.pending_submit.clear();
        }
        field.explicit_submit_editor = editor.filter(|node| {
            mount.write_binding(*node, "value").is_some_and(|binding| {
                binding.commit().is_blur_only() && !primary_multiline_enabled(tree, *node)
            }) || mount
                .request_route(tree, store, *node, &EventKind::Submit)
                .is_some()
        });
        // The Field can own the port when the editor has no authored value of its own.
        let next = editor.filter(|&node| {
            target.is_some_and(|target| target.control.is_none() && !target.delegated)
                && !tree.semantic_flags(node).contains(SemanticsFlags::SECRET)
                && !mount.has_authored_prop(store, node, "value")
                && mount.write_binding(node, "value").is_none()
                && ["value", "default-value"]
                    .into_iter()
                    .any(|prop| mount.has_authored_prop(store, control.root, prop))
        });
        let changed = std::mem::replace(&mut field.text_port, next) != next;
        if changed {
            field.accepted_text = None;
        }
        if next.is_none()
            && target.is_some_and(|target| target.control.is_none())
            && let Some(editor) = editor
            && !tree.semantic_flags(editor).contains(SemanticsFlags::SECRET)
            && let Some(occupant) = tree.occupant_id(editor)
        {
            let owner = FieldValueOwner::NativeText(occupant, native_write.map(|(_, write)| write));
            if field
                .initial
                .as_ref()
                .is_none_or(|(first, _)| *first != owner)
                && let Some(value) = mount.active_prop(store, editor, "value").or_else(|| {
                    tree.text_edit(editor)
                        .map(|edit| UiValue::from(edit.draft()))
                })
            {
                field.initial = Some((owner, value));
            }
        }
        changed
    }

    pub(in crate::runtime) fn text_field_input(&self, id: ControlId) -> Option<NodeId> {
        match &self.controls.get(id)?.behavior {
            Behavior::Form(behavior) => match behavior.as_ref() {
                FormBehavior::Field(field) => field.text_port,
                FormBehavior::Group(_) | FormBehavior::PinInput(_) => None,
            },
            _ => None,
        }
    }

    pub(in crate::runtime) fn text_field_at(
        &self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<ControlId> {
        self.field_at(tree, node)
            .filter(|&id| self.text_field_input(id) == Some(node))
    }

    /// Notifies Base after the host applies a text replacement outside the input dispatcher.
    /// Native accessibility replacements commit number editors, Field-owned text ports, and PINs.
    /// PRIMARY paste commits Field-owned text ports and PINs.
    pub fn notify_text_edited(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        editor: NodeId,
        source: ChangeSource,
    ) {
        if !self.owns(tree, store) || tree.marked_range_utf16(editor).is_some() {
            return;
        }
        let origin = EditOrigin {
            target: editor,
            surface,
            seat: SeatId::PRIMARY,
            source,
        };
        if source == ChangeSource::Programmatic {
            let _ = self.update_number_text(tree, store, origin, true, ChangeReason::Typing);
        }
        let pin_id = self.pin_input_at(tree, editor);
        let commit = if let Some(id) = pin_id {
            let control = &self.controls[id];
            self.pin_input(id).is_some_and(|pin| {
                pin.filter_editor(tree, editor);
                !pin.is_private(tree, control)
                    && !control.waiting_for_receipt()
                    && tree
                        .text_edit(editor)
                        .is_some_and(|edit| control.accepted_value().as_str() != Some(edit.draft()))
            })
        } else {
            self.text_field_at(tree, editor).is_some_and(|id| {
                tree.text_edit(editor).is_some_and(|edit| {
                    self.controls[id]
                        .displayed_value()
                        .as_str()
                        .unwrap_or_default()
                        != edit.draft()
                })
            })
        };
        if commit && let Some(edit) = tree.text_edit(editor) {
            let value = UiValue::from(edit.draft());
            self.handle_with_reason(
                tree,
                store,
                surface,
                ControlInput::new(editor, source, origin.seat, ControlEvent::Commit(value)),
                ChangeReason::Typing,
            );
        }
        if let Some(id) = pin_id {
            if self.controls[id].waiting_for_receipt()
                && self
                    .pin_input(id)
                    .is_some_and(|pin| !pin.is_private(tree, &self.controls[id]))
            {
                self.queue_pin_edit(tree, id, origin, ChangeReason::Typing);
            }
            self.project(tree, id);
        } else if !commit
            && source == ChangeSource::Mouse
            && let Some(owner) = self.part_owner(editor)
        {
            self.semantic_collection_edit(tree, surface, origin.seat, owner.control, editor);
        }
        let mut targets = FieldTargets::default();
        for field in self.fields_at(tree, editor) {
            self.refresh_field_with_projection(tree, field, true, false, false, &mut targets);
        }
    }

    pub(in crate::runtime) fn route_text_field(
        &mut self,
        input: &mut RoutedInput<'_>,
        pin_paste: Option<PinPasteSnapshot>,
    ) -> bool {
        let before = input.before;
        if let InputEvent::PointerDown {
            point,
            button: fret_core::input::PointerButton::Primary,
            ..
        } = *input.event
            && let Some(node) = input.target
            && input.tree.focused_for_seat(input.seat) == Some(node)
            && let Some(id) = self.pin_input_at(input.tree, node)
            && input.tree.marked_range_utf16(node).is_none()
            && let Some(index) = self.controls[id]
                .parts
                .iter()
                .filter(|part| part.owner.part == SLOT)
                .position(|slot| {
                    input
                        .tree
                        .layout_point(slot.node, point)
                        .zip(input.tree.bounds(slot.node))
                        .is_some_and(|(p, bounds)| bounds.contains(p[0], p[1]))
                })
            && let Some(edit) = input.tree.text_edit(node)
        {
            let caret = edit
                .draft()
                .graphemes(true)
                .take(index)
                .map(|g| g.encode_utf16().count())
                .sum();
            let _ = input.tree.set_text_selection_utf16(node, [caret; 2]);
        }
        if let Some(node) = before
            && let Some(id) = self.pin_input_at(input.tree, node)
        {
            let consumed = self.commit_pin_text(input, id, node, pin_paste);
            self.project_focused_pin_slots(input.tree, input.seat, before);
            return consumed;
        }
        self.project_pin_slots_at(input.tree, input.tree.focused_for_seat(input.seat));
        if input.seat != SeatId::PRIMARY {
            return false;
        }
        let Some(node) = before else {
            return false;
        };
        let Some(id) = self.text_field_at(input.tree, node) else {
            return false;
        };
        let source = input.source();
        let tree = &mut *input.tree;
        if tree.marked_range_utf16(node).is_some()
            || tree.semantic_flags(node).contains(SemanticsFlags::SECRET)
        {
            return false;
        }
        let control = &self.controls[id];
        let phase = control.draft_phase();
        let blurred = tree.focused() != Some(node);
        let editing = tree.is_text_editing(node);
        let multiline = tree
            .text_edit(node)
            .and_then(|edit| edit.config())
            .is_some_and(|config| config.multiline);
        let primary_submit = !input.composing && primary_multiline_submit(tree, node, input.event);
        let enter = primary_submit
            || !multiline
                && !input.composing
                && matches!(input.event, InputEvent::KeyDown { stroke, repeat: false }
            if matches!(stroke.key, KeyCode::Enter | KeyCode::NumpadEnter));
        let escape = !input.composing
            && (matches!(input.event, InputEvent::Cancel { .. })
                || matches!(input.event, InputEvent::KeyDown { stroke, repeat: false }
                if stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut()));
        if escape && !editing && phase.is_some() {
            self.cancel_edit(tree, id, false, fret_core::ChangeReason::Escape);
            self.project(tree, id);
            return true;
        }
        if control.waiting_for_receipt() {
            return enter;
        }
        let mut channel = control.text_channel(input.store);
        if !channel.writable() {
            return false;
        }
        let policy = match control.port {
            ValuePort::TwoWay { write, .. } => Some(write.commit()),
            _ => None,
        };
        if blurred && policy.is_some_and(CommitPolicy::is_enter_only) {
            self.cancel_edit(tree, id, false, fret_core::ChangeReason::Blur);
            self.project(tree, id);
            return false;
        }
        let Some(text) = tree.text_edit(node).map(|edit| edit.draft()) else {
            return false;
        };
        let changed = channel.propose(text).is_some();
        let confirm = enter && !editing;
        let submit = primary_submit
            || match policy {
                Some(p) if p.is_session() => confirm || blurred,
                Some(p) => {
                    (p.commits_on_change() && (changed || phase.is_some() && confirm))
                        || (p.commits_on_blur() && blurred)
                        || (p.commits_on_enter() && confirm)
                }
                None => confirm || blurred,
            };
        if !changed && !(submit && phase.is_some()) {
            if confirm && !blurred && policy.is_some_and(CommitPolicy::is_blur_only) {
                tree.set_text_editing(node, true);
            }
            return enter && phase.is_some();
        }
        let value = UiValue::from(text);
        let event = if submit {
            ControlEvent::Commit(value)
        } else {
            ControlEvent::Preview(value)
        };
        let reason = if blurred {
            fret_core::ChangeReason::Blur
        } else if input.ime_commit {
            fret_core::ChangeReason::ImeCommit
        } else {
            fret_core::ChangeReason::Typing
        };
        self.handle_with_reason(
            tree,
            input.store,
            input.surface,
            ControlInput::new(node, source, SeatId::PRIMARY, event),
            reason,
        );
        enter && (confirm || phase.is_some())
    }
}
