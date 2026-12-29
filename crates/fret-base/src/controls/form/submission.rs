//! Reset, submit validation and completion after controlled or native write receipts.

use super::FormBehavior;
use super::input::primary_multiline_submit;
use super::spec::{RESET, SUBMIT};
use super::target::{FieldTargets, FieldValueOwner};
use crate::controls::Behavior;
use crate::controls::ControlAdmission;
use crate::pending_intent::PendingIntent;
use crate::registry::TRIGGER;
use crate::runtime::input::RoutedInput;
use crate::runtime::{BaseRuntime, authored_order};
use crate::{ControlId, ControlKind, EditKey, EditOrigin, EditProposal};
use fret_core::behaviors::Interaction;
use fret_core::input::EditReceiptDependency;
use fret_core::semantics::{SemanticsFlags, SemanticsRole as Role};
use fret_core::{
    ChangeReason, ChangeSource, EditMode, EditPhase, EventKind, InputEvent, KeyCode, NodeId,
    OccupantId, PseudoState as P, SeatId, TransactionId, UiAction, UiTree,
};
use fret_data::frame::SettlementOutcome;
use fret_data::patch::EventRoute;
use fret_data::{DataStore, UiValue, WriterAuthority};
use smallvec::SmallVec;

#[derive(Debug)]
pub(super) struct PendingSubmit {
    outcome: Option<SettlementOutcome>,
    form: ControlId,
    source: ChangeSource,
    editor: OccupantId,
    route: (NodeId, EventRoute),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SubmitWrite {
    Field(EditKey),
    NativeText(TransactionId),
}

impl BaseRuntime {
    /// Clears the form's edits, validation and interaction state, using committed values as the new baseline.
    pub fn reset_form(&mut self, tree: &mut UiTree, id: ControlId) -> bool {
        let Some(fields) = self.resettable_form_fields(tree, id) else {
            return false;
        };
        self.clear_form_violations(id);
        self.reset_form_state(tree, &fields);
        true
    }

    /// Clears form interaction state and proposes the original value of each writable field.
    /// Captures the original value when the field binds to its current value owner.
    /// Controlled fields settle through their usual host receipts. Secret fields keep their
    /// values under the editor's privacy policy.
    pub fn reset_form_to_initial(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        id: ControlId,
    ) -> bool {
        if !self.owns(tree, store) {
            return false;
        }
        let Some(mut fields) = self.resettable_form_fields(tree, id) else {
            return false;
        };
        fields.sort_unstable();
        for &field in &fields {
            self.refresh_field(tree, field, false, false);
        }
        let pending: SmallVec<[ControlId; 8]> = self
            .active
            .edits
            .iter()
            .copied()
            .filter(|&id| self.controls[id].waiting_for_receipt())
            .collect();
        self.clear_form_violations(id);
        self.reset_form_state(tree, &fields);
        let mut restored = SmallVec::<[NodeId; 8]>::new();
        for field in fields {
            let Some((field, _)) = self.live_field(tree, field) else {
                continue;
            };
            if field.private {
                continue;
            }
            let Some(((owner, value), target)) = field.initial.clone().zip(field.target) else {
                continue;
            };
            if restored.contains(&target.owner) {
                continue;
            }
            let surface = tree.interaction_root(target.owner);
            match owner {
                FieldValueOwner::Control(binding) => {
                    let Some(control) = self.controls.get(binding.id) else {
                        continue;
                    };
                    let value = match &control.behavior {
                        Behavior::Rating(rating) => UiValue::F64(rating.value(&value)),
                        _ => value,
                    };
                    if control.generation != binding.generation
                        || control.root != binding.root
                        || !control.can_write(store)
                        || !control.accepts_edit(&value)
                        || tree
                            .semantic_flags(target.owner)
                            .intersects(SemanticsFlags::SECRET | SemanticsFlags::READ_ONLY)
                        || control.accepted_value() == &value && !pending.contains(&binding.id)
                    {
                        continue;
                    }
                    let origin = EditOrigin {
                        target: target.owner,
                        surface,
                        seat: SeatId::PRIMARY,
                        source: ChangeSource::Programmatic,
                    };
                    let reason = ChangeReason::Programmatic;
                    self.commit_atomic_edit_with(
                        tree,
                        store,
                        binding.id,
                        origin,
                        EditProposal::absolute(value, EditPhase::Commit, reason),
                        |runtime, _, key, _| {
                            if let Some(draft) = &mut runtime.controls[key.control].draft {
                                draft.intent = crate::write::EditIntent::FormReset;
                            }
                        },
                    );
                }
                FieldValueOwner::NativeText(editor, writer) => {
                    if editor.is_live_in(tree)
                        && !tree
                            .semantic_flags(editor.node)
                            .intersects(SemanticsFlags::SECRET | SemanticsFlags::READ_ONLY)
                        && field
                            .native_write
                            .filter(|(node, _)| *node == editor.node)
                            .map(|(_, write)| write)
                            == writer
                        && let Some(text) = value.as_str()
                    {
                        if tree
                            .semantic_flags(editor.node)
                            .contains(SemanticsFlags::DISABLED)
                        {
                            let can_restore = writer.is_none_or(|binding| {
                                store.writer_authority(binding.path) != WriterAuthority::ReadOnly
                                    && store.public_value(binding.path).is_some()
                                    && (store.public_value(binding.path) == Some(&value)
                                        || tree.edit_bound_value(
                                            editor.node,
                                            "value",
                                            fret_core::input::ValueEdit {
                                                mode: EditMode::Absolute(value.clone()),
                                                phase: EditPhase::Commit,
                                                trigger: binding.commit,
                                                source_kind: ChangeSource::Programmatic,
                                            },
                                        ))
                            });
                            if can_restore {
                                let _ = tree.set_text_authoritative(editor.node, text);
                            }
                        } else {
                            let _ = tree.set_semantic_text_value(surface, editor.node, text);
                        }
                        for id in self.fields_at(tree, editor.node) {
                            self.refresh_field(tree, id, false, false);
                        }
                    }
                }
            }
            restored.push(target.owner);
        }
        true
    }

