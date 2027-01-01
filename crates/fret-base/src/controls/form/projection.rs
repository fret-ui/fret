//! Control configuration, group status aggregation and projection onto semantic parts.

use super::spec::{DEFAULT_PIN_LENGTH, ERROR, ERROR_TEXT, LABEL, MAX_PIN_LENGTH, RESET, SUBMIT};
use super::target::primary_part;
use super::{Field, PinInput};
use crate::controls::Behavior;
use crate::controls::props::TypedProps;
use crate::projector::{Projection, activatable, activation};
use crate::registry::{INPUT, TRIGGER};
use crate::runtime::BaseRuntime;
use crate::{ControlId, ControlKind, ControlProjector, ControlState, WriteRejection};
use fret_core::input::ControlKeys;
use fret_core::semantics::{SemanticsFlags, SemanticsProperties};
use fret_core::text::{PinPattern, TextContent};
use fret_core::{FocusMode, NodeId, OccupantId, PseudoState as P, UiTree};
use fret_data::UiValue;
use rustc_hash::FxHashMap;
use smallvec::SmallVec;
use std::sync::Arc;

#[derive(Debug)]
pub(crate) enum FormBehavior {
    Field(Box<Field>),
    Group(FieldGroup),
    PinInput(PinInput),
}

#[derive(Debug, Default)]
pub(crate) struct FieldGroup {
    pub(super) fields: FxHashMap<ControlId, FieldStatus>,
    counts: [usize; 7],
    pub(super) disabled: bool,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct FieldStatus {
    pub(super) dirty: bool,
    pub(super) touched: bool,
    pub(super) filled: bool,
    pub(super) focused: bool,
    pub(super) disabled: bool,
    pub(super) valid: Option<bool>,
    pub(super) validating: bool,
}

impl FormBehavior {
    pub(crate) fn new(kind: ControlKind) -> Self {
        match kind {
            ControlKind::Field => Self::Field(Box::default()),
            ControlKind::PinInput => Self::PinInput(PinInput::default()),
            _ => Self::Group(FieldGroup::default()),
        }
    }

    pub(crate) fn configure(&mut self, prop: TypedProps<impl Fn(&str) -> UiValue>) {
        if let Self::Field(field) = self {
            field.required = prop.bool("required", false);
            field.required_message = prop.nonempty("required-message");
            field.external_valid = prop.opt_bool("valid");
            field.external_error = prop.nonempty("error").map(|message| WriteRejection {
                code: prop
                    .nonempty("error-code")
                    .unwrap_or_else(|| "external".into()),
                message,
            });
        } else if let Self::PinInput(pin) = self {
            pin.length = prop
                .i64("length")
                .unwrap_or(DEFAULT_PIN_LENGTH)
                .clamp(1, MAX_PIN_LENGTH as i64) as usize;
            pin.pattern = match prop.smol_str("pattern").as_deref() {
                Some("numeric") => PinPattern::Numeric,
                Some("alphanumeric") => PinPattern::Alphanumeric,
                _ => PinPattern::Any,
            };
            pin.mask = prop.bool("mask", false);
        }
    }

    pub(crate) fn default_value(&self) -> UiValue {
        match self {
            Self::PinInput(_) => UiValue::from(""),
            _ => UiValue::Null,
        }
    }

    pub(crate) fn accepts(&self, value: &UiValue) -> bool {
        match self {
            Self::Field(field) => {
                field.text_port.is_some() && matches!(value, UiValue::Str(_) | UiValue::Null)
            }
            Self::PinInput(pin) => {
                pin.editor.is_some() && value.as_str().is_some_and(|text| pin.accepts(text))
            }
            Self::Group(_) => false,
        }
    }

    pub(crate) fn project(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
    ) {
        if matches!(self, Self::Group(_)) {
            self.project_with_input(projector, tree, control, None);
        }
    }

