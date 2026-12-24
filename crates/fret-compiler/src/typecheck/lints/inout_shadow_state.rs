use std::collections::{BTreeMap, BTreeSet};

use fret_syntax::{SyntaxElement, SyntaxNode, SyntaxToken};

use super::{AstNode, Expr, K, Lints, ast, ungroup};

const RULE: &str = "W_REDUNDANT_INOUT_SHADOW_STATE";

#[derive(Default)]
struct FallbackUses {
    has_value_select: bool,
    has_mirror_write: bool,
    state: BTreeSet<u32>,
    channel: BTreeSet<u32>,
}

impl Lints<'_, '_> {
    pub(super) fn redundant_inout_shadow_state(&mut self, component: &ast::Component) {
        if !self.enabled(RULE) {
            return;
        }
        let Some(params) = component.parameters() else {
            return;
        };
        let channels: Vec<_> = params
            .parameters()
            .filter(|param| {
                param.mode() == ast::ParamMode::Inout && param.default_value().is_some()
            })
            .collect();
        if channels.is_empty() {
            return;
        }
        let states: BTreeMap<_, _> = component
            .items()
            .filter_map(|item| ast::State::cast(item.syntax().clone()))
            .filter_map(|state| Some((simple_name(state.name()?)?.text().to_owned(), state)))
            .collect();
        let Some(body) = component.body().filter(|_| !states.is_empty()) else {
            return;
        };

        // Account for every use, including references in other declarations and
        // bindings nested inside the component.
        let nodes: Vec<_> = component.syntax().descendants().collect();
        let mut binders = BTreeMap::<_, usize>::new();
        for node in &nodes {
            let binder = ast::LocalBind::cast(node.clone()).and_then(|b| b.identifier());
            let consume = ast::Consume::cast(node.clone())
                .and_then(|consume| consume.local_name())
                .and_then(simple_name);
            if let Some(binding) = binder.or(consume) {
                *binders.entry(binding.text().to_owned()).or_default() += 1;
            }
        }

        for channel in channels {
            let (Some(name), Some(ty), Some(default)) = (
                channel.name().and_then(simple_name),
                channel.type_expr(),
                channel.default_value(),
            ) else {
                continue;
            };
            let channel = name.text();
            if binders.contains_key(channel) {
                continue;
            }
            let aliases = presence_aliases(&body, channel, &binders);
            let mut candidates = BTreeMap::<_, FallbackUses>::new();
            for node in &nodes {
                if let Some((provided, fallback)) = fallback_read(node, channel, &aliases)
                    && states.contains_key(fallback.text())
                {
                    let uses = candidates.entry(fallback.text().to_owned()).or_default();
                    uses.has_value_select |= node.kind() == K::TernaryExpr;
                    uses.state.insert(fallback.range().start);
                    uses.channel.insert(provided.range().start);
                }
                if let Some(set) = ast::SetOp::cast(node.clone())
                    && let Some(target) = set.target().and_then(whole_place)
                    && states.contains_key(target.text())
                    && followed_by_mirror_write(&set, channel)
                {
                    let uses = candidates.entry(target.text().to_owned()).or_default();
                    uses.has_mirror_write = true;
                    uses.state.insert(target.range().start);
                }
            }
            if candidates.len() != 1 {
                continue;
            }
            let Some((local, mut uses)) = candidates.into_iter().next() else {
                continue;
            };
            let Some(state) = states.get(&local) else {
                continue;
            };
            let (Some(declaration), Some(state_ty), Some(init)) = (
                state.name().and_then(simple_name),
                state.type_expr(),
                state.initializer(),
            ) else {
                continue;
            };
            if !same_syntax(state_ty.syntax(), ty.syntax()) {
                continue;
            }
            if let Some(reference) = bare_name(init.clone()).filter(|name| name.text() == channel) {
                uses.channel.insert(reference.range().start);
            } else if !same_syntax(init.syntax(), default.syntax()) {
                continue;
            }
            uses.state.insert(declaration.range().start);
            // A forwarding fallback alone can be intentional. Require a value
            // selection by presence or a handler that duplicates a write.
            if !(uses.has_value_select || uses.has_mirror_write)
                || has_other_channel_read(&nodes, channel, &uses.channel)
            {
                continue;
            }
            allow_fallback_writes(&nodes, &local, channel, &aliases, &mut uses.state);
            if nodes
                .iter()
                .flat_map(SyntaxNode::children_with_tokens)
                .filter_map(identifier)
                .filter(|token| token.text() == local)
                .all(|token| uses.state.contains(&token.range().start))
            {
                self.emit(
                    RULE,
                    state.syntax(),
                    format!(
                        "state '{local}' duplicates the fallback of defaulted inout '{channel}'. Remove the state and read, forward, or write the inout directly",
                    ),
                );
            }
        }
    }
}