    fn resettable_form_fields(
        &self,
        tree: &UiTree,
        id: ControlId,
    ) -> Option<SmallVec<[ControlId; 8]>> {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return None;
        }
        Some(self.form_group(id)?.fields.keys().copied().collect())
    }

    fn reset_form_state(&mut self, tree: &mut UiTree, fields: &[ControlId]) {
        let mut targets = FieldTargets::default();
        let edits: SmallVec<[_; 8]> = self
            .active
            .edits
            .iter()
            .copied()
            .filter(|&edit| {
                self.edit_field(tree, edit, &mut targets)
                    .is_some_and(|field| fields.contains(&field))
            })
            .collect();
        for edit in edits {
            self.cancel(tree, edit, false);
            self.project(tree, edit);
        }
        let mut targets = FieldTargets::default();
        for &id in fields {
            if let Some(target) = self.resolve_field_target(tree, id, &mut targets) {
                if let Some(control) = target.control {
                    self.stop_number_step_hold(tree, control.id);
                }
                if let Some(editor) = target.editor {
                    let _ = tree.cancel_text_editing(editor);
                }
            }
            if let Some((field, _)) = self.live_field(tree, id) {
                field.baseline = None;
                field.previous = None;
                field.submitted = false;
                field.edited = false;
                field.pending_submit.clear();
                field.status.dirty = false;
                field.status.touched = false;
                field.invalidate_validation();
            }
            self.refresh_field_with_projection(tree, id, false, false, false, &mut targets);
            self.project(tree, id);
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Controller activation signature shared with the runtime input router"
    )]
    pub(in crate::runtime) fn activate_form(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        surface: NodeId,
        id: ControlId,
        target: NodeId,
        seat: SeatId,
        source: ChangeSource,
    ) -> Option<EditKey> {
        let control = self.controls.get(id)?;
        if control.part(RESET) == Some(target) {
            if !ControlAdmission::Routed(surface, seat).allows(tree, target, Interaction::Activate)
                || !self.reset_form_to_initial(tree, store, id)
            {
                return None;
            }
            return self.emit_control_action(
                tree,
                id,
                EditOrigin {
                    target,
                    surface,
                    seat,
                    source,
                },
                RESET.0,
                None,
            );
        }
        if control.part(TRIGGER) != Some(target)
            && !(target == control.root
                && matches!(source, ChangeSource::Programmatic | ChangeSource::Agent))
        {
            return None;
        }
        self.submit_form(
            tree,
            Some(store),
            id,
            EditOrigin {
                target,
                surface,
                seat,
                source,
            },
        )
    }

    fn submit_form(
        &mut self,
        tree: &mut UiTree,
        store: Option<&DataStore>,
        id: ControlId,
        origin: EditOrigin,
    ) -> Option<EditKey> {
        if !self.validate_form_submit(tree, store, id, Some(origin)) {
            return None;
        }
        self.emit_control_action(tree, id, origin, SUBMIT, None)
    }

