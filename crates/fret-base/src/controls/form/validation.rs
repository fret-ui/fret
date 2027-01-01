//! Host validation requests, dependency invalidation and cross-field rule evaluation.

use super::field::FieldValue;
use super::target::FieldTargets;
use super::{Field, FieldGroup, FormBehavior};
use crate::controls::Behavior;
use crate::runtime::BaseRuntime;
use crate::{ControlId, ControlKind, ControlState, WriteIssue, WriteRejection};
use fret_core::semantics::SemanticsFlags;
use fret_core::{NodeId, UiTree};
use fret_data::store::SecretFieldAttrGrant;
use fret_data::{DataStore, PathId, UiValue};
use rustc_hash::{FxHashMap, FxHashSet};
use smallvec::SmallVec;
use smol_str::SmolStr;
use std::fmt;

/// A host-defined rule key scoped to one mounted form.
pub type CrossFieldRuleId = SmolStr;

/// Feedback from a form rule for one of its declared fields.
#[derive(Debug, Clone, PartialEq)]
pub struct CrossFieldViolation {
    pub(super) field: ControlId,
    pub(super) issue: WriteIssue,
}

impl CrossFieldViolation {
    /// Targets a field with feedback suitable for public display.
    pub fn new(field: ControlId, issue: WriteIssue) -> Self {
        Self { field, issue }
    }

    /// Returns the field that should display the issue.
    pub fn field(&self) -> ControlId {
        self.field
    }

    /// Returns the feedback supplied by the rule.
    pub fn issue(&self) -> &WriteIssue {
        &self.issue
    }
}

/// Read-only access to the enabled fields declared by a form validation rule.
/// Secret drafts stay in the editor. Only derived counts, emptiness and equality
/// are available to the rule for those fields.
pub struct FormValidationContext<'a> {
    tree: &'a UiTree,
    // Native commit receipts can arrive after publication without a store borrow.
    store: Option<&'a DataStore>,
    runtime: &'a BaseRuntime,
    form: ControlId,
    fields: &'a [ControlId],
}

impl std::fmt::Debug for FormValidationContext<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FormValidationContext")
            .field("form", &self.form)
            .field("fields", &self.fields)
            .finish_non_exhaustive()
    }
}

impl FormValidationContext<'_> {
    fn field(&self, id: ControlId) -> Option<&Field> {
        let field = self.runtime.field_state(id)?;
        (self.fields.contains(&id)
            && field.containers.last() == Some(&self.form)
            && !field.status.disabled
            && field.target.is_some())
        .then_some(field)
    }

    fn public_field(&self, id: ControlId) -> Option<&Field> {
        let field = self.field(id)?;
        let target = field.target?;
        let private = |control: &ControlState| {
            control.secret
                || self
                    .store
                    .is_some_and(|store| control.port().is_secret(store))
                || self
                    .tree
                    .semantic_flags(control.root)
                    .contains(SemanticsFlags::SECRET)
        };
        if field.private
            || private(&self.runtime.controls[id])
            || target
                .control
                .is_some_and(|nested| private(&self.runtime.controls[nested.id]))
            || target.editor.is_some_and(|editor| {
                self.tree
                    .semantic_flags(editor)
                    .contains(SemanticsFlags::SECRET)
            })
            || field.native_write.is_some_and(|(_, write)| {
                self.store.is_some_and(|store| {
                    store.privacy(write.path()) == Some(fret_data::PathPrivacy::Secret)
                })
            })
        {
            return None;
        }
        Some(field)
    }

    /// Borrows the accepted public value. Secret or unavailable fields return `None`.
    pub fn field_value(&self, id: ControlId) -> Option<&UiValue> {
        let field = self.public_field(id)?;
        if field.text_port.is_some() {
            return Some(self.runtime.controls[id].accepted_value());
        }
        if let Some(nested) = field.target?.control {
            return Some(self.runtime.controls[nested.id].accepted_value());
        }
        if let Some((_, write)) = field.native_write {
            return match self.store {
                Some(store) => store.public_value(write.path()),
                None => field.native_accepted.as_ref(),
            };
        }
        match field.previous.as_ref()? {
            FieldValue::Value(value) => Some(value),
            FieldValue::Secret { .. } => None,
        }
    }

    fn draft(&self, id: ControlId) -> Option<&str> {
        let field = self.field(id)?;
        if let Some(editor) = field.target?.editor
            && let Some(edit) = self.tree.text_edit(editor)
        {
            return Some(edit.draft());
        }
        self.field_value(id)?.as_str()
    }

    /// Borrows the current public text draft or string value. Secret fields return `None`.
    pub fn field_text(&self, id: ControlId) -> Option<&str> {
        self.public_field(id)?;
        self.draft(id)
    }

    /// Tests emptiness using the field's filled state, including for secret drafts.
    pub fn field_is_empty(&self, id: ControlId) -> Option<bool> {
        Some(!self.field(id)?.status.filled)
    }

    /// Compares the exact live text of two fields, including secret editors,
    /// without copying or returning either draft.
    pub fn secret_fields_equal(&self, a: ControlId, b: ControlId) -> Option<bool> {
        Some(self.draft(a)? == self.draft(b)?)
    }

    /// Counts Unicode scalar values in the live text, including secret drafts.
    pub fn field_char_count(&self, id: ControlId) -> Option<usize> {
        Some(self.draft(id)?.chars().count())
    }
}