fn simple_name(name: ast::Name) -> Option<SyntaxToken> {
    let mut segments = name.segments();
    let token = segments.next()?;
    segments.next().is_none().then_some(token)
}

fn bare_name(value: Expr) -> Option<SyntaxToken> {
    let Expr::Name(value) = ungroup(value)? else {
        return None;
    };
    simple_name(value.name()?)
}

fn is_name(value: Expr, expected: &str) -> bool {
    bare_name(value).is_some_and(|name| name.text() == expected)
}

fn whole_place(place: ast::Writable) -> Option<SyntaxToken> {
    if place.projections().next().is_some() {
        return None;
    }
    simple_name(place.root()?)
}

fn identifier(element: SyntaxElement) -> Option<SyntaxToken> {
    match element {
        SyntaxElement::Token(token) if token.kind() == K::Ident => Some(token),
        _ => None,
    }
}

fn same_syntax(left: &SyntaxNode, right: &SyntaxNode) -> bool {
    fn tokens(node: &SyntaxNode) -> Vec<SyntaxToken> {
        let mut tokens: Vec<_> = node
            .descendants()
            .flat_map(|node| node.children_with_tokens().collect::<Vec<_>>())
            .filter_map(|element| match element {
                SyntaxElement::Token(token) if !token.kind().is_trivia() => Some(token),
                _ => None,
            })
            .collect();
        tokens.sort_unstable_by_key(|token| token.range().start);
        tokens
    }
    let (left, right) = (tokens(left), tokens(right));
    left.iter()
        .map(|token| (token.kind(), token.text()))
        .eq(right.iter().map(|token| (token.kind(), token.text())))
}

fn presence_aliases(
    body: &ast::ComponentBody,
    channel: &str,
    binders: &BTreeMap<String, usize>,
) -> BTreeSet<String> {
    let direct = BTreeSet::new();
    body.items()
        .filter_map(|item| ast::Let::cast(item.syntax().clone()))
        .filter_map(|binding| {
            let binder = binding.pattern()?.binder()?.identifier()?;
            let value = binding.expression()?;
            (binders.get(binder.text()) == Some(&1)
                && presence(value, channel, &direct) == Some(true))
            .then(|| binder.text().to_owned())
        })
        .collect()
}

fn presence(value: Expr, channel: &str, aliases: &BTreeSet<String>) -> Option<bool> {
    match ungroup(value)? {
        Expr::Call(call) if simple_name(call.name()?)?.text() == "is_provided" => {
            let mut args = call.arguments();
            (is_name(args.next()?.value()?, channel) && args.next().is_none()).then_some(true)
        }
        Expr::Name(value) if aliases.contains(simple_name(value.name()?)?.text()) => Some(true),
        Expr::Prefix(prefix) if prefix.operator()?.kind() == K::Bang => {
            Some(!presence(prefix.operand()?, channel, aliases)?)
        }
        _ => None,
    }
}