    /// Rechecks enabled fields and all applicable rules without submitting or moving focus.
    /// Returns true when the form is valid and no blocking validation or edit is pending.
    pub fn revalidate_form(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        form: ControlId,
    ) -> bool {
        self.owns(tree, store) && self.validate_form_submit(tree, Some(store), form, None)
    }

    fn validate_form_submit(
        &mut self,
        tree: &mut UiTree,
        store: Option<&DataStore>,
        id: ControlId,
        origin: Option<EditOrigin>,
    ) -> bool {
        let Some(group) = self.form_group(id) else {
            return false;
        };
        let root = self.controls[id].root;
        if tree.kind(root).is_none()
            || tree.pseudo_state(root).contains(P::EXITING)
            || origin.is_some_and(|origin| {
                !ControlAdmission::Routed(origin.surface, origin.seat).allows(
                    tree,
                    origin.target,
                    Interaction::Activate,
                )
            })
        {
            return false;
        }
        let mut targets = FieldTargets::default();
        let fields: SmallVec<[_; 8]> = group
            .fields
            .keys()
            .copied()
            .filter(|&id| {
                self.resolve_field_target(tree, id, &mut targets)
                    .is_some_and(|target| !target.is_disabled(tree))
            })
            .collect();
        let edits: SmallVec<[_; 4]> = self
            .active
            .edits
            .iter()
            .copied()
            .filter(|&id| {
                self.edit_field(tree, id, &mut targets)
                    .is_some_and(|field| fields.contains(&field))
            })
            .collect();
        for &id in &edits {
            if matches!(self.controls[id].behavior, Behavior::DragNumber(_)) {
                self.sync_number_edit(tree, id);
            }
        }
        if edits.iter().any(|id| self.active.edits.contains(id)) {
            return false;
        }
        if !edits.is_empty() {
            targets.resolved.clear();
        }
        if fields.iter().any(|&id| {
            self.resolve_field_target(tree, id, &mut targets)
                .and_then(|target| target.editor)
                .is_some_and(|editor| tree.marked_range_utf16(editor).is_some())
        }) {
            return false;
        }
        for &field in &fields {
            if let Some(control) = self.controls.get_mut(field)
                && let Behavior::Form(behavior) = &mut control.behavior
                && let FormBehavior::Field(state) = behavior.as_mut()
            {
                state.submitted = true;
            }
            self.refresh_field_with_projection(tree, field, false, false, false, &mut targets);
        }
        self.evaluate_cross_field_rules(tree, store, id, &fields);
        let mut invalid = false;
        let mut validating = false;
        let mut first: Option<(SmallVec<[usize; 4]>, NodeId, ControlId)> = None;
        for field in fields {
            let Some(state) = self.field_state(field) else {
                continue;
            };
            if state.status.disabled {
                continue;
            }
            validating |=
                state.public_status(state.private).validating || state.pending_submit.is_some();
            if state.status.valid != Some(false) {
                continue;
            }
            invalid = true;
            if let Some(EditOrigin { surface, seat, .. }) = origin
                && let Some(owner) = state.target.map(|target| target.owner)
                && tree
                    .semantic_flags(owner)
                    .contains(SemanticsFlags::FOCUSABLE)
                && ControlAdmission::Routed(surface, seat).allows(tree, owner, Interaction::Focus)
            {
                let order = authored_order(tree, root, owner);
                if first
                    .as_ref()
                    .is_none_or(|(previous, ..)| order < *previous)
                {
                    first = Some((order, owner, field));
                }
            }
        }
        if let Some((_, owner, field)) = first
            && let Some(EditOrigin { surface, seat, .. }) = origin
        {
            let previous = tree
                .focused_for_seat(seat)
                .and_then(|node| self.field_at(tree, node));
            if tree.set_focus_for_seat(surface, seat, owner) {
                if let Some(previous) = previous.filter(|&previous| previous != field) {
                    self.refresh_field(tree, previous, false, true);
                }
                self.refresh_field(tree, field, false, false);
            }
        }
        !invalid && !validating
    }

