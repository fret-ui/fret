//! Use checked event signatures and input slots to detect stale value forwarding.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

use crate::typecheck::{
    Checker, Env, Expr, ExprKind, NominalTypeKind, OP_LOAD_PARAM, PortArguments, Site,
    types::{Types, base},
};
use fret_syntax::SyntaxNode;

const VALUE_INPUTS: &[&str] = &[
    "value",
    "text",
    "checked",
    "selected",
    "selection",
    "query",
    "page",
    "key",
    "keys",
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct InputPath {
    slot: u16,
    fields: Vec<u16>,
}

impl InputPath {
    fn of(value: &Expr) -> Option<Self> {
        match &value.kind {
            ExprKind::Load {
                opcode: OP_LOAD_PARAM,
                a,
                ..
            } => Some(Self {
                slot: *a,
                fields: Vec::new(),
            }),
            ExprKind::Field {
                receiver, index, ..
            } => {
                let mut path = Self::of(receiver)?;
                path.fields.push(*index);
                Some(path)
            }
            ExprKind::Wrap(value) => Self::of(value),
            _ => None,
        }
    }
}

pub(in crate::typecheck) fn is_value_event(event: &str) -> bool {
    matches!(event, "change" | "input" | "select" | "complete" | "submit")
}

pub(in crate::typecheck) fn edited_input(actuals: &BTreeMap<String, Expr>) -> Option<Expr> {
    VALUE_INPUTS
        .iter()
        .find_map(|input| actuals.get(*input).cloned())
}

#[derive(Clone, Debug, Default)]
pub(in crate::typecheck) struct EditHandler {
    previous_inputs: Vec<InputPath>,
}

impl EditHandler {
    // Event payloads can explicitly carry history in named `previous` fields.
    pub(in crate::typecheck) fn is_previous(
        &self,
        value: &Expr,
        history_fields: Option<&Types>,
    ) -> bool {
        if self.previous_inputs.is_empty() {
            return false;
        }
        match &value.kind {
            ExprKind::Wrap(value)
            | ExprKind::Enum {
                payload: Some(value),
                ..
            } => self.is_previous(value, history_fields),
            ExprKind::Composite { slots } => {
                let record = history_fields
                    .and_then(|types| types.get(value.ty))
                    .filter(|nominal| nominal.kind == NominalTypeKind::Struct);
                slots.iter().any(|(index, value)| {
                    let history = record
                        .and_then(|record| record.members.get(usize::from(*index)))
                        .is_some_and(|(name, _)| name == "previous");
                    !history && self.is_previous(value, history_fields)
                })
            }
            ExprKind::Branch { yes, no, .. }
            | ExprKind::Coalesce {
                left: yes,
                right: no,
            } => self.is_previous(yes, history_fields) || self.is_previous(no, history_fields),
            _ => InputPath::of(value).is_some_and(|path| self.previous_inputs.contains(&path)),
        }
    }
}

impl Checker<'_> {
    pub(in crate::typecheck) fn edit_handler(
        &self,
        site: Site,
        env: &Env,
        event: &str,
        parameters: Option<&PortArguments>,
        has_binder: bool,
    ) -> EditHandler {
        let mut handler = EditHandler::default();
        if !is_value_event(event) || parameters.map_or(!has_binder, Vec::is_empty) {
            return handler;
        }
        let component_params: BTreeSet<_> = self
            .checked
            .component_parameters
            .range((site.owner, 0)..=(site.owner, u32::MAX))
            .map(|(_, &slot)| slot)
            .collect();
        let component_input =
            |value| InputPath::of(value).filter(|path| component_params.contains(&path.slot));
        if let Some(input) = &env.edited_input {
            // A resolved value port can read local state or an extern. In either
            // case a similarly named component parameter is unrelated to the edit.
            if parameters.is_none_or(|fields| {
                fields.iter().any(|(field, ty)| {
                    VALUE_INPUTS.contains(&field.as_deref().unwrap_or("value"))
                        && base(input.ty) == base(*ty)
                })
            }) && let Some(path) = component_input(input)
            {
                handler.previous_inputs.push(path);
            }
            return handler;
        }
        for (input, local) in &env.locals {
            let Some(path) = component_input(&local.value) else {
                continue;
            };
            let matches_payload = parameters.map_or_else(
                || input == "value",
                |fields| {
                    fields.iter().any(|(field, ty)| {
                        VALUE_INPUTS.contains(&field.as_deref().unwrap_or("value"))
                            && input == field.as_deref().unwrap_or("value")
                            && base(local.value.ty) == base(*ty)
                    })
                },
            );
            if matches_payload {
                handler.previous_inputs.push(path);
            }
        }
        handler
    }

    pub(in crate::typecheck) fn stale_change_prop(&mut self, site: Site, value: &SyntaxNode) {
        self.lint(
            site,
            value,
            "stale_change_prop_emit",
            "bind and forward the event payload instead of the enclosing component's previous input",
        );
    }
}
