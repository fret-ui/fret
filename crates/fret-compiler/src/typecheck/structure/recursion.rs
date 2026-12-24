use super::*;
use fret_syntax::SyntaxKind as K;

pub(in crate::typecheck) const MAX_CLONES: usize = 32;

#[derive(Debug)]
struct Bound {
    limit: u8,
    binder: Option<String>,
}

#[derive(Debug, Default)]
pub(in crate::typecheck) struct Recursion {
    bounds: BTreeMap<Site, Bound>,
    group_of: BTreeMap<Site, Site>,
    groups: BTreeMap<Site, Vec<Site>>,
    templates: BTreeMap<(Site, u8), (ast::Component, usize)>,
}

impl Recursion {
    pub(super) fn analyze(
        program: &LinkedProgram,
        definitions: &BTreeMap<Site, ast::Component>,
        graph: &mut BTreeMap<Site, BTreeSet<Site>>,
        diagnostics: &mut Vec<CompilerDiagnostic>,
    ) -> Self {
        let mut recursion = Self::default();
        for (&site, component) in definitions {
            let mut attributes = component.max_depths();
            let Some(attribute) = attributes.next() else {
                continue;
            };
            if let Some(duplicate) = attributes.next() {
                source_at(program, site).error(
                    diagnostics,
                    "E205",
                    duplicate.syntax(),
                    "a component may declare @max_depth only once",
                );
            }
            if let Some(limit) = attribute.limit().filter(|limit| (1..=8).contains(limit)) {
                recursion.bounds.insert(
                    site,
                    Bound {
                        limit,
                        binder: attribute.remaining().map(name),
                    },
                );
            }
        }

        if recursion.bounds.is_empty() {
            return recursion;
        }
        for group in strongly_connected(graph) {
            let Some(&first) = group.first() else {
                continue;
            };
            let cyclic = group.len() > 1 || graph[&first].contains(&first);
            if !cyclic || !group.iter().all(|site| recursion.bounds.contains_key(site)) {
                continue;
            }
            let external = group
                .iter()
                .flat_map(|site| graph[site].iter().copied())
                .filter(|site| !group.contains(site))
                .collect::<BTreeSet<_>>();
            for &site in &group {
                recursion.group_of.insert(site, first);
                graph.insert(site, external.clone());
            }
            recursion.groups.insert(first, group);
        }

        let bounded = recursion.bounds.keys().copied().collect::<Vec<_>>();
        for site in bounded {
            recursion.specialize(program, definitions, diagnostics, site, 0);
        }
        recursion
    }

    fn specialize(
        &mut self,
        program: &LinkedProgram,
        definitions: &BTreeMap<Site, ast::Component>,
        diagnostics: &mut Vec<CompilerDiagnostic>,
        site: Site,
        depth: u8,
    ) -> usize {
        if let Some((_, cost)) = self.templates.get(&(site, depth)) {
            return *cost;
        }
        let bound = &self.bounds[&site];
        let component = &definitions[&site];
        let remaining = bound.limit - depth - 1;
        let projected = prune(component, bound.binder.as_deref(), remaining);
        let source = source_at(program, site);
        let mut cost = 1usize;
        for node in projected.syntax().descendants().filter_map(ast::Node::cast) {
            let Some(callee) = source.component(&node) else {
                continue;
            };
            if !self.same_group(site, callee) {
                continue;
            }
            if remaining == 0 || depth + 1 >= self.bounds[&callee].limit {
                source.error(
                    diagnostics,
                    "E216",
                    node.syntax(),
                    format!("recursive component call survives @max_depth specialization at depth #{depth}; guard it with the remaining depth"),
                );
                continue;
            }
            cost = (cost + self.specialize(program, definitions, diagnostics, callee, depth + 1))
                .min(MAX_CLONES + 1);
        }
        if depth == 0 && cost > MAX_CLONES {
            source.error(
                diagnostics,
                "E216",
                component.syntax(),
                format!("recursive component expansion exceeds the {MAX_CLONES}-template limit"),
            );
        }
        self.templates.insert((site, depth), (projected, cost));
        cost
    }

    pub(super) fn group(&self, site: Site) -> Option<&[Site]> {
        self.groups
            .get(self.group_of.get(&site)?)
            .map(Vec::as_slice)
    }

    pub(super) fn level_count(&self, group: &[Site]) -> u8 {
        group
            .iter()
            .filter_map(|site| self.bounds.get(site))
            .map(|bound| bound.limit)
            .max()
            .unwrap_or(1)
    }

    pub(in crate::typecheck) fn template(&self, site: Site, depth: u8) -> Option<&ast::Component> {
        self.templates
            .get(&(site, depth))
            .map(|(component, _)| component)
    }

    pub(in crate::typecheck) fn group_id(&self, site: Site) -> Option<Site> {
        self.group_of.get(&site).copied()
    }

    pub(in crate::typecheck) fn same_group(&self, caller: Site, callee: Site) -> bool {
        self.group_id(caller)
            .is_some_and(|group| Some(group) == self.group_id(callee))
    }

    pub(in crate::typecheck) fn can_call(&self, caller: Site, callee: Site, depth: u8) -> bool {
        depth + 1 < self.bounds[&caller].limit && depth + 1 < self.bounds[&callee].limit
    }

    pub(in crate::typecheck) fn remaining(&self, site: Site, depth: u8) -> Option<(&str, u8)> {
        let bound = self.bounds.get(&site)?;
        Some((bound.binder.as_deref()?, bound.limit - depth - 1))
    }
}