    pub(in crate::runtime) fn route_form(
        &mut self,
        input: &mut RoutedInput<'_>,
        action_start: usize,
        allow_submit: bool,
    ) -> bool {
        let seat = input.seat;
        let source = input.source();
        let tree = &mut *input.tree;
        let focused = tree.focused_for_seat(seat);
        if input.before == focused && matches!(input.event, InputEvent::PointerMove { .. }) {
            return false;
        }
        let before = input
            .before
            .map_or_else(SmallVec::new, |node| self.fields_at(tree, node));
        let edited = matches!(input.event, InputEvent::TextCommit(_))
            || !input.composing && matches!(input.event, InputEvent::KeyDown { .. });
        let mut targets = FieldTargets::default();
        for &field in &before {
            let blurred = focused != input.before
                && !tree
                    .pseudo_state(self.controls[field].root)
                    .contains(P::FOCUS_WITHIN);
            self.refresh_field_with_projection(tree, field, edited, blurred, false, &mut targets);
        }
        if focused != input.before
            && let Some(node) = focused
        {
            for field in self
                .fields_at(tree, node)
                .into_iter()
                .filter(|field| !before.contains(field))
            {
                self.refresh_field_with_projection(tree, field, false, false, false, &mut targets);
            }
        }
        let Some(editor) = input.before else {
            return false;
        };
        if !allow_submit {
            return false;
        }
        let primary_submit = primary_multiline_submit(tree, editor, input.event);
        // Enter that confirmed a Field-owned `.enter`/`.session` edit (or another
        // editor like number, PIN, or collection) commits that field without
        // simultaneously submitting the whole form.
        let single_line_submit = !input.confirmed_field_edit
            && matches!(input.event, InputEvent::KeyDown { stroke, repeat: false }
                if matches!(stroke.key, KeyCode::Enter | KeyCode::NumpadEnter) && !stroke.modifiers.shortcut())
            && tree
                .text_edit(editor)
                .and_then(|edit| edit.config())
                .is_some_and(|config| !config.multiline);
        if input.composing || !(primary_submit || single_line_submit) {
            return false;
        }
        if before.is_empty()
            && single_line_submit
            && tree
                .semantic_node(editor)
                .is_some_and(|node| node.role == Role::SearchBox)
            && !input
                .store
                .has_deliverable_event(tree, editor, &EventKind::Submit)
            && let Some(form) = self.form_containers(tree, editor).last().copied()
            && self.controls[form].spec.kind == ControlKind::Form
        {
            let control = &self.controls[form];
            let target = control.part(TRIGGER).unwrap_or(control.root);
            return self
                .submit_form(
                    tree,
                    Some(input.store),
                    form,
                    EditOrigin {
                        target,
                        surface: input.surface,
                        seat,
                        source,
                    },
                )
                .is_some();
        }
        let Some((field_id, form, native_write)) = before.into_iter().find_map(|id| {
            let Behavior::Form(behavior) = &self.controls[id].behavior else {
                return None;
            };
            let FormBehavior::Field(field) = behavior.as_ref() else {
                return None;
            };
            if !field
                .target
                .is_some_and(|target| target.editor == Some(editor))
                || field.explicit_submit_editor == Some(editor)
            {
                return None;
            }
            let form = *field.containers.last()?;
            self.controls
                .get(form)
                .is_some_and(|control| control.spec.kind == ControlKind::Form)
                .then_some((id, form, field.native_write))
        }) else {
            return false;
        };
        let control = &self.controls[form];
        let target = control.part(TRIGGER).unwrap_or(control.root);
        let Some(route) = self.control_action_route(form, target, SUBMIT) else {
            return false;
        };
        if !ControlAdmission::Routed(input.surface, seat).allows(
            tree,
            target,
            Interaction::Activate,
        ) {
            return false;
        }
        let origin = EditOrigin {
            target,
            surface: input.surface,
            seat,
            source,
        };
        let dependency = (primary_submit || single_line_submit)
            .then(|| {
                if let Some(id) = self.text_field_at(tree, editor)
                    && self.controls[id].waiting_for_receipt()
                    && let Some(write) = self.controls[id].edit_key()
                {
                    return Some((id, SubmitWrite::Field(write)));
                }
                // Core's native editor owns its write and queues it during this input dispatch.
                let (owner, binding) = native_write?;
                if owner != editor {
                    return None;
                }
                tree.pending_actions()
                    .get(action_start..)?
                    .iter()
                    .rev()
                    .find_map(|action| {
                        let UiAction::SetPath {
                            source,
                            path,
                            seat: write_seat,
                            surface,
                            phase: EditPhase::Commit,
                            tx,
                            ..
                        } = *action
                        else {
                            return None;
                        };
                        ((source, path, write_seat, surface.root)
                            == (editor, binding.path, seat, input.surface))
                            .then_some((field_id, SubmitWrite::NativeText(tx)))
                    })
            })
            .flatten();
        if let Some((id, write)) = dependency {
            if let SubmitWrite::NativeText(tx) = write
                && native_write.is_some_and(|(_, binding)| {
                    matches!(
                        input.store.writer_authority(binding.path),
                        WriterAuthority::MountedLocalPath(_)
                    )
                })
            {
                if let Some(occupant) = tree.occupant_id(editor)
                    && self.validate_form_submit(tree, Some(input.store), form, Some(origin))
                {
                    self.emit_control_action_with_receipt(
                        tree,
                        form,
                        origin,
                        SUBMIT,
                        None,
                        Some(EditReceiptDependency { occupant, tx }),
                    );
                }
                return true;
            }
            if let Behavior::Form(behavior) = &mut self.controls[id].behavior
                && let FormBehavior::Field(field) = behavior.as_mut()
                && let Some(editor) = tree.occupant_id(editor)
                && let Some(pending) = PendingIntent::new(
                    tree,
                    write,
                    input.surface,
                    target,
                    seat,
                    PendingSubmit {
                        outcome: None,
                        form,
                        source,
                        editor,
                        route,
                    },
                )
            {
                field.pending_submit.replace(pending);
            }
        } else {
            self.submit_form(tree, Some(input.store), form, origin);
        }
        true
    }