type RuleCallback = dyn Fn(&FormValidationContext<'_>) -> Vec<CrossFieldViolation> + Send + Sync;

pub(super) struct CrossFieldRule {
    id: CrossFieldRuleId,
    fields: SmallVec<[ControlId; 2]>,
    evaluate: Box<RuleCallback>,
    pub(super) violations: Vec<CrossFieldViolation>,
}

impl fmt::Debug for CrossFieldRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CrossFieldRule")
            .field("id", &self.id)
            .field("fields", &self.fields)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default)]
pub(in crate::runtime) struct FormValidation {
    dependencies: FxHashMap<ControlId, FxHashSet<ControlId>>,
    pub(super) rules: Vec<CrossFieldRule>,
}

/// Identifies one host validation request for a retained field and port binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ValidationKey {
    control: ControlId,
    binding_generation: u32,
    validation_generation: u64,
}

impl ValidationKey {
    /// Identifies a validation request for a specific control binding.
    pub fn new(control: ControlId, binding_generation: u32, validation_generation: u64) -> Self {
        Self {
            control,
            binding_generation,
            validation_generation,
        }
    }

    /// Field that requested validation.
    pub fn control(&self) -> ControlId {
        self.control
    }

    /// Binding generation observed when validation began.
    pub fn binding_generation(&self) -> u32 {
        self.binding_generation
    }

    /// Request generation that distinguishes later validations on the same binding.
    pub fn validation_generation(&self) -> u64 {
        self.validation_generation
    }
}

/// The host validation state of the current field value.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum FieldValidationState {
    /// There is no current host validation result or request.
    #[default]
    Idle,
    /// The field awaits a result for the given request key.
    Pending(ValidationKey),
    /// The host accepted the current field value.
    Valid,
    /// The host rejected the current field value with validation feedback.
    Invalid(WriteRejection),
}

impl BaseRuntime {
    pub(super) fn form_group(&self, form: ControlId) -> Option<&FieldGroup> {
        let control = self.controls.get(form)?;
        let Behavior::Form(behavior) = &control.behavior else {
            return None;
        };
        match behavior.as_ref() {
            FormBehavior::Group(group) if control.spec.kind == ControlKind::Form => Some(group),
            _ => None,
        }
    }

    /// Invalidates the dependent field's host validation when the source changes.
    /// Both fields must belong to the form. Returns true for a newly inserted edge.
    pub fn link_field_validation_dependency(
        &mut self,
        form: ControlId,
        source_field: ControlId,
        dependent_field: ControlId,
    ) -> bool {
        let Some(group) = self.form_group(form) else {
            return false;
        };
        if source_field == dependent_field
            || !group.fields.contains_key(&source_field)
            || !group.fields.contains_key(&dependent_field)
        {
            return false;
        }
        self.index
            .form_validation
            .entry(form)
            .or_default()
            .dependencies
            .entry(source_field)
            .or_default()
            .insert(dependent_field)
    }

    /// Removes one directed validation dependency, returning whether it existed.
    pub fn unlink_field_validation_dependency(
        &mut self,
        form: ControlId,
        source_field: ControlId,
        dependent_field: ControlId,
    ) -> bool {
        self.index
            .form_validation
            .get_mut(&form)
            .and_then(|validation| validation.dependencies.get_mut(&source_field))
            .is_some_and(|edges| edges.remove(&dependent_field))
    }

    /// Removes all directed validation dependencies for this form.
    pub fn clear_field_validation_dependencies(&mut self, form: ControlId) {
        if let Some(validation) = self.index.form_validation.get_mut(&form) {
            validation.dependencies.clear();
        }
    }