fn strongly_connected(graph: &BTreeMap<Site, BTreeSet<Site>>) -> Vec<Vec<Site>> {
    let mut reversed = BTreeMap::<Site, Vec<Site>>::new();
    for (&site, edges) in graph {
        reversed.entry(site).or_default();
        for &callee in edges {
            reversed.entry(callee).or_default().push(site);
        }
    }
    let mut order = Vec::new();
    let mut seen = BTreeSet::new();
    for &site in graph.keys() {
        let mut pending = vec![(site, false)];
        while let Some((site, exiting)) = pending.pop() {
            if exiting {
                order.push(site);
            } else if seen.insert(site) {
                pending.push((site, true));
                pending.extend(
                    graph
                        .get(&site)
                        .into_iter()
                        .flatten()
                        .map(|&callee| (callee, false)),
                );
            }
        }
    }
    seen.clear();
    let mut groups = Vec::new();
    for site in order.into_iter().rev() {
        if seen.contains(&site) {
            continue;
        }
        let mut group = Vec::new();
        let mut pending = vec![site];
        while let Some(site) = pending.pop() {
            if seen.insert(site) {
                group.push(site);
                pending.extend(reversed[&site].iter().copied());
            }
        }
        groups.push(group);
    }
    groups
}

fn prune(component: &ast::Component, binder: Option<&str>, remaining: u8) -> ast::Component {
    let root = component.syntax();
    let mut omitted = BTreeSet::new();
    for test in root.descendants().filter_map(ast::IfNode::cast) {
        let Some(condition) = test.condition().and_then(|cond| cond.expression()) else {
            continue;
        };
        let binder = binder.filter(|binder| !shadowed(test.syntax(), binder));
        match evaluate(condition, binder, i64::from(remaining)) {
            Some(Constant::Bool(true)) => {
                omitted.extend(test.else_branch().map(|branch| node_key(branch.syntax())));
            }
            Some(Constant::Bool(false)) => {
                if let Some(body) = test.then_body() {
                    omitted.extend(body.syntax().children().map(|child| node_key(&child)));
                }
            }
            _ => {}
        }
    }
    if omitted.is_empty() {
        return component.clone();
    }
    ast::Component::cast(root.without_subtrees(|child| omitted.contains(&node_key(child))))
        .unwrap_or_else(|| component.clone())
}

fn shadowed(node: &SyntaxNode, binder: &str) -> bool {
    node.ancestors()
        .take_while(|node| node.kind() != K::Component)
        .any(|child| {
            child.parent().is_some_and(|parent| {
                parent
                    .children()
                    .take_while(|prior| node_key(prior) != node_key(&child))
                    .any(|prior| match prior.kind() {
                        K::Let | K::LetPattern | K::Pattern | K::FillArg | K::IfCond
                            if prior.kind() != K::IfCond || child.kind() == K::Body =>
                        {
                            prior
                                .descendants()
                                .filter_map(ast::LocalBind::cast)
                                .any(|local| {
                                    local.identifier().is_some_and(|name| name.text() == binder)
                                })
                        }
                        K::State | K::Computed | K::Out | K::Consume => {
                            ast::child::<ast::Name>(&prior)
                                .is_some_and(|value| name(value) == binder)
                        }
                        _ => false,
                    })
            })
        })
}

fn node_key(node: &SyntaxNode) -> (u32, u32, u16) {
    let range = node.range();
    (range.start, range.end, node.kind() as u16)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Constant {
    Bool(bool),
    Int(i64),
}

fn evaluate(expr: Expr, binder: Option<&str>, remaining: i64) -> Option<Constant> {
    use Constant::{Bool, Int};
    Some(match expr {
        Expr::Name(value)
            if binder
                .is_some_and(|binder| value.name().is_some_and(|value| name(value) == binder)) =>
        {
            Int(remaining)
        }
        Expr::Literal(value) => match value.value()?.text() {
            "true" => Bool(true),
            "false" => Bool(false),
            value => Int(value.replace('_', "").parse().ok()?),
        },
        Expr::Group(group) => return evaluate(group.expression()?, binder, remaining),
        Expr::Prefix(prefix) => match (
            prefix.operator()?.kind(),
            evaluate(prefix.operand()?, binder, remaining)?,
        ) {
            (K::Bang, Bool(value)) => Bool(!value),
            (K::Minus, Int(value)) => Int(value.checked_neg()?),
            _ => return None,
        },
        Expr::Binary(binary) => {
            let mut operands = binary.operands();
            let op = binary.operator()?.kind();
            let left = evaluate(operands.next()?, binder, remaining)?;
            if matches!((op, left), (K::And, Bool(false)) | (K::Or, Bool(true))) {
                return Some(left);
            }
            match (op, left, evaluate(operands.next()?, binder, remaining)?) {
                (K::EqEq, left, right)
                    if std::mem::discriminant(&left) == std::mem::discriminant(&right) =>
                {
                    Bool(left == right)
                }
                (K::NotEq, left, right)
                    if std::mem::discriminant(&left) == std::mem::discriminant(&right) =>
                {
                    Bool(left != right)
                }
                (K::And, Bool(left), Bool(right)) => Bool(left && right),
                (K::Or, Bool(left), Bool(right)) => Bool(left || right),
                (K::Lt, Int(left), Int(right)) => Bool(left < right),
                (K::Le, Int(left), Int(right)) => Bool(left <= right),
                (K::Gt, Int(left), Int(right)) => Bool(left > right),
                (K::Ge, Int(left), Int(right)) => Bool(left >= right),
                (K::Plus, Int(left), Int(right)) => Int(left.checked_add(right)?),
                (K::Minus, Int(left), Int(right)) => Int(left.checked_sub(right)?),
                (K::Star, Int(left), Int(right)) => Int(left.checked_mul(right)?),
                (K::Percent, Int(left), Int(right)) => Int(left.checked_rem(right)?),
                _ => return None,
            }
        }
        _ => return None,
    })
}