    pub(super) fn settle_field_submit(&mut self, tree: &mut UiTree, id: ControlId) {
        let control = &mut self.controls[id];
        let generation = control.generation;
        let Behavior::Form(behavior) = &mut control.behavior else {
            return;
        };
        let FormBehavior::Field(field) = behavior.as_mut() else {
            return;
        };
        let Some(pending) = field
            .pending_submit
            .take_if(|pending| pending.payload.outcome.is_some())
        else {
            return;
        };
        let submit = &pending.payload;
        if matches!(submit.outcome, Some(SettlementOutcome::Applied { .. }))
            && !matches!(pending.key, SubmitWrite::Field(key) if generation != key.generation)
            && field.editor_occupant == Some(submit.editor)
            && submit.editor.is_live_in(tree)
            && pending.is_live(tree)
            && field.containers.contains(&submit.form)
            && self.control_action_route(submit.form, pending.target.node, SUBMIT)
                == Some(submit.route)
        {
            self.submit_form(
                tree,
                None,
                submit.form,
                EditOrigin {
                    target: pending.target.node,
                    surface: pending.surface.node,
                    seat: pending.seat(),
                    source: submit.source,
                },
            );
        }
    }

    pub(in crate::runtime) fn mark_field_submit_receipt(
        &mut self,
        key: EditKey,
        outcome: SettlementOutcome,
    ) {
        if let Some(control) = self.controls.get_mut(key.control)
            && let Behavior::Form(behavior) = &mut control.behavior
            && let FormBehavior::Field(field) = behavior.as_mut()
            && let Some(pending) = field.pending_submit.get_mut()
            && pending.matches_key(&SubmitWrite::Field(key))
        {
            pending.payload.outcome = Some(outcome);
        }
    }

    /// Settles a native editor commit used by Form submit after canonical values are published.
    /// Pass the editor occupant and transaction captured with the commit action.
    pub fn settle_native_text_commit(
        &mut self,
        tree: &mut UiTree,
        editor: OccupantId,
        tx: TransactionId,
        outcome: SettlementOutcome,
    ) -> bool {
        let settlement = fret_data::frame::EditSettlement {
            occupant: editor,
            tx,
            outcome,
        };
        if let Some(receipt) = settlement.text_receipt(tree) {
            tree.settle_text_edit(receipt);
        }
        self.settle_native_form_submission(tree, editor, tx, outcome)
    }

    /// Updates Form bookkeeping when the publication or host owns the text receipt.
    pub fn settle_native_form_submission(
        &mut self,
        tree: &mut UiTree,
        editor: OccupantId,
        tx: TransactionId,
        outcome: SettlementOutcome,
    ) -> bool {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) || editor.tree != tree.id() {
            return false;
        }
        for id in self.fields_at(tree, editor.node) {
            let Some((field, _)) = self.live_field(tree, id) else {
                continue;
            };
            field.pending_submit.prune_stale(tree);
            if let Some(pending) = field.pending_submit.get_mut()
                && pending.payload.editor == editor
                && pending.matches_key(&SubmitWrite::NativeText(tx))
            {
                pending.payload.outcome = Some(outcome);
                self.refresh_field(tree, id, false, false);
                self.settle_field_submit(tree, id);
                return true;
            }
        }
        false
    }
}
