//! Host attachment presence across compiled entry templates and their slot projections.

use super::{branches, slots};
use crate::{HostSlotPresence, typecheck::Checked};
use fret_syntax::{
    SyntaxKind as K, SyntaxNode,
    ast::{self, AstNode},
};
use std::collections::{BTreeMap, BTreeSet};

type Attachments = BTreeMap<String, HostSlotPresence>;
type Fills = BTreeMap<String, Attachments>;

#[derive(Default)]
pub(crate) struct EntryContracts {
    pub(crate) names: BTreeSet<String>,
    pub(crate) parameters: BTreeMap<(String, String), bool>,
    pub(crate) host_slots: BTreeMap<(String, String), HostSlotPresence>,
}

pub(in crate::typecheck) fn entry_parameter_required(param: &ast::Param) -> bool {
    match param.mode() {
        ast::ParamMode::Input => param.default_value().is_none(),
        ast::ParamMode::RequiredInout => true,
        ast::ParamMode::Inout | ast::ParamMode::RootProps => false,
    }
}

pub(crate) fn entry_contracts(checked: &Checked) -> EntryContracts {
    let mut result = EntryContracts::default();
    let mut collector = Collector {
        checked,
        templates: BTreeMap::new(),
    };
    for (id, owner) in checked.owners.iter().enumerate() {
        let names = owner
            .entry_names
            .iter()
            .filter(|name| checked.structure.public_entries.contains(*name));
        let mut attachments = None;
        let mut parameters = None;
        for entry in names {
            result.names.insert(entry.clone());
            let parameters = parameters.get_or_insert_with(|| {
                ast::child::<ast::CompParams>(&owner.node)
                    .iter()
                    .flat_map(ast::CompParams::parameters)
                    .filter(|param| param.mode() != ast::ParamMode::RootProps)
                    .filter_map(|param| {
                        Some((super::name(param.name()?), entry_parameter_required(&param)))
                    })
                    .collect::<Vec<_>>()
            });
            result.parameters.extend(
                parameters
                    .iter()
                    .map(|(name, required)| ((entry.clone(), name.clone()), *required)),
            );
            if !checked.host_slot_nodes.is_empty() {
                let Ok(id) = u16::try_from(id) else { break };
                let attachments =
                    attachments.get_or_insert_with(|| collector.template(id, Fills::new()));
                result.host_slots.extend(
                    attachments
                        .iter()
                        .map(|(key, &presence)| ((entry.clone(), key.clone()), presence)),
                );
            }
        }
    }
    result
}

struct Collector<'a> {
    checked: &'a Checked,
    templates: BTreeMap<u16, BTreeMap<Fills, Attachments>>,
}

impl Collector<'_> {
    fn template(&mut self, owner: u16, fills: Fills) -> Attachments {
        if let Some(attachments) = self
            .templates
            .get(&owner)
            .and_then(|calls| calls.get(&fills))
        {
            return attachments.clone();
        }
        let Some(template) = self.checked.owners.get(usize::from(owner)) else {
            return Attachments::new();
        };
        let attachments = self.visit(owner, &template.node, &fills);
        self.templates
            .entry(owner)
            .or_default()
            .insert(fills, attachments.clone());
        attachments
    }

    fn visit(&mut self, owner: u16, node: &SyntaxNode, fills: &Fills) -> Attachments {
        match node.kind() {
            K::Node => {
                let site = (owner, node.range().start);
                if let Some(&callee) = self.checked.component_calls.get(&site)
                    && let Some(call) = ast::Node::cast(node.clone())
                {
                    let supplied = slots::fills(&call)
                        .into_iter()
                        .filter(|fill| fill_supplied(fill, fills))
                        .map(|fill| (fill.name, self.sequence(owner, fill.nodes, fills)))
                        .collect();
                    return self.template(callee, supplied);
                }
                let mut attachments = self.sequence(owner, node.children(), fills);
                if let Some(key) = self.checked.host_slot_nodes.get(&site) {
                    attachments.insert(key.clone(), HostSlotPresence::Unconditional);
                }
                attachments
            }
            K::Slot => {
                let name = ast::Slot::cast(node.clone())
                    .and_then(|slot| super::key(slot.key()))
                    .unwrap_or_default();
                fills
                    .get(&name)
                    .cloned()
                    .unwrap_or_else(|| self.sequence(owner, node.children(), fills))
            }
            K::IfNode | K::MatchNode => {
                let mut arms = branches(node).map(|body| {
                    body.map_or_else(Attachments::new, |body| self.visit(owner, &body, fills))
                });
                let mut attachments = arms.next().unwrap_or_default();
                for arm in arms {
                    for (key, presence) in &mut attachments {
                        *presence = (*presence).min(
                            arm.get(key)
                                .copied()
                                .unwrap_or(HostSlotPresence::Conditional),
                        );
                    }
                    for key in arm.into_keys() {
                        attachments
                            .entry(key)
                            .or_insert(HostSlotPresence::Conditional);
                    }
                }
                attachments
            }
            K::ForNode => {
                let mut attachments = self.sequence(owner, node.children(), fills);
                attachments
                    .values_mut()
                    .for_each(|presence| *presence = HostSlotPresence::Conditional);
                attachments
            }
            K::Component | K::ComponentBody | K::NodeBody | K::Body => {
                self.sequence(owner, node.children(), fills)
            }
            _ => Attachments::new(),
        }
    }

    fn sequence(
        &mut self,
        owner: u16,
        nodes: impl IntoIterator<Item = SyntaxNode>,
        fills: &Fills,
    ) -> Attachments {
        let mut combined: Attachments = BTreeMap::new();
        for node in nodes {
            for (key, presence) in self.visit(owner, &node, fills) {
                combined
                    .entry(key)
                    .and_modify(|current| *current = (*current).max(presence))
                    .or_insert(presence);
            }
        }
        combined
    }
}

fn fill_supplied(fill: &slots::Fill, upstream: &Fills) -> bool {
    if fill.relay()
        && let [node] = fill.nodes.as_slice()
        && let Some(slot) = ast::Slot::cast(node.clone())
        && slot.body().is_none_or(|body| body.items().next().is_none())
    {
        return upstream.contains_key(&super::key(slot.key()).unwrap_or_default());
    }
    true
}