fn fallback_read(
    node: &SyntaxNode,
    channel: &str,
    aliases: &BTreeSet<String>,
) -> Option<(SyntaxToken, SyntaxToken)> {
    if let Some(ternary) = ast::TernaryExpr::cast(node.clone()) {
        let mut operands = ternary.operands();
        let test = presence(operands.next()?, channel, aliases)?;
        let yes = operands.next()?;
        let no = operands.next()?;
        let (provided, omitted) = if test { (yes, no) } else { (no, yes) };
        return fallback_names(provided, omitted, channel);
    }
    let binding = ast::Binding::cast(node.clone())?;
    if binding.mode()? != ast::BindingMode::Forward {
        return None;
    }
    let Expr::Binary(choice) = ungroup(binding.expression()?)? else {
        return None;
    };
    let mut operands = choice.operands();
    if choice.operator()?.kind() == K::Coalesce {
        fallback_names(operands.next()?, operands.next()?, channel)
    } else {
        None
    }
}

fn fallback_names(
    provided: Expr,
    omitted: Expr,
    channel: &str,
) -> Option<(SyntaxToken, SyntaxToken)> {
    let provided = bare_name(provided).filter(|name| name.text() == channel)?;
    Some((provided, bare_name(omitted)?))
}

fn has_other_channel_read(nodes: &[SyntaxNode], channel: &str, allowed: &BTreeSet<u32>) -> bool {
    nodes
        .iter()
        .filter_map(|node| ast::NameExpr::cast(node.clone()))
        .any(|reference| {
            let Some(token) = reference.name().and_then(simple_name) else {
                return false;
            };
            if token.text() != channel || allowed.contains(&token.range().start) {
                return false;
            }
            !reference
                .syntax()
                .ancestors()
                .skip(1)
                .find(|node| !matches!(node.kind(), K::ParenExpr | K::Arg))
                .and_then(ast::CallExpr::cast)
                .and_then(|call| call.name())
                .and_then(simple_name)
                .is_some_and(|callee| callee.text() == "is_provided")
        })
}

fn only_when_omitted(node: &SyntaxNode, channel: &str, aliases: &BTreeSet<String>) -> bool {
    node.ancestors().any(|ancestor| {
        let expected = match ancestor.kind() {
            K::Handler => false,
            K::ElseHandler => true,
            _ => return false,
        };
        ancestor
            .parent()
            .cloned()
            .and_then(ast::IfHandler::cast)
            .and_then(|branch| branch.condition())
            .and_then(|condition| condition.expression())
            .and_then(|value| presence(value, channel, aliases))
            == Some(expected)
    })
}

fn allow_fallback_writes(
    nodes: &[SyntaxNode],
    local: &str,
    channel: &str,
    aliases: &BTreeSet<String>,
    allowed: &mut BTreeSet<u32>,
) {
    for set in nodes
        .iter()
        .filter_map(|node| ast::SetOp::cast(node.clone()))
    {
        if let Some(target) = set.target().and_then(whole_place)
            && target.text() == local
            && only_when_omitted(set.syntax(), channel, aliases)
        {
            allowed.insert(target.range().start);
            if let Some(value) = set.value() {
                allowed.extend(
                    value
                        .syntax()
                        .descendants()
                        .filter_map(ast::NameExpr::cast)
                        .filter_map(|reference| reference.name().and_then(simple_name))
                        .filter(|reference| reference.text() == local)
                        .map(|reference| reference.range().start),
                );
            }
        }
    }
}

fn followed_by_mirror_write(set: &ast::SetOp, channel: &str) -> bool {
    let Some(handler) = set
        .syntax()
        .parent()
        .filter(|node| node.kind() == K::Handler)
    else {
        return false;
    };
    let Some(emit) = handler
        .children()
        .skip_while(|node| node.range() != set.syntax().range())
        .nth(1)
        .and_then(ast::EmitOp::cast)
    else {
        return false;
    };
    let Some(targets) = emit.channel_target() else {
        return false;
    };
    let mut targets = targets.places();
    targets
        .next()
        .and_then(whole_place)
        .is_some_and(|name| name.text() == channel)
        && targets.next().is_none()
        && set
            .value()
            .zip(emit.write_value())
            .is_some_and(|(local, value)| same_syntax(local.syntax(), value.syntax()))
}