    /// Registers a rule in evaluation order or replaces it in place, retiring its old feedback.
    /// Declare all fields the rule reads or targets. A disabled participant suspends the rule,
    /// and unmounting a participant removes it. A rule may return zero or more violations.
    /// Registration fails for a foreign tree, an empty field list, or a nonmember field.
    pub fn register_cross_field_rule<R>(
        &mut self,
        tree: &mut UiTree,
        form: ControlId,
        rule_id: impl Into<CrossFieldRuleId>,
        fields: &[ControlId],
        rule: impl Fn(&FormValidationContext<'_>) -> R + Send + Sync + 'static,
    ) -> bool
    where
        R: IntoIterator<Item = CrossFieldViolation>,
    {
        let Some(group) = self.form_group(form) else {
            return false;
        };
        if self.owner.is_none_or(|owner| owner.0 != tree.id())
            || fields.is_empty()
            || !fields.iter().all(|id| group.fields.contains_key(id))
        {
            return false;
        }
        let next = CrossFieldRule {
            id: rule_id.into(),
            fields: SmallVec::from_slice(fields),
            evaluate: Box::new(move |context| rule(context).into_iter().collect()),
            violations: Vec::new(),
        };
        let rules = &mut self.index.form_validation.entry(form).or_default().rules;
        if let Some(existing) = rules.iter_mut().find(|old| old.id == next.id) {
            let old = std::mem::replace(existing, next);
            self.refresh_violations(tree, old.violations);
        } else {
            rules.push(next);
        }
        true
    }

    /// Removes a named rule and its feedback. Returns true if it existed.
    pub fn remove_cross_field_rule(
        &mut self,
        tree: &mut UiTree,
        form: ControlId,
        rule_id: &str,
    ) -> bool {
        if self.owner.is_none_or(|owner| owner.0 != tree.id()) {
            return false;
        }
        let Some(validation) = self.index.form_validation.get_mut(&form) else {
            return false;
        };
        let Some(index) = validation.rules.iter().position(|rule| rule.id == rule_id) else {
            return false;
        };
        let old = validation.rules.remove(index);
        self.refresh_violations(tree, old.violations);
        true
    }

    /// Removes all rules and their feedback from this form.
    pub fn clear_cross_field_rules(&mut self, tree: &mut UiTree, form: ControlId) {
        if self.owner.is_some_and(|owner| owner.0 == tree.id())
            && let Some(validation) = self.index.form_validation.get_mut(&form)
        {
            let rules = std::mem::take(&mut validation.rules);
            self.refresh_violations(tree, rules.into_iter().flat_map(|rule| rule.violations));
        }
    }

    pub(super) fn refresh_violations(
        &mut self,
        tree: &mut UiTree,
        violations: impl IntoIterator<Item = CrossFieldViolation>,
    ) {
        let mut targets = FieldTargets::default();
        for violation in violations {
            if self.live_field(tree, violation.field).is_some() {
                self.refresh_field_with_projection(
                    tree,
                    violation.field,
                    false,
                    false,
                    false,
                    &mut targets,
                );
            }
        }
    }

    pub(super) fn evaluate_cross_field_rules(
        &mut self,
        tree: &mut UiTree,
        store: Option<&DataStore>,
        form: ControlId,
        fields: &[ControlId],
    ) {
        let Some(validation) = self
            .index
            .form_validation
            .get(&form)
            .filter(|state| !state.rules.is_empty())
        else {
            return;
        };
        // Collect all results against the same snapshot before publishing any feedback.
        let results: Vec<_> = validation
            .rules
            .iter()
            .map(|rule| {
                if !rule.fields.iter().all(|field| fields.contains(field)) {
                    return Vec::new();
                }
                let context = FormValidationContext {
                    tree,
                    store,
                    runtime: self,
                    form,
                    fields: &rule.fields,
                };
                let mut violations = (rule.evaluate)(&context);
                violations.retain(|violation| context.field(violation.field).is_some());
                violations
            })
            .collect();
        let mut changed = FxHashSet::default();
        let validation = self
            .index
            .form_validation
            .get_mut(&form)
            .expect("evaluated form");
        for (rule, next) in validation.rules.iter_mut().zip(results) {
            if rule.violations != next {
                changed.extend(
                    rule.violations
                        .iter()
                        .chain(&next)
                        .map(CrossFieldViolation::field),
                );
                rule.violations = next;
            }
        }
        for field in changed {
            self.refresh_field(tree, field, false, false);
        }
    }

    /// Starts host validation for the current value. Pending public fields block submit while enabled.
    pub fn begin_field_validation(
        &mut self,
        tree: &mut UiTree,
        id: ControlId,
    ) -> Option<ValidationKey> {
        self.live_field(tree, id)?;
        self.refresh_field(tree, id, false, false);
        let (field, binding_generation) = self.live_field(tree, id)?;
        let value = field.previous.clone()?;
        field.invalidate_validation();
        let key = ValidationKey {
            control: id,
            binding_generation,
            validation_generation: field.validation_generation,
        };
        field.validation = FieldValidationState::Pending(key);
        field.validated_value = Some(Box::new(value));
        self.refresh_field(tree, id, false, false);
        Some(key)
    }

    /// Applies a host result only while its request is current for this field and binding.
    pub fn resolve_field_validation(
        &mut self,
        tree: &mut UiTree,
        key: ValidationKey,
        result: Result<(), WriteRejection>,
    ) -> bool {
        let Some((field, generation)) = self.live_field(tree, key.control) else {
            return false;
        };
        if generation != key.binding_generation
            || field.validation != FieldValidationState::Pending(key)
        {
            return false;
        }
        self.refresh_field(tree, key.control, false, false);
        let Some((field, _)) = self.live_field(tree, key.control) else {
            return false;
        };
        if field.validation != FieldValidationState::Pending(key) {
            return false;
        }
        field.validation = match result {
            Ok(()) => FieldValidationState::Valid,
            Err(issue) => FieldValidationState::Invalid(issue),
        };
        self.refresh_field(tree, key.control, false, false);
        true
    }

    /// Returns retained host validation state for a mounted field.
    pub fn field_validation_state(&self, id: ControlId) -> Option<&FieldValidationState> {
        Some(&self.field_state(id)?.validation)
    }

    /// Publishes one authorized attribute on a secret Field root for the current projection.
    /// Call after reconciliation. A subsequent Field projection clears the disclosure.
    pub fn publish_secret_field_attr(
        &mut self,
        tree: &mut UiTree,
        store: &DataStore,
        id: ControlId,
        (editor, path): (NodeId, PathId),
        attribute: &str,
        authorization: Option<&SecretFieldAttrGrant>,
    ) -> bool {
        if !self.owns(tree, store)
            || !matches!(attribute, "data-filled" | "data-dirty")
            || self.live_field(tree, id).is_none()
        {
            return false;
        }
        self.refresh_field(tree, id, false, false);
        let root = self.controls[id].root;
        let Some((field, _)) = self.live_field(tree, id) else {
            return false;
        };
        if !field.private {
            return false;
        }
        let allowed = field
            .target
            .is_some_and(|target| target.editor == Some(editor))
            && tree.semantic_flags(editor).contains(SemanticsFlags::SECRET)
            && store.allows_derived_field_attr(
                tree,
                (editor, Some(path)),
                root,
                attribute,
                authorization,
            );
        let enabled = match attribute {
            "data-filled" => field.status.filled,
            _ => field.status.dirty,
        };
        if let Some(projector) = &self.projector {
            tree.set_state_attr(
                root,
                projector.channel(),
                attribute,
                (allowed && enabled).then_some("true"),
            );
        }
        allowed
    }

    pub(super) fn clear_form_violations(&mut self, form: ControlId) {
        if let Some(validation) = self.index.form_validation.get_mut(&form) {
            for rule in &mut validation.rules {
                rule.violations.clear();
            }
        }
    }

    pub(super) fn invalidate_related_fields(
        &mut self,
        tree: &UiTree,
        form: ControlId,
        source: ControlId,
        retiring: bool,
        targets: &mut FieldTargets,
    ) {
        let Some(validation) = self.index.form_validation.get_mut(&form) else {
            return;
        };
        let mut dependents = FxHashSet::default();
        if validation.dependencies.contains_key(&source) {
            let mut stack: SmallVec<[ControlId; 4]> = smallvec::smallvec![source];
            while let Some(id) = stack.pop() {
                if let Some(edges) = validation.dependencies.get(&id) {
                    for &dependent in edges {
                        if dependent != source && dependents.insert(dependent) {
                            stack.push(dependent);
                        }
                    }
                }
            }
        }
        for rule in &mut validation.rules {
            if !rule.fields.contains(&source)
                && !rule.fields.iter().any(|field| dependents.contains(field))
            {
                continue;
            }
            targets.refresh.extend(
                rule.violations
                    .drain(..)
                    .filter(|violation| !retiring || violation.field != source)
                    .map(|violation| violation.field),
            );
        }
        if retiring {
            validation
                .rules
                .retain(|rule| !rule.fields.contains(&source));
            validation.dependencies.retain(|&id, edges| {
                edges.remove(&source);
                id != source && !edges.is_empty()
            });
        }
        for dependent in dependents {
            if let Some((field, _)) = self.live_field(tree, dependent) {
                field.invalidate_validation();
                targets.refresh.push(dependent);
            }
        }
    }
}
