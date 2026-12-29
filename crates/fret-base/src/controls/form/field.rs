//! Retained field values, binding generations, feedback and incremental synchronization.

use super::pin::restore_pin_editor;
use super::projection::FieldStatus;
use super::spec::{ERROR, LABEL};
use super::submission::{PendingSubmit, SubmitWrite};
use super::target::{FieldControl, FieldTarget, FieldTargets, FieldValueOwner, primary_part};
use super::{FieldValidationState, FormBehavior};
use crate::controls::Behavior;
use crate::pending_intent::PendingIntentSlot;
use crate::projector::Projection;
use crate::registry::INPUT;
use crate::runtime::BaseRuntime;
use crate::{ControlId, ControlKind, ControlState, WriteIssue, WriteRejection};
use fret_core::semantics::{ControlSemantics, SemanticsFlags};
use fret_core::text::TextContent;
use fret_core::{
    ChangeReason, ChangeSource, NodeId, OccupantId, PseudoState as P, UiTree, WriteBinding,
};
use fret_data::UiValue;
use smallvec::SmallVec;
use smol_str::SmolStr;

#[derive(Debug, Default)]
pub(crate) struct Field {
    pub(super) required: bool,
    pub(super) required_message: Option<SmolStr>,
    pub(super) external_valid: Option<bool>,
    pub(super) external_error: Option<WriteRejection>,
    pub(super) issue: Option<WriteRejection>,
    pub(super) validation: FieldValidationState,
    pub(super) binding_generation: u32,
    pub(super) target: Option<FieldTarget>,
    pub(super) editor_occupant: Option<OccupantId>,
    editor_revision: Option<u64>,
    pub(super) native_write: Option<(NodeId, WriteBinding)>,
    pub(super) native_accepted: Option<UiValue>,
    pub(super) invalidate_dependents: bool,
    pub(super) private: bool,
    feedback: Option<FieldFeedback>,
    input_projection: Option<(OccupantId, OccupantId)>,
    pub(super) validation_generation: u64,
    pub(super) validated_value: Option<Box<FieldValue>>,
    pub(super) status: FieldStatus,
    pub(super) submitted: bool,
    pub(super) edited: bool,
    pub(super) input: Option<NodeId>,
    pub(super) text_port: Option<NodeId>,
    pub(super) accepted_text: Option<SmolStr>,
    pub(super) explicit_submit_editor: Option<NodeId>,
    pub(super) pending_submit: PendingIntentSlot<PendingSubmit, SubmitWrite>,
    pub(super) initial: Option<(FieldValueOwner, UiValue)>,
    pub(super) baseline: Option<Box<FieldValue>>,
    pub(super) previous: Option<FieldValue>,
    pub(super) containers: SmallVec<[ControlId; 2]>,
}

impl Field {
    pub(super) fn invalidate_validation(&mut self) {
        self.validation_generation = self.validation_generation.wrapping_add(1);
        self.validation = FieldValidationState::Idle;
        self.validated_value = None;
    }

    pub(super) fn public_status(&self, private: bool) -> FieldStatus {
        if private {
            FieldStatus {
                dirty: false,
                filled: false,
                validating: false,
                ..self.status
            }
        } else {
            self.status
        }
    }

