//! Slot interfaces, fill validation, and layout cardinality.

use super::*;
use crate::SlotCardinality;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SlotConfig {
    anchor: bool,
    handle: Option<String>,
    part: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct Slot {
    pub(super) config: SlotConfig,
    name: String,
    shadowed_by: Vec<BTreeSet<String>>,
    params: Vec<(String, Option<String>)>,
    display_types: Vec<Option<String>>,
    repeated: bool,
    exact: bool,
    can_omit: bool,
    has_fallback: bool,
    pub(super) parts: BTreeMap<u32, BTreeSet<String>>,
    pub(super) part_caps: CapRequest,
    pub(super) fallback: Cardinality,
}

impl Slot {
    fn signature(&self) -> String {
        let params = self
            .params
            .iter()
            .enumerate()
            .map(|(index, (name, ty))| {
                let display = ty
                    .as_deref()
                    .or_else(|| self.display_types.get(index).and_then(Option::as_deref))
                    .unwrap_or("_");
                format!("{name}: {display}")
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("slot {}({params})", slot_label(&self.name))
    }

    fn required(&self) -> bool {
        self.exact && !self.can_omit
    }

    pub(super) fn contract(&self, name: &str, fields: Vec<SlotField>) -> SlotContract {
        let parts: BTreeSet<_> = self.parts.values().flatten().cloned().collect();
        let part = if parts.len() == 1 {
            parts.first().cloned()
        } else {
            None
        };
        SlotContract {
            name: name.to_owned(),
            fields,
            required: self.required(),
            has_fallback: self.has_fallback,
            cardinality: if self.exact {
                SlotCardinality::ExactOne
            } else {
                SlotCardinality::Any
            },
            anchored: self.config.anchor,
            repeatable: self.repeated,
            part,
            parts,
            capability_mask: self.part_caps.mask,
        }
    }
}

pub(super) type Slots = BTreeMap<String, Slot>;

#[derive(Debug)]
pub(super) struct Fill {
    pub(super) name: String,
    pub(super) explicit: Option<ast::FillSlot>,
    pub(super) nodes: Vec<SyntaxNode>,
}

impl Fill {
    fn span(&self) -> Option<(u32, u32)> {
        Some((
            self.nodes.first()?.range().start,
            self.nodes.last()?.range().end,
        ))
    }

    pub(super) fn relay(&self) -> bool {
        self.explicit.as_ref().is_some_and(|fill| {
            fill.delegation().is_some() || fill.arguments().any(|arg| arg.is_relay())
        })
    }

    pub(super) fn delegation(&self) -> Option<ast::SlotDelegation> {
        self.explicit.as_ref()?.delegation()
    }
}

pub(super) fn fills(node: &ast::Node) -> Vec<Fill> {
    let mut fills = Vec::new();
    let Some(body) = node.body() else {
        return fills;
    };
    let mut free = Vec::new();
    let mut has_items = false;
    for item in body.items() {
        has_items = true;
        if let Some(explicit) = ast::FillSlot::cast(item.syntax().clone()) {
            let nodes = if let Some(delegation) = explicit.delegation() {
                vec![delegation.syntax().clone()]
            } else {
                explicit
                    .body()
                    .into_iter()
                    .flat_map(|body| body.syntax().children().collect::<Vec<_>>())
                    .collect()
            };
            fills.push(Fill {
                name: key(explicit.name()).unwrap_or_default(),
                explicit: Some(explicit),
                nodes,
            });
        } else if flow_item(item.syntax()) {
            free.push(item.syntax().clone());
        }
    }
    if !free.is_empty() || !has_items {
        fills.push(Fill {
            name: String::new(),
            explicit: None,
            nodes: free,
        });
    }
    fills
}

pub(super) struct Flow<'a, 's> {
    pub(super) source: Source<'a>,
    pub(super) components: &'s Components,
    pub(super) slots: &'s Slots,
}

impl Flow<'_, '_> {
    fn items(&self, items: impl IntoIterator<Item = SyntaxNode>) -> Cardinality {
        items
            .into_iter()
            .fold(Cardinality::ZERO, |count, item| count.add(self.one(&item)))
    }

    pub(super) fn one(&self, node: &SyntaxNode) -> Cardinality {
        match node.kind() {
            K::Node => {
                ast::Node::cast(node.clone()).map_or(Cardinality::ANY, |node| self.node(&node))
            }
            K::IfNode | K::MatchNode => branches(node)
                .map(|body| body.map_or(Cardinality::ZERO, |body| self.one(&body)))
                .reduce(Cardinality::either)
                .unwrap_or(Cardinality::ZERO),
            K::Body | K::NodeBody | K::ComponentBody => self.items(node.children()),
            K::ForNode => Cardinality::ANY,
            K::Slot | K::SlotDelegation => {
                let name = slot_name(node);
                if self.slots.get(&name).is_some_and(|contract| contract.exact) {
                    Cardinality::ONE
                } else {
                    Cardinality::ANY
                }
            }
            _ => Cardinality::ZERO,
        }
    }

    pub(super) fn inherited_fallback(&self, slot: &ast::SlotDelegation) -> Cardinality {
        delegated_target(self.source, self.components, slot)
            .map_or(Cardinality::ZERO, |(target, _)| target.fallback)
    }

    pub(super) fn root_slot(&self, node: &SyntaxNode) -> Option<String> {
        let mut items = node.children().filter(flow_item);
        let root = items.next().filter(|_| items.next().is_none())?;
        if root.kind() == K::Slot {
            return Some(slot_name(&root));
        }
        let call = ast::Node::cast(root)?;
        if has_directive(&call, BuiltinDirective::Portal) {
            return None;
        }
        let inner = self
            .components
            .get(&self.source.component(&call)?)?
            .root_slot
            .as_ref()?;
        let delegation = fills(&call)
            .into_iter()
            .find(|fill| &fill.name == inner)?
            .delegation()?;
        Some(slot_name(delegation.syntax()))
    }

    fn node(&self, node: &ast::Node) -> Cardinality {
        if has_directive(node, BuiltinDirective::Portal) {
            return Cardinality::ZERO;
        }
        if actual(node, "display")
            .and_then(|value| dot(&value))
            .as_deref()
            == Some("contents")
        {
            return node
                .body()
                .map_or(Cardinality::ZERO, |body| self.one(body.syntax()));
        }
        self.source
            .component(node)
            .and_then(|callee| self.components.get(&callee))
            .map_or(Cardinality::ONE, |callee| {
                if let Some(slot) = &callee.root_slot {
                    if let Some(fill) = fills(node).into_iter().find(|fill| fill.name == *slot) {
                        return self.items(fill.nodes);
                    }
                    return callee
                        .slots
                        .get(slot)
                        .map_or(Cardinality::ANY, |slot| slot.fallback);
                }
                callee.roots
            })
    }
}

fn slot_label(name: &str) -> &str {
    if name.is_empty() { "(default)" } else { name }
}

pub(super) fn slot_name(node: &SyntaxNode) -> String {
    key(ast::Slot::cast(node.clone())
        .and_then(|slot| slot.key())
        .or_else(|| ast::SlotDelegation::cast(node.clone()).and_then(|slot| slot.outer_name())))
    .unwrap_or_default()
}

fn slot_ancestors(node: &SyntaxNode) -> BTreeSet<String> {
    std::iter::successors(node.parent(), |parent| parent.parent())
        .filter(|node| matches!(node.kind(), K::Slot | K::SlotDelegation))
        .map(slot_name)
        .collect()
}

// This check compares known storage types. Nominal and expression checking
// remains responsible for contextual typing and unknown types.
fn slot_value_type(source: Source<'_>, component: &ast::Component, expr: Expr) -> Option<String> {
    let value = ungroup(expr)?;
    let ty = match value {
        Expr::Literal(value) => {
            let token = value.value()?;
            match token.kind() {
                K::String | K::Raw => "String",
                K::Color => "Color",
                K::Ident if token.text() != "null" => "Bool",
                K::NumCandidate => match split_numeric(token.text())?.1 {
                    "u64" => "u64",
                    "ms" | "s" => "Duration",
                    "deg" | "rad" | "turn" => "Angle",
                    "x" => "RatioScale",
                    "px" | "dp" | "rem" | "vw" | "vh" | "vmin" | "vmax" => "Length",
                    "" if token.text().contains('.') => "Number",
                    "" => "Int",
                    _ => return None,
                },
                _ => return None,
            }
        }
        Expr::Name(value) => {
            let identifier = name(value.name()?);
            let ty = component
                .parameters()
                .into_iter()
                .flat_map(|params| params.parameters().collect::<Vec<_>>())
                .find(|param| param.name().map(name).as_ref() == Some(&identifier))
                .and_then(|param| param.type_expr())
                .or_else(|| {
                    source
                        .resolve(&identifier)
                        .and_then(|(_, node)| ast::child::<ast::TypeExpr>(node))
                })?;
            let type_name = name(ty.name()?);
            let nullable = ty.is_nullable();
            // A source spelling alone cannot equate or distinguish nominal aliases.
            return matches!(
                type_name.as_str(),
                "String"
                    | "Color"
                    | "Bool"
                    | "u64"
                    | "Int"
                    | "Number"
                    | "Duration"
                    | "Angle"
                    | "Ratio"
                    | "RatioScale"
                    | "Length"
            )
            .then(|| {
                if nullable {
                    format!("{type_name}?")
                } else {
                    type_name
                }
            });
        }
        Expr::Prefix(value) if value.operator()?.kind() == K::Bang => "Bool",
        Expr::Prefix(value) => return slot_value_type(source, component, value.operand()?),
        Expr::Binary(value)
            if matches!(
                value.operator()?.kind(),
                K::And | K::Or | K::Lt | K::Le | K::Gt | K::Ge | K::EqEq | K::NotEq
            ) =>
        {
            "Bool"
        }
        Expr::Format(_) => "String",
        _ => return None,
    };
    Some(ty.to_owned())
}

fn slot_display_type(source: Source<'_>, component: &ast::Component, expr: Expr) -> Option<String> {
    if let Some(builtin) = slot_value_type(source, component, expr.clone()) {
        return Some(builtin);
    }
    let Expr::Name(value) = ungroup(expr)? else {
        return None;
    };
    let identifier = name(value.name()?);
    let ty = component
        .parameters()
        .into_iter()
        .flat_map(|params| params.parameters().collect::<Vec<_>>())
        .find(|param| param.name().map(name).as_ref() == Some(&identifier))
        .and_then(|param| param.type_expr())
        .or_else(|| {
            source
                .resolve(&identifier)
                .and_then(|(_, node)| ast::child::<ast::TypeExpr>(node))
        })?;
    let spelling = ty.syntax().text().trim();
    (!spelling.is_empty()).then(|| spelling.to_owned())
}

fn slot_from_decl(
    source: Source<'_>,
    component: &ast::Component,
    declaration: &SyntaxNode,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> Slot {
    let mut config = SlotConfig::default();
    let mut params = Vec::new();
    let mut display_types = Vec::new();
    let mut keys = BTreeSet::new();
    for arg in ast::child::<ast::SlotArgs>(declaration)
        .into_iter()
        .flat_map(|args| args.arguments().collect::<Vec<_>>())
    {
        let Some(parameter) = key(arg.key()).or_else(|| arg.parameter().map(name)) else {
            continue;
        };
        if !keys.insert(parameter.clone()) {
            source.error(
                diagnostics,
                "E410",
                arg.syntax(),
                format!("duplicate slot argument `{parameter}`"),
            );
        }
        match parameter.as_str() {
            "anchor" => config.anchor = arg.is_anchor(),
            "handle" => {
                config.handle = arg
                    .reference()
                    .and_then(|reference| reference.name())
                    .map(|token| token.text().to_owned())
            }
            "part" => config.part = key(arg.part()),
            "relay" => source.error(
                diagnostics,
                "E410",
                arg.syntax(),
                "relay is reserved for fill arguments",
            ),
            _ => {
                let expr = arg.expression();
                params.push((
                    parameter,
                    expr.clone()
                        .and_then(|expr| slot_value_type(source, component, expr)),
                ));
                display_types
                    .push(expr.and_then(|expr| slot_display_type(source, component, expr)));
            }
        }
    }
    let exact = config.anchor || config.handle.is_some() || config.part.is_some();
    let has_fallback = ast::child::<ast::Body>(declaration).is_some();
    let parts = config
        .part
        .iter()
        .map(|part| (declaration.range().start, BTreeSet::from([part.clone()])))
        .collect();
    Slot {
        name: slot_name(declaration),
        shadowed_by: vec![slot_ancestors(declaration)],
        config,
        params,
        display_types,
        exact,
        repeated: false,
        can_omit: has_fallback,
        has_fallback,
        parts,
        part_caps: CapRequest::default(),
        fallback: Cardinality::ZERO,
    }
}

fn delegated_call(slot: &ast::SlotDelegation) -> Option<(ast::FillSlot, ast::Node)> {
    let fill = ast::FillSlot::cast(slot.syntax().parent()?.clone())?;
    let body = fill.syntax().parent()?;
    let call = ast::Node::cast(body.parent()?.clone())?;
    Some((fill, call))
}

fn delegated_target<'a>(
    source: Source<'_>,
    components: &'a Components,
    slot: &ast::SlotDelegation,
) -> Option<(&'a Slot, ast::Node)> {
    let (fill, call) = delegated_call(slot)?;
    let target = components
        .get(&source.component(&call)?)?
        .slots
        .get(&key(fill.name()).unwrap_or_default())?;
    Some((target, call))
}

fn slot_from_delegation(
    source: Source<'_>,
    components: &Components,
    slot: &ast::SlotDelegation,
) -> Option<Slot> {
    let (target, call) = delegated_target(source, components, slot)?;
    let mut contract = target.clone();
    contract.name = slot_name(slot.syntax());
    contract.config.handle = None;
    contract.config.part = None;
    let aliases: BTreeMap<_, _> = call
        .body()
        .filter(|_| target.shadowed_by.iter().any(|branch| !branch.is_empty()))
        .into_iter()
        .flat_map(|body| body.syntax().children().collect::<Vec<_>>())
        .filter_map(ast::FillSlot::cast)
        .filter_map(|fill| {
            Some((
                key(fill.name()).unwrap_or_default(),
                slot_name(fill.delegation()?.syntax()),
            ))
        })
        .collect();
    let ancestors = slot_ancestors(slot.syntax());
    contract.shadowed_by = target
        .shadowed_by
        .iter()
        .map(|branch| {
            ancestors
                .iter()
                .cloned()
                .chain(branch.iter().filter_map(|name| aliases.get(name).cloned()))
                .collect()
        })
        .collect();
    if slot.body().is_some() {
        contract.can_omit = true;
        contract.has_fallback = true;
    }
    let parts: BTreeSet<_> = target.parts.values().flatten().cloned().collect();
    contract.parts.clear();
    if !parts.is_empty() {
        contract.parts.insert(slot.syntax().range().start, parts);
    }
    Some(contract)
}

fn merge_slots(
    source: Source<'_>,
    site: &SyntaxNode,
    slots: &mut Slots,
    other: Slots,
    exclusive: bool,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) {
    for (name, mut incoming) in other {
        if let Some(known) = slots.get_mut(&name) {
            let compatible =
                known.config == incoming.config
                    && known.exact == incoming.exact
                    && known.params.len() == incoming.params.len()
                    && known.params.iter().zip(&incoming.params).all(
                        |((left, lhs), (right, rhs))| {
                            left == right && (lhs.is_none() || rhs.is_none() || lhs == rhs)
                        },
                    );
            if !exclusive || !compatible {
                let label = slot_label(&name);
                let message = if exclusive {
                    format!("slot `{label}` has different contracts across branches")
                } else {
                    format!("slot `{label}` can occur at multiple sites in the same branch")
                };
                source.error(diagnostics, "E410", site, message);
            }
            for ((_, lhs), (_, rhs)) in known.params.iter_mut().zip(&mut incoming.params) {
                if lhs.is_none() {
                    *lhs = rhs.take();
                }
            }
            for (lhs, rhs) in known
                .display_types
                .iter_mut()
                .zip(&mut incoming.display_types)
            {
                if lhs.is_none() {
                    *lhs = rhs.take();
                }
            }
            // Retain per-branch ancestor slot sets so a fill is flagged as shadowed
            // whenever every branch of the inner slot is covered by a provided outer fill.
            for branch in incoming.shadowed_by {
                if !known.shadowed_by.contains(&branch) {
                    known.shadowed_by.push(branch);
                }
            }
            known.repeated |= incoming.repeated;
            known.exact |= incoming.exact;
            known.can_omit &= incoming.can_omit;
            known.has_fallback |= incoming.has_fallback;
            known.parts.append(&mut incoming.parts);
            known.part_caps.extend(&incoming.part_caps);
        } else {
            slots.insert(name, incoming);
        }
    }
}

pub(super) fn collect_slots(
    source: Source<'_>,
    components: &Components,
    component: &ast::Component,
    node: &SyntaxNode,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) -> Slots {
    let mut slots = Slots::new();
    let alternatives = matches!(node.kind(), K::IfNode | K::MatchNode);
    if let Some(slot) = ast::Slot::cast(node.clone()) {
        slots.insert(
            key(slot.key()).unwrap_or_default(),
            slot_from_decl(source, component, node, diagnostics),
        );
    } else if let Some(delegation) = ast::SlotDelegation::cast(node.clone()) {
        if let Some(mut slot) = slot_from_delegation(source, components, &delegation) {
            if delegation.arguments().is_some() {
                let explicit = slot_from_decl(source, component, node, diagnostics);
                slot.params = explicit.params;
                slot.display_types = explicit.display_types;
                slot.config.anchor |= explicit.config.anchor;
                slot.config.handle = explicit.config.handle;
                slot.config.part = explicit.config.part;
                slot.exact |= explicit.exact;
                for (site, parts) in explicit.parts {
                    slot.parts.entry(site).or_default().extend(parts);
                }
            }
            slots.insert(slot.name.clone(), slot);
        } else if let Some((_, call)) = delegated_call(&delegation)
            && source.component(&call).is_none()
        {
            source.error(
                diagnostics,
                "E410",
                node,
                "slot delegation requires a child component call",
            );
        }
    }
    let children: Vec<_> = if alternatives {
        branches(node).flatten().collect()
    } else {
        node.children()
            .filter(|child| {
                flow_item(child)
                    || matches!(
                        child.kind(),
                        K::Body | K::NodeBody | K::FillSlot | K::SlotDelegation
                    )
            })
            .collect()
    };
    for child in children {
        let other = collect_slots(source, components, component, &child, diagnostics);
        merge_slots(source, &child, &mut slots, other, alternatives, diagnostics);
    }
    if node.kind() == K::ForNode {
        for slot in slots.values_mut() {
            slot.repeated = true;
        }
    }
    slots
}

fn emit_slot_e410(
    source: Source<'_>,
    diagnostics: &mut Vec<CompilerDiagnostic>,
    slot_refs: &mut Vec<SlotE410Ref>,
    owner_site: Site,
    slot: &Slot,
    node: &SyntaxNode,
    message: String,
) {
    let before = diagnostics.len();
    source.error(diagnostics, "E410", node, message);
    if diagnostics.len() > before {
        slot_refs.push(SlotE410Ref {
            diagnostic_index: before,
            component: owner_site,
            slot_name: slot.name.clone(),
            fallback_signature: slot.signature(),
        });
    }
}

fn named_binder_hint(
    fill: &ast::FillSlot,
    slot: &Slot,
    relay: bool,
    count: usize,
    named: &BTreeSet<String>,
) -> String {
    if relay || slot.params.is_empty() {
        return String::new();
    }
    let param_names: Vec<&str> = slot.params.iter().map(|(name, _)| name.as_str()).collect();
    let args: Vec<_> = fill.arguments().filter(|arg| !arg.is_relay()).collect();
    let concrete = if count > 0 && count <= param_names.len() && args.len() == count {
        if let [sole] = param_names.as_slice() {
            args.first()
                .and_then(ast::FillArg::binder)
                .map(|binder| vec![format!("{sole}: {}", binder.syntax().text().trim())])
        } else if named.is_empty() {
            let mut matched = BTreeSet::new();
            let mut bindings = Vec::with_capacity(count);
            let mut all_matched = true;
            for arg in &args {
                let Some(binder) = arg.binder() else {
                    all_matched = false;
                    break;
                };
                let text = binder.syntax().text().trim();
                if let Some(&param) = param_names.iter().find(|&&param| param == text)
                    && matched.insert(param)
                {
                    bindings.push(format!("{param}: {param}"));
                } else {
                    all_matched = false;
                    break;
                }
            }
            all_matched.then_some(bindings)
        } else {
            let mut valid_keys = BTreeSet::new();
            let mut unknown_count = 0usize;
            let mut duplicate_key = false;
            let mut parsed = Vec::with_capacity(args.len());
            for arg in &args {
                let (Some(binder), Some(field)) = (arg.binder(), key(arg.key())) else {
                    parsed.clear();
                    break;
                };
                let binder_text = binder.syntax().text().trim().to_owned();
                if param_names.contains(&field.as_str()) {
                    if !valid_keys.insert(field.clone()) {
                        duplicate_key = true;
                        break;
                    }
                    parsed.push((Some(field), binder_text));
                } else {
                    unknown_count += 1;
                    parsed.push((None, binder_text));
                }
            }
            let remaining: Vec<&str> = param_names
                .iter()
                .copied()
                .filter(|name| !valid_keys.contains(*name))
                .collect();
            if !duplicate_key
                && parsed.len() == args.len()
                && unknown_count == 1
                && let [sole] = remaining.as_slice()
            {
                Some(
                    parsed
                        .into_iter()
                        .map(|(field, binder)| {
                            format!("{}: {binder}", field.as_deref().unwrap_or(sole))
                        })
                        .collect(),
                )
            } else {
                None
            }
        }
    } else {
        None
    };
    if let Some(bindings) = concrete {
        format!(". Try named binders: ({})", bindings.join(", "))
    } else if let Some(first) = param_names.first() {
        format!(
            ". Available fields: {}; use named binders such as ({first}: local)",
            param_names.join(", ")
        )
    } else {
        String::new()
    }
}

fn validate_fill_params(
    source: Source<'_>,
    callee_site: Site,
    fill: &ast::FillSlot,
    slot: &Slot,
    diagnostics: &mut Vec<CompilerDiagnostic>,
    slot_refs: &mut Vec<SlotE410Ref>,
) -> bool {
    let has_parens = fill
        .syntax()
        .children_with_tokens()
        .any(|item| item.kind() == K::LParen);
    let mut named = BTreeSet::new();
    let mut count = 0;
    let mut relay = false;
    let mut valid = true;
    for arg in fill.arguments() {
        if arg.is_relay() {
            valid &= !relay;
            relay = true;
        } else {
            count += 1;
            if let Some(name) = key(arg.key()) {
                valid &= slot.params.iter().any(|(param, _)| *param == name);
                named.insert(name);
            }
        }
    }
    let exact = relay || (count > 0 && named.is_empty());
    if !valid || (has_parens && count == 0 && !relay) || (exact && count != slot.params.len()) {
        let hint = named_binder_hint(fill, slot, relay, count, &named);
        let message = format!(
            "fill binders do not match the slot parameters of {}{hint}",
            slot.signature()
        );
        emit_slot_e410(
            source,
            diagnostics,
            slot_refs,
            callee_site,
            slot,
            fill.syntax(),
            message,
        );
        return false;
    }
    // One positional binder also requires exact arity when a field is added.
    count > 0 && named.is_empty()
}

pub(in crate::typecheck) fn parent_nodes(
    node: &SyntaxNode,
) -> impl Iterator<Item = ast::Node> + '_ {
    std::iter::successors(node.parent(), |parent| parent.parent())
        .filter_map(|parent| ast::Node::cast(parent.clone()))
}

pub(super) fn check_slot_root(
    flow: &Flow<'_, '_>,
    owner_site: Site,
    slot: &Slot,
    owner: &SyntaxNode,
    nodes: &[SyntaxNode],
    diagnostics: &mut Vec<CompilerDiagnostic>,
    slot_refs: &mut Vec<SlotE410Ref>,
) {
    let count = flow.items(nodes.iter().cloned());
    if slot.exact && count != Cardinality::ONE {
        emit_slot_e410(
            flow.source,
            diagnostics,
            slot_refs,
            owner_site,
            slot,
            owner,
            format!(
                "this slot requires exactly one flow root for {}",
                slot.signature()
            ),
        );
    }
    if !slot.parts.is_empty() {
        for child in nodes {
            for root in flow_roots(child) {
                if let Some(callee) = flow
                    .source
                    .component(&root)
                    .and_then(|site| flow.components.get(&site))
                {
                    root_style(flow.source, &root, callee, &slot.part_caps, diagnostics);
                }
            }
        }
    }
}

pub(super) fn flow_roots(node: &SyntaxNode) -> Vec<ast::Node> {
    let mut pending = vec![node.clone()];
    let mut output = Vec::new();
    while let Some(item) = pending.pop() {
        match item.kind() {
            K::Node => {
                if let Some(node) = ast::Node::cast(item)
                    && !has_directive(&node, BuiltinDirective::Portal)
                {
                    if actual(&node, "display")
                        .and_then(|value| dot(&value))
                        .as_deref()
                        == Some("contents")
                    {
                        pending.extend(
                            node.body()
                                .into_iter()
                                .flat_map(|body| body.syntax().children().collect::<Vec<_>>()),
                        );
                    } else {
                        output.push(node);
                    }
                }
            }
            K::IfNode | K::MatchNode => pending.extend(branches(&item).flatten()),
            K::ComponentBody | K::Body | K::NodeBody => pending.extend(item.children()),
            _ => {}
        }
    }
    output
}

pub(super) fn check_fills(
    flow: &Flow<'_, '_>,
    node: &ast::Node,
    callee_site: Site,
    callee: &Component,
    diagnostics: &mut Vec<CompilerDiagnostic>,
    slot_refs: &mut Vec<SlotE410Ref>,
) {
    let mut supplied = BTreeSet::new();
    let fills = fills(node);
    let targets: BTreeSet<_> = fills
        .iter()
        .filter(|fill| {
            (!fill.relay() && (fill.explicit.is_some() || !fill.nodes.is_empty()))
                || fill.delegation().is_some_and(|slot| slot.body().is_some())
        })
        .map(|fill| fill.name.as_str())
        .collect();
    for fill in &fills {
        let report = fill
            .explicit
            .as_ref()
            .map_or_else(|| node.syntax(), AstNode::syntax);
        let Some(slot) = callee.slots.get(&fill.name) else {
            let code = if fill.explicit.is_none() && !fill.nodes.is_empty() {
                "E_NO_DEFAULT_SLOT"
            } else {
                "E410"
            };
            if fill.explicit.is_some() || !fill.nodes.is_empty() {
                flow.source.error(
                    diagnostics,
                    code,
                    report,
                    format!("component has no slot `{}`", slot_label(&fill.name)),
                );
            }
            continue;
        };
        let duplicate = !supplied.insert(fill.name.clone());
        let shadow_outers: Option<BTreeSet<&str>> = (!slot.shadowed_by.is_empty())
            .then(|| {
                slot.shadowed_by
                    .iter()
                    .map(|ancestors| {
                        ancestors
                            .iter()
                            .find(|outer| targets.contains(outer.as_str()))
                            .map(String::as_str)
                    })
                    .collect::<Option<BTreeSet<_>>>()
            })
            .flatten();
        let shadow_message = if let Some(outers) = shadow_outers {
            let labels: Vec<_> = outers
                .into_iter()
                .map(|outer| format!("`{}`", slot_label(outer)))
                .collect();
            Some(if labels.len() == 1 {
                format!(
                    "fill for slot `{}` is shadowed by the fill for {}",
                    slot_label(&fill.name),
                    labels[0]
                )
            } else {
                format!(
                    "fill for slot `{}` is shadowed by the fills for {}",
                    slot_label(&fill.name),
                    labels.join(", ")
                )
            })
        } else if duplicate {
            Some(format!(
                "fill for slot `{}` is shadowed by the fill for `{}`",
                slot_label(&fill.name),
                slot_label(&fill.name)
            ))
        } else {
            None
        };
        if let Some(message) = shadow_message {
            let caller = &flow.source.program.modules[flow.source.module];
            let (start, end) = fill
                .explicit
                .is_none()
                .then(|| fill.span())
                .flatten()
                .unwrap_or((report.range().start, report.range().end));
            diagnostics.extend(CompilerDiagnostic::from_lint(
                &flow.source.program.packages[caller.package].manifest.lints,
                "shadowed_slot_fill",
                &caller.path,
                Some((start, end)),
                message,
            ));
        }
        if duplicate {
            emit_slot_e410(
                flow.source,
                diagnostics,
                slot_refs,
                callee_site,
                slot,
                report,
                format!(
                    "slot `{}` is filled more than once ({})",
                    slot_label(&fill.name),
                    slot.signature()
                ),
            );
        }
        if let Some(explicit) = &fill.explicit
            && validate_fill_params(
                flow.source,
                callee_site,
                explicit,
                slot,
                diagnostics,
                slot_refs,
            )
            && let Some((destination, _)) = flow.source.component(node)
            && let (Some(caller), Some(destination)) = (
                flow.source.program.modules.get(flow.source.module),
                flow.source.program.modules.get(destination),
            )
            && caller.package != destination.package
            && let Some(package) = flow.source.program.packages.get(caller.package)
        {
            let range = report.range();
            diagnostics.extend(crate::CompilerDiagnostic::from_lint(
                &package.manifest.lints,
                "positional_slot_fill_cross_package",
                &caller.path,
                Some((range.start, range.end)),
                format!(
                    "use named binders such as `{}: local` to keep this fill compatible with changes to slot `{}`",
                    slot.params.first().map_or("field", |(name, _)| name),
                    slot_label(&fill.name),
                ),
            ));
        }
        check_slot_root(
            flow,
            callee_site,
            slot,
            report,
            &fill.nodes,
            diagnostics,
            slot_refs,
        );
    }
    for (name, slot) in &callee.slots {
        if slot.required() && !supplied.contains(name) {
            emit_slot_e410(
                flow.source,
                diagnostics,
                slot_refs,
                callee_site,
                slot,
                node.syntax(),
                format!(
                    "slot `{}` requires a fill ({})",
                    slot_label(name),
                    slot.signature()
                ),
            );
        }
    }
}

pub(super) fn root_style(
    source: Source<'_>,
    node: &ast::Node,
    callee: &Component,
    caps: &CapRequest,
    diagnostics: &mut Vec<CompilerDiagnostic>,
) {
    if let Some(grant) = callee
        .root_caps
        .filter(|_| callee.roots == Cardinality::ONE)
    {
        subset(
            source,
            diagnostics,
            node.syntax(),
            caps,
            grant,
            "",
            Some(GrantOrigin::Callee(callee)),
        );
    } else {
        source.error(
            diagnostics,
            "E412",
            node.syntax(),
            "caller root styling requires a single root and an explicit ...root: Props grant",
        );
    }
}

pub(super) fn repeated_fills(
    source: Source<'_>,
    components: &Components,
    component: &ast::Component,
    slots: &mut Slots,
) -> Vec<(u32, u32)> {
    let mut scopes = Vec::new();
    for item in component.syntax().descendants() {
        if item.kind() == K::ForNode {
            if let Some(body) = ast::ForNode::cast(item).and_then(|loop_node| loop_node.body()) {
                let range = body.syntax().range();
                scopes.push((range.start, range.end));
            }
        } else if let Some(node) = ast::Node::cast(item)
            && let Some(callee) = source
                .component(&node)
                .and_then(|site| components.get(&site))
        {
            for fill in fills(&node) {
                let Some(destination) = callee.slots.get(&fill.name) else {
                    continue;
                };
                if destination.repeated
                    && let Some(span) = fill.span()
                {
                    scopes.push(span);
                }
                let legacy_relay = fill.relay() && fill.delegation().is_none();
                if legacy_relay || destination.repeated {
                    for upstream in
                        fill.nodes
                            .iter()
                            .flat_map(SyntaxNode::descendants)
                            .filter(|node| {
                                node.kind() == K::Slot
                                    || destination.repeated && node.kind() == K::SlotDelegation
                            })
                    {
                        if let Some(slot) = slots.get_mut(&slot_name(&upstream)) {
                            slot.repeated |= destination.repeated;
                            if legacy_relay && upstream.kind() == K::Slot {
                                slot.exact |= destination.exact;
                                slot.config.anchor |= destination.config.anchor;
                                slot.part_caps.extend(&destination.part_caps);
                                if !destination.parts.is_empty() {
                                    slot.parts
                                        .entry(upstream.range().start)
                                        .or_default()
                                        .extend(destination.parts.values().flatten().cloned());
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    scopes
}
