//! Use checked event signatures and input slots to detect stale value forwarding.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};

use crate::typecheck::{
    Checker, Env, Expr, ExprKind, OP_LOAD_PARAM, PortArguments, Site, types::base,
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

fn parameter_slot(value: &Expr) -> Option<u16> {
    match value.kind {
        ExprKind::Load {
            opcode: OP_LOAD_PARAM,
            a,
            ..
        } => Some(a),
        _ => None,
    }
}

pub(in crate::typecheck) fn is_value_event(event: &str) -> bool {
    matches!(event, "change" | "input" | "select")
}

pub(in crate::typecheck) fn edited_inputs(actuals: &BTreeMap<String, Expr>) -> Vec<u16> {
    VALUE_INPUTS
        .iter()
        .filter_map(|input| parameter_slot(actuals.get(*input)?))
        .collect()
}

#[derive(Clone, Debug, Default)]
pub(in crate::typecheck) struct EditHandler {
    previous_inputs: Vec<u16>,
    payload_slots: Vec<u16>,
}

impl EditHandler {
    pub(in crate::typecheck) fn bind_payload(&mut self, slot: u16) {
        self.payload_slots.push(slot);
    }

    pub(in crate::typecheck) fn reads_payload(&self, value: &Expr) -> bool {
        !self.previous_inputs.is_empty()
            && !self.payload_slots.is_empty()
            && value.preorder().any(|value| {
                parameter_slot(value).is_some_and(|slot| self.payload_slots.contains(&slot))
            })
    }

    pub(in crate::typecheck) fn is_previous(&self, value: &Expr) -> bool {
        if self.previous_inputs.is_empty() {
            return false;
        }
        match &value.kind {
            ExprKind::Wrap(value)
            | ExprKind::Enum {
                payload: Some(value),
                ..
            } => self.is_previous(value),
            ExprKind::Composite { slots } => slots.iter().any(|(_, value)| self.is_previous(value)),
            _ => parameter_slot(value).is_some_and(|slot| self.previous_inputs.contains(&slot)),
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
        for (input, local) in &env.locals {
            let Some(slot) =
                parameter_slot(&local.value).filter(|slot| component_params.contains(slot))
            else {
                continue;
            };
            let actual_value = env.edited_inputs.contains(&slot);
            let matches_payload = parameters.map_or_else(
                || actual_value || input == "value",
                |fields| {
                    fields.iter().any(|(field, ty)| {
                        (actual_value || input == field.as_deref().unwrap_or("value"))
                            && base(local.value.ty) == base(*ty)
                    })
                },
            );
            if matches_payload {
                handler.previous_inputs.push(slot);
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