    pub(super) fn public_issue(&self, _private: bool) -> Option<&WriteRejection> {
        self.issue.as_ref()
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(in crate::runtime) struct FieldFeedback {
    owner: NodeId,
    required: bool,
    invalid: bool,
    error: Option<NodeId>,
    description: Option<SmolStr>,
    described_by: SmallVec<[NodeId; 4]>,
    labelled_by: SmallVec<[NodeId; 4]>,
}

impl FieldFeedback {
    pub(in crate::runtime) fn apply(&self, node: NodeId, projection: &mut Projection) {
        if node == self.owner {
            projection.pseudo |= self.state();
            self.merge(&mut projection.semantics);
        }
    }

    fn state(&self) -> P {
        if self.invalid { P::INVALID } else { P::empty() }
    }

    fn merge(&self, semantics: &mut ControlSemantics) {
        if self.required || self.error.is_some() {
            let properties = semantics.properties_mut();
            if self.required {
                properties.required = Some(true);
            }
            properties.error_message = properties.error_message.or(self.error);
        }
        semantics
            .additional_descriptions
            .extend(self.described_by.iter().copied().chain(self.error));
        semantics
            .additional_labels
            .extend_from_slice(&self.labelled_by);
        if let Some(description) = &self.description
            && semantics.description.is_none()
        {
            semantics.description = Some(description.clone());
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum FieldValue {
    Secret { revision: u64, filled: bool },
    Value(UiValue),
}

impl FieldValue {
    fn filled(&self) -> bool {
        match self {
            Self::Secret { filled, .. } => *filled,
            Self::Value(value) => match value {
                UiValue::Null | UiValue::Bool(false) => false,
                UiValue::Str(value) => !value.is_empty(),
                UiValue::List(values) => !values.is_empty(),
                _ => true,
            },
        }
    }
}

fn issue_feedback(issue: &WriteIssue) -> WriteRejection {
    match issue {
        WriteIssue::Rejected(rejection) => rejection.clone(),
        WriteIssue::Conflict { .. } => WriteRejection {
            code: "conflict".into(),
            message: "The value changed while editing.".into(),
        },
    }
}

fn field_issue(
    field: &Field,
    issue: Option<WriteRejection>,
    private: bool,
    partial_pin: bool,
) -> Option<WriteRejection> {
    issue
        .or_else(|| field.external_error.clone())
        .or_else(|| match &field.validation {
            FieldValidationState::Invalid(rejection) => Some(rejection.clone()),
            _ => None,
        })
        .or_else(|| {
            if field.status.disabled || !(field.edited || field.submitted) {
                return None;
            }
            if partial_pin {
                return Some(WriteRejection {
                    code: "tooShort".into(),
                    message: field
                        .required_message
                        .clone()
                        .unwrap_or_else(|| "Enter the complete PIN.".into()),
                });
            }
            (!private && field.required && !field.status.filled).then(|| WriteRejection {
                code: "valueMissing".into(),
                message: field
                    .required_message
                    .clone()
                    .unwrap_or_else(|| "This field is required.".into()),
            })
        })
}

impl BaseRuntime {
    pub(super) fn field_state(&self, id: ControlId) -> Option<&Field> {
        let Behavior::Form(behavior) = &self.controls.get(id)?.behavior else {
            return None;
        };
        let FormBehavior::Field(field) = behavior.as_ref() else {
            return None;
        };
        Some(field)
    }

    pub(super) fn live_field(&mut self, tree: &UiTree, id: ControlId) -> Option<(&mut Field, u32)> {
        let control = self.controls.get_mut(id)?;
        if self.owner.is_none_or(|owner| owner.0 != tree.id())
            || tree.kind(control.root).is_none()
            || tree.pseudo_state(control.root).contains(P::EXITING)
            || !control
                .part(INPUT)
                .is_some_and(|node| tree.kind(node).is_some())
        {
            return None;
        }
        let generation = control.generation;
        let Behavior::Form(behavior) = &mut control.behavior else {
            return None;
        };
        let FormBehavior::Field(field) = behavior.as_mut() else {
            return None;
        };
        Some((field, generation))
    }

    /// Clears host validation before the caller projects the changed or cancelled field.
    pub(in crate::runtime) fn invalidate_field_validation(&mut self, id: ControlId) {
        if let Some(control) = self.controls.get_mut(id)
            && let Behavior::Form(behavior) = &mut control.behavior
            && let FormBehavior::Field(field) = behavior.as_mut()
        {
            field.invalidate_validation();
            field.invalidate_dependents = true;
            field.pending_submit.clear();
        }
    }

    pub(in crate::runtime) fn sync_form(&mut self, tree: &mut UiTree, id: ControlId) {
        let Some(control) = self.controls.get(id) else {
            return;
        };
        let mut targets = FieldTargets::default();
        match control.spec.kind {
            ControlKind::DragNumber => self.sync_number_edit(tree, id),
            ControlKind::PinInput => self.sync_pin_input(tree, id),
            ControlKind::Field => {
                // Entering read-only can end the native text session and restore its baseline.
                self.refresh_field_with_projection(tree, id, false, false, true, &mut targets);
            }
            _ => {}
        }
        let control = &self.controls[id];
        if let Behavior::Form(behavior) = &control.behavior {
            match behavior.as_ref() {
                FormBehavior::Field(field) => {
                    if let Some(input) = field.text_port
                        && !tree.semantic_flags(input).contains(SemanticsFlags::SECRET)
                    {
                        let accepted = control.accepted_value().as_str().unwrap_or_default();
                        let composing = tree.text_commit_is_ime(input);
                        let replaced = field.accepted_text.as_deref() != Some(accepted);
                        let text = if composing {
                            accepted
                        } else {
                            control.displayed_value().as_str().unwrap_or_default()
                        };
                        if (!composing || replaced)
                            && matches!(tree.text_content(input), Some(TextContent::Plain(current)) if current != text || composing)
                        {
                            let _ = tree
                                .node_mut(input)
                                .and_then(|mut node| node.set_text(text));
                        }
                        if tree.focused() == Some(input)
                            && tree.window_has_focus(tree.interaction_root(input))
                            && control.writable()
                            && !control.waiting_for_receipt()
                            && !tree.is_text_editing(input)
                        {
                            tree.set_text_editing(input, true);
                        }
                        if replaced {
                            let accepted = SmolStr::new(accepted);
                            if let Behavior::Form(behavior) = &mut self.controls[id].behavior
                                && let FormBehavior::Field(field) = behavior.as_mut()
                            {
                                field.accepted_text = Some(accepted);
                            }
                        }
                    }
                    self.settle_field_submit(tree, id);
                }
                FormBehavior::Group(group) => {
                    let disabled = tree.pseudo_state(control.root).contains(P::DISABLED);
                    if group.disabled != disabled {
                        let fields: SmallVec<[_; 8]> = group.fields.keys().copied().collect();
                        if let Behavior::Form(behavior) = &mut self.controls[id].behavior
                            && let FormBehavior::Group(group) = behavior.as_mut()
                        {
                            group.disabled = disabled;
                        }
                        for field in fields {
                            self.refresh_field_with_projection(
                                tree,
                                field,
                                false,
                                false,
                                false,
                                &mut targets,
                            );
                        }
                    }
                }
                FormBehavior::PinInput(_) => {
                    for field in self.fields_at(tree, control.root) {
                        self.refresh_field_with_projection(
                            tree,
                            field,
                            false,
                            false,
                            false,
                            &mut targets,
                        );
                    }
                }
            }
        } else {
            let fields = self.fields_at(tree, control.root);
            for field in fields {
                self.refresh_field_with_projection(tree, field, false, false, false, &mut targets);
            }
        }
    }

    pub(in crate::runtime) fn retire_form(&mut self, tree: &mut UiTree, id: ControlId) {
        if let Some(validation) = self.index.form_validation.remove(&id) {
            self.refresh_violations(
                tree,
                validation
                    .rules
                    .into_iter()
                    .flat_map(|rule| rule.violations),
            );
        }
        self.invalidate_field_validation(id);
        let Some(control) = self.controls.get_mut(id) else {
            return;
        };
        let Behavior::Form(behavior) = &mut control.behavior else {
            return;
        };
        if let FormBehavior::PinInput(pin) = behavior.as_mut()
            && let Some(editor) = pin
                .editor
                .take()
                .filter(|editor| editor.occupant.is_live_in(tree))
        {
            restore_pin_editor(tree, editor);
            return;
        }
        let FormBehavior::Field(field) = behavior.as_mut() else {
            return;
        };
        let target = field.target.take();
        if let Some((source, input)) = field.input_projection.take()
            && let Some(projector) = &self.projector
        {
            projector.clear_owned(tree, source, input);
        }
        field.feedback = None;
        let containers = std::mem::take(&mut field.containers);
        if let Some(target) = target {
            self.publish_field_feedback(tree, target.owner);
        }
        let mut targets = FieldTargets::default();
        for group in containers {
            self.invalidate_related_fields(tree, group, id, true, &mut targets);
            self.update_group(tree, group, id, None);
        }
        self.refresh_queued_fields(tree, &mut targets);
    }

    fn observe_field(
        tree: &UiTree,
        target: NodeId,
        nested: Option<&ControlState>,
        private: bool,
    ) -> (Option<FieldValue>, Option<WriteRejection>, bool) {
        let value = if let Some(control) = nested.filter(|_| !private) {
            Some(FieldValue::Value(control.logical_value().clone()))
        } else {
            tree.marked_range_utf16(target).is_none().then(|| {
                if let Some(text) = tree
                    .text_edit(target)
                    .filter(|edit| edit.config().is_some())
                {
                    if private {
                        FieldValue::Secret {
                            revision: text.content_revision(),
                            filled: !text.draft().is_empty(),
                        }
                    } else {
                        FieldValue::Value(UiValue::from(text.draft()))
                    }
                } else {
                    FieldValue::Value(UiValue::Null)
                }
            })
        };
        let issue = nested.and_then(ControlState::issue).map(issue_feedback);
        let edited = nested.is_some_and(|control| {
            let typing = matches!(
                control.reason(),
                ChangeReason::Typing | ChangeReason::ImeCommit
            );
            control.draft.as_ref().map_or(
                control.change_source() != ChangeSource::Programmatic || typing,
                |draft| {
                    (draft.source != ChangeSource::Programmatic || typing)
                        && (draft.text.is_some()
                            || control
                                .draft_value()
                                .is_some_and(|value| value != control.accepted_value()))
                },
            )
        });
        (value, issue, edited)
    }

    pub(super) fn refresh_field(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        edited: bool,
        blurred: bool,
    ) {
        self.refresh_field_with_projection(
            tree,
            id,
            edited,
            blurred,
            false,
            &mut FieldTargets::default(),
        );
    }

    pub(super) fn refresh_field_with_projection(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        edited: bool,
        blurred: bool,
        project: bool,
        targets: &mut FieldTargets,
    ) {
        self.refresh_one_field(tree, id, edited, blurred, project, targets);
        self.refresh_queued_fields(tree, targets);
    }

    fn refresh_queued_fields(&mut self, tree: &mut UiTree, targets: &mut FieldTargets) {
        while let Some(field) = targets.refresh.pop() {
            if self.live_field(tree, field).is_some() {
                self.refresh_one_field(tree, field, false, false, false, targets);
            }
        }
    }

    fn refresh_one_field(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
        edited: bool,
        blurred: bool,
        project: bool,
        targets: &mut FieldTargets,
    ) {
        let Some(control) = self.controls.get(id) else {
            return;
        };
        let root = control.root;
        let binding_generation = control.generation;
        let input = primary_part(tree, control, INPUT);
        let focused = tree.pseudo_state(root).contains(P::FOCUS_WITHIN);
        let containers = self.form_containers(tree, root);
        let target = self.resolve_field_target(tree, id, targets);
        let projection_node = target
            .filter(|target| target.control.is_none() && !target.delegated)
            .map(|target| target.owner)
            .or(input.filter(|&node| {
                target.is_none_or(|target| {
                    !target.delegated
                        && target.owner != node
                        && target.control.is_none_or(|control| control.root != node)
                })
            }))
            .filter(|&node| {
                node != root
                    && self.control(node).is_none()
                    && self
                        .part_owner(node)
                        .is_none_or(|owner| owner.control == id)
            });
        let input_projection = tree
            .occupant_id(root)
            .zip(projection_node.and_then(|node| tree.occupant_id(node)));
        let nested =
            target.and_then(|target| target.control.map(|control| &self.controls[control.id]));
        let editor = target.and_then(|target| target.editor).unwrap_or(root);
        let editor_occupant = target
            .and_then(|target| target.editor)
            .and_then(|editor| tree.occupant_id(editor));
        let private = tree.semantic_flags(editor).contains(SemanticsFlags::SECRET)
            || control.secret
            || nested.is_some_and(|control| control.secret);
        let error_part = control.part(ERROR);
        let label_part = control.part(LABEL);
        let disabled = target.map_or_else(
            || tree.pseudo_state(root).contains(P::DISABLED),
            |target| target.is_disabled(tree),
        );
        let managed = self.text_field_input(id).map(|_| control);
        let value_control = managed.or(nested);
        let (value, issue, nested_edit) = Self::observe_field(tree, editor, value_control, private);
        let partial_pin = !control.secret && nested.is_some_and(|nested| {
            let Behavior::Form(behavior) = &nested.behavior else {
                return false;
            };
            matches!(behavior.as_ref(), FormBehavior::PinInput(pin) if pin.is_partial(tree, nested))
        });
        let Behavior::Form(behavior) = &control.behavior else {
            return;
        };
        let FormBehavior::Field(field) = behavior.as_ref() else {
            return;
        };
        let value_owner = managed
            .map(|_| FieldControl {
                id,
                root,
                generation: binding_generation,
            })
            .or_else(|| target.and_then(|target| target.control))
            .map(FieldValueOwner::Control)
            .or_else(|| {
                editor_occupant.map(|occupant| {
                    let write = field.native_write.filter(|(node, _)| *node == editor);
                    FieldValueOwner::NativeText(occupant, write.map(|(_, write)| write))
                })
            });
        let capture_initial = private
            || field
                .initial
                .as_ref()
                .is_none_or(|(first, _)| Some(*first) != value_owner);
        let initial = capture_initial
            .then_some(value_owner)
            .flatten()
            .filter(|_| !private)
            .and_then(|owner| {
                let value = if let Some(control) = value_control {
                    control
                        .initialized
                        .then(|| control.accepted_value().clone())?
                } else {
                    UiValue::from(tree.text_edit(editor)?.draft())
                };
                Some((owner, value))
            });
        let Behavior::Form(behavior) = &mut self.controls[id].behavior else {
            return;
        };
        let FormBehavior::Field(field) = behavior.as_mut() else {
            return;
        };
        let previous = field.status;
        let previous_target = std::mem::replace(&mut field.target, target);
        let previous_projection = std::mem::replace(&mut field.input_projection, input_projection);
        let projection_changed = previous_projection != input_projection;
        if projection_changed
            && let Some((source, input)) = previous_projection
            && let Some(projector) = &self.projector
        {
            projector.clear_owned(tree, source, input);
        }
        let previous_editor = std::mem::replace(&mut field.editor_occupant, editor_occupant);
        let was_private = std::mem::replace(&mut field.private, private);
        let rebound = field.input != input
            || field.binding_generation != binding_generation
            || previous_target.map(FieldTarget::binding) != target.map(FieldTarget::binding)
            || previous_editor != editor_occupant
            || was_private != private;
        if rebound {
            field.status = FieldStatus::default();
            field.previous = None;
            field.baseline = None;
            field.submitted = false;
            field.edited = false;
            field.pending_submit.clear();
            field.input = input;
            field.binding_generation = binding_generation;
            field.invalidate_validation();
        }
        if capture_initial {
            field.initial = initial;
        }
        if previous.disabled != disabled {
            field.invalidate_validation();
            field.pending_submit.clear();
        }
        field.pending_submit.prune_stale(tree);
        let value_changed = value
            .as_ref()
            .zip(field.previous.as_ref())
            .is_some_and(|(value, before)| value != before);
        if let Some(value) = value {
            if value_changed
                && edited
                && field
                    .pending_submit
                    .get()
                    .is_some_and(|pending| matches!(pending.key, SubmitWrite::NativeText(_)))
            {
                field.pending_submit.clear();
            }
            if field
                .validated_value
                .as_deref()
                .is_some_and(|validated| validated != &value)
            {
                field.invalidate_validation();
            }
            field.edited |= value_changed && (edited || nested_edit);
            if field.baseline.is_none() || value_changed && !field.edited {
                if matches!(value, FieldValue::Secret { .. }) {
                    tree.mark_secret_baseline(editor);
                }
                field.baseline = Some(Box::new(value.clone()));
            }
            field.status.dirty = field.edited
                && match value {
                    FieldValue::Secret { .. } => tree
                        .text_edit(editor)
                        .is_some_and(|edit| !edit.matches_secret_baseline()),
                    FieldValue::Value(_) => field.baseline.as_deref() != Some(&value),
                };
            field.status.filled = value.filled();
            field.previous = Some(value);
        }
        field.status.touched |= blurred || previous.focused && !focused;
        field.status.focused = focused;
        field.status.disabled = disabled;
        field.status.validating = matches!(field.validation, FieldValidationState::Pending(_));
        // Partial numeric drafts can change without changing the parsed value.
        let mut draft_changed = false;
        if tree.marked_range_utf16(editor).is_none() {
            let revision = tree
                .text_edit(editor)
                .map(fret_core::text::TextEditState::content_revision);
            draft_changed = edited && field.editor_revision != revision;
            field.editor_revision = revision;
        }
        let invalidate = std::mem::take(&mut field.invalidate_dependents)
            || draft_changed
            || rebound
            || previous.disabled != disabled
            || value_changed;
        let validation = containers
            .last()
            .and_then(|form| self.index.form_validation.get(form));
        let next_issue = field_issue(field, issue, private, partial_pin).or_else(|| {
            validation?
                .rules
                .iter()
                .flat_map(|rule| &rule.violations)
                .find(|violation| violation.field == id)
                .map(|violation| issue_feedback(&violation.issue))
        });
        let issue_changed = field.issue != next_issue;
        field.issue = next_issue;
        field.status.valid = if field.issue.is_some() || field.external_valid == Some(false) {
            Some(false)
        } else if !private && field.required && !disabled {
            field.status.filled.then_some(true)
        } else if field.validation == FieldValidationState::Valid {
            Some(true)
        } else {
            field.external_valid
        };
        let status_changed = previous != field.status;
        let status = field.public_status(private);
        let public_issue = field.public_issue(private);
        let feedback = target.map(|target| {
            let authored = tree.authored_semantics(root);
            let mut labelled_by = SmallVec::new();
            if tree
                .authored_semantics(target.owner)
                .is_none_or(|semantics| {
                    semantics.labelled_by_targets().next().is_none()
                        && (semantics.label.is_none()
                            || semantics.label.as_ref()
                                == authored.and_then(|field| field.label.as_ref()))
                })
            {
                labelled_by.extend(
                    authored
                        .into_iter()
                        .flat_map(|semantics| semantics.labelled_by_targets()),
                );
                if labelled_by.is_empty() {
                    labelled_by.extend(label_part);
                }
            }
            FieldFeedback {
                owner: target.owner,
                required: field.required,
                invalid: status.valid == Some(false),
                error: error_part.filter(|_| public_issue.is_some()),
                description: public_issue
                    .filter(|_| error_part.is_none())
                    .map(|issue| issue.message.clone()),
                described_by: authored
                    .into_iter()
                    .flat_map(|semantics| semantics.described_by_targets())
                    .collect(),
                labelled_by,
            }
        });
        let feedback_changed = field.feedback != feedback;
        if feedback_changed {
            field.feedback = feedback;
        }
        let old_containers = (field.containers != containers)
            .then(|| std::mem::replace(&mut field.containers, containers.clone()));
        if (project
            || rebound
            || status_changed
            || issue_changed
            || projection_changed
            || previous_target != target)
            && let Some(projector) = &self.projector
        {
            let control = &self.controls[id];
            if let Behavior::Form(behavior) = &control.behavior {
                behavior.project_with_input(projector, tree, control, input_projection);
            }
        } else if private
            && value_changed
            && let Some(projector) = &self.projector
        {
            // A disclosure describes one revision, even when the next draft has the same status.
            for attribute in ["data-filled", "data-dirty"] {
                tree.set_state_attr(root, projector.channel(), attribute, None);
            }
        }
        if let Some(previous) = previous_target
            && target.is_none_or(|next| previous.owner != next.owner)
        {
            self.publish_field_feedback(tree, previous.owner);
        }
        if feedback_changed && let Some(target) = target {
            self.publish_field_feedback(tree, target.owner);
        }
        if let Some(old_containers) = &old_containers {
            for &group in old_containers
                .iter()
                .filter(|group| !containers.contains(group))
            {
                self.invalidate_related_fields(tree, group, id, true, targets);
                self.update_group(tree, group, id, None);
            }
        }
        if invalidate && let Some(&form) = containers.last() {
            self.invalidate_related_fields(tree, form, id, false, targets);
        }
        for group in containers {
            self.update_group(tree, group, id, Some(status));
        }
    }

    fn publish_field_feedback(&self, tree: &mut UiTree, owner: NodeId) {
        let mut semantics = ControlSemantics::default();
        for id in self.fields_at(tree, owner) {
            if let Behavior::Form(behavior) = &self.controls[id].behavior
                && let FormBehavior::Field(field) = behavior.as_ref()
                && let Some(feedback) = &field.feedback
                && feedback.owner == owner
            {
                semantics.state |= feedback.state();
                feedback.merge(&mut semantics);
            }
        }
        tree.set_control_semantic_feedback(
            owner,
            (semantics != ControlSemantics::default()).then_some(semantics),
        );
        self.project_pin_slots_at(tree, Some(owner));
    }
}