    pub(super) fn project_with_input(
        &self,
        projector: &ControlProjector,
        tree: &mut UiTree,
        control: &ControlState,
        input_projection: Option<(OccupantId, OccupantId)>,
    ) {
        let (status, issue) = match self {
            Self::Field(field) => {
                let private = field.private
                    || control.secret
                    || field
                        .target
                        .and_then(|target| target.editor)
                        .is_some_and(|editor| {
                            tree.semantic_flags(editor).contains(SemanticsFlags::SECRET)
                        });
                (field.public_status(private), field.public_issue(private))
            }
            Self::Group(group) => (group.status(), None),
            Self::PinInput(_) => return,
        };
        let mut labels: SmallVec<[NodeId; 4]> = tree
            .authored_semantics(control.root)
            .into_iter()
            .flat_map(|semantics| semantics.labelled_by_targets())
            .collect();
        if labels.is_empty() {
            labels.extend(control.part(LABEL).filter(|&label| {
                control.spec.kind != ControlKind::Form || !tree.children(label).is_empty()
                    || tree.semantic_node(label).is_some_and(|node| node.label.as_deref().is_some_and(|text| !text.trim().is_empty()))
                    || matches!(tree.text_content(label), Some(TextContent::Plain(text)) if !text.trim().is_empty())
            }));
        }
        let error = control.part(ERROR);
        let inputs = primary_part(tree, control, INPUT);
        let target = match self {
            Self::Field(field) => field.target,
            Self::Group(_) | Self::PinInput(_) => None,
        };
        for (node, part) in std::iter::once((control.root, None))
            .chain(input_projection.map(|(_, target)| (target.node(), Some(INPUT))))
            .chain(error.map(|node| (node, Some(ERROR))))
        {
            let mut projection = status.projection();
            if matches!(self, Self::Field(field) if field.text_port == Some(node)) {
                projection.pseudo.set(
                    P::READ_ONLY,
                    !control.writable() || control.waiting_for_receipt(),
                );
            }
            if part == Some(ERROR) {
                projection.semantics.inert = issue.is_none();
            } else {
                if tree
                    .authored_semantics(node)
                    .is_none_or(|semantics| semantics.labelled_by_targets().next().is_none())
                {
                    projection
                        .semantics
                        .additional_labels
                        .extend_from_slice(&labels);
                }
            }
            if part.is_none() {
                projection
                    .semantics
                    .controls
                    .extend(target.map(|target| target.owner).or(inputs));
                if let Self::Field(field) = self {
                    let mut properties = SemanticsProperties::default();
                    properties.required = field.required.then_some(true);
                    let active_error = error.filter(|_| issue.is_some());
                    properties.error_message = active_error;
                    if field.required || properties.error_message.is_some() {
                        projection.semantics.properties = Some(Arc::new(properties));
                    }
                    projection
                        .semantics
                        .additional_descriptions
                        .extend(active_error);
                }
            }
            if let Some(issue) = issue {
                projection.attr("data-error", issue.message.clone());
                projection.attr("data-error-code", issue.code.clone());
                if part.is_none() && error.is_none() {
                    projection.semantics.description = Some(issue.message.clone());
                }
            }
            if let Some((source, _)) = input_projection.filter(|_| part == Some(INPUT)) {
                projector.project_owned(
                    tree,
                    source,
                    node,
                    control.spec.projections,
                    part,
                    projection,
                );
            } else {
                projector.project(tree, control.spec, node, part, projection);
            }
        }
        let feedback = issue.map_or("", |issue| issue.message.as_str());
        if let Some(error) = control.part(ERROR_TEXT).or(error)
            && matches!(tree.text_content(error), Some(TextContent::Plain(text)) if text != feedback)
        {
            let _ = tree
                .node_mut(error)
                .and_then(|mut node| node.set_text(feedback));
        }
        if control.spec.kind == ControlKind::Form {
            for (part, action) in [(TRIGGER, SUBMIT), (RESET, RESET.0)] {
                let Some(node) = control.part(part) else {
                    continue;
                };
                let writable = part == RESET
                    || control.actions.contains_key(&(action, node))
                    || control.actions.contains_key(&(action, control.root));
                activation(tree, node, FocusMode::All, ControlKeys::empty());
                let mut projection = Projection::default();
                projection.semantics.actions = activatable(writable);
                projector.project(tree, control.spec, node, Some(part), projection);
            }
        }
    }
}

impl FieldStatus {
    fn flags(self) -> [bool; 7] {
        [
            self.dirty,
            self.touched,
            self.filled,
            self.focused,
            !self.disabled && self.valid == Some(true),
            !self.disabled && self.valid == Some(false),
            self.validating,
        ]
    }

    fn projection(self) -> Projection {
        let mut projection = Projection::default();
        projection.semantics.aria_disabled = self.disabled;
        for (key, enabled) in [
            ("data-dirty", self.dirty),
            ("data-touched", self.touched),
            ("data-filled", self.filled),
            ("data-focused", self.focused),
            ("data-disabled", self.disabled),
            ("data-validating", self.validating),
        ] {
            if enabled {
                projection.attr(key, "true");
            }
        }
        if let Some(valid) = self.valid {
            projection.attr("data-valid", if valid { "true" } else { "false" });
            projection.pseudo.set(P::INVALID, !valid);
        }
        projection
    }
}

impl FieldGroup {
    fn update(&mut self, field: ControlId, next: Option<FieldStatus>) -> bool {
        if self.fields.get(&field).copied() == next {
            return false;
        }
        let previous = if let Some(next) = next {
            self.fields.insert(field, next)
        } else {
            self.fields.remove(&field)
        };
        let before = previous.unwrap_or_default().flags();
        let after = next.unwrap_or_default().flags();
        for (count, (before, after)) in self.counts.iter_mut().zip(before.into_iter().zip(after)) {
            *count = *count + usize::from(after) - usize::from(before);
        }
        true
    }

    fn status(&self) -> FieldStatus {
        let [dirty, touched, filled, focused, valid, invalid, validating] = self.counts;
        FieldStatus {
            dirty: dirty != 0,
            touched: touched != 0,
            filled: filled != 0,
            focused: focused != 0,
            disabled: self.disabled,
            valid: if invalid != 0 {
                Some(false)
            } else if valid != 0 {
                Some(true)
            } else {
                None
            },
            validating: validating != 0,
        }
    }
}

impl BaseRuntime {
    pub(super) fn update_group(
        &mut self,
        tree: &mut UiTree,
        group: ControlId,
        field: ControlId,
        status: Option<FieldStatus>,
    ) {
        let Some(control) = self.controls.get_mut(group) else {
            return;
        };
        if let Behavior::Form(behavior) = &mut control.behavior
            && let FormBehavior::Group(group) = behavior.as_mut()
            && group.update(field, status)
            && let Some(projector) = &self.projector
        {
            control.behavior.project(projector, tree, control);
        }
    }
}
