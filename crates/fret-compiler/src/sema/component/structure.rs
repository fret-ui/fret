//! Contract checks that depend on the effective flow of a call site.
use super::*;
use crate::hir::{Forward, Handle, wire_table::CONTROLLERS};
use crate::model::nodes::Controller;
use fret_loader::schema::CAP_LAYOUT;

pub(super) fn exclusive(a: &[BranchCondition], b: &[BranchCondition]) -> bool {
    use BranchCondition::*;
    a.iter().any(|x| {
        b.iter().any(|y| match (x, y) {
            (WhenTrue(l), WhenFalse(r)) | (WhenFalse(l), WhenTrue(r)) => l == r,
            (
                MatchArm {
                    input: l,
                    arm_index: i,
                },
                MatchArm {
                    input: r,
                    arm_index: j,
                },
            ) => l == r && i != j,
            _ => false,
        })
    })
}

pub(super) fn flattened(b: &BodyHir, block: Block) -> impl Iterator<Item = &HirStmt> {
    b.block(block)
        .unwrap_or_default()
        .iter()
        .flat_map(|s| match *s {
            HirStmt::Control(Control::ExportGroup(_), g) => b.block(g).unwrap_or_default(),
            _ => std::slice::from_ref(s),
        })
}
fn label(body: &BodyHir, block: Block) -> Option<&str> {
    body.block(block)?.iter().find_map(|s| match *s {
        HirStmt::Label(n) | HirStmt::Binder(n) => body.text(n),
        _ => None,
    })
}
fn handle(body: &BodyHir, e: ExprId) -> Option<&str> {
    if let HirExpr::HandleRef(n) = body.exprs().get(e)? {
        body.text(*n)
    } else {
        None
    }
}

impl HirFlow<'_> {
    pub(super) fn validate_calls(&self, owner: OwnerId, r: &mut HirResolver<'_>) {
        let b = self.body;
        let mut hosts = BTreeMap::new();
        let mut repeated = BTreeSet::new();
        let mut uses = Vec::new();
        let mut slot_handles = BTreeSet::new();
        for slot in b.slots().values() {
            for s in b.block(slot.contract).unwrap_or_default() {
                if let HirStmt::Control(Control::Payload(true), p) = *s {
                    for s in b.block(p).unwrap_or_default() {
                        if let HirStmt::Control(Control::Payload(false), a) = *s {
                            for s in b.block(a).unwrap_or_default() {
                                if let HirStmt::Expr(e) = *s
                                    && let Some(n) = handle(b, e)
                                {
                                    slot_handles.insert(n);
                                }
                            }
                        }
                    }
                }
            }
        }
        for (id, node) in b.nodes().iter() {
            let tag = nominal_name(b, node.tag).unwrap_or_default();
            let callee = self
                .scope
                .resolve(&tag)
                .and_then(|s| self.universe.component_contracts.get(&s.owner));
            let block = node_body_block(b, node);
            if tag == "frame"
                && block.is_some_and(|x| {
                    self.block(x).max > 1 && !matches!(b.block(x), Some([HirStmt::Slot(_)]))
                })
            {
                r.error_at(owner, id, "E301", "frame accepts at most one flow child");
            }
            let native_host = node_has_directive(b, node, BuiltinDirective::PortalHost);
            let own = node.handle.and_then(|e| handle(b, e));
            if let Some(n) = own {
                hosts.insert(
                    n,
                    native_host || callee.is_some_and(|c| !c.root_lacks_portal_host),
                );
            }
            let portal = node_has_directive(b, node, BuiltinDirective::Portal);
            if !portal && node_has_directive(b, node, BuiltinDirective::AnchorTo) {
                r.error_at(owner, id, "E310", "@anchor_to requires @portal");
            }
            for s in node_items(b, node) {
                if let HirStmt::Attach(a) = s
                    && let Some(att) = b.attachments().get(a)
                {
                    for arg in att.args.get(b.args()).unwrap_or_default() {
                        if let HirArg::Value(e) | HirArg::Named(_, e) = *arg
                            && let Some(n) = handle(b, e)
                        {
                            uses.push((e, n, own, att.kind));
                        }
                    }
                }
            }
            let mut seen = BTreeSet::new();
            for s in flattened(b, block.unwrap_or_default()) {
                let name = match *s {
                    HirStmt::Control(Control::Fill(_), f) => label(b, f).unwrap_or_default(),
                    HirStmt::Forward(fid)
                        if let Some(f) = b.forwards().get(fid)
                            && f.kind == ForwardKind::Slot =>
                    {
                        f.inner.and_then(|n| b.text(n)).unwrap_or_default()
                    }
                    _ => continue,
                };
                if !seen.insert(name) || callee.is_none_or(|c| !c.slots.contains_key(name)) {
                    r.error_at(
                        owner,
                        id,
                        "E410",
                        format!("unknown or duplicate fill for slot {name}"),
                    );
                }
            }
            let Some(c) = callee else {
                continue;
            };
            for (name, slot) in &c.slots {
                let supplied = self
                    .fill_task(node, name, slot.fallback_cardinality)
                    .map(|task| self.flow(task));
                if supplied.map_or(slot.required, |card| {
                    slot.cardinality == SlotCardinality::ExactOne && card != FlowCardinality::ONE
                }) {
                    r.error_at(
                        owner,
                        id,
                        "E410",
                        if supplied.is_none() {
                            format!("slot {name} requires a fill")
                        } else {
                            format!("slot {name} requires exactly one flow root")
                        },
                    );
                }
                if supplied.is_none() || (!slot.repeatable && slot.parts.is_empty()) {
                    continue;
                }
                let Some(mut content) = block else { continue };
                for s in b.block(content).unwrap_or_default() {
                    if let HirStmt::Control(Control::Fill(_), fb) = *s
                        && label(b, fb).unwrap_or_default() == name
                        && let Some(sc) =
                            b.block(fb)
                                .unwrap_or_default()
                                .iter()
                                .find_map(|s| match *s {
                                    HirStmt::Control(Control::Scope, sc) => Some(sc),
                                    _ => None,
                                })
                    {
                        content = sc;
                    }
                }
                for s in b.block(content).unwrap_or_default() {
                    if let HirStmt::Node(child) = *s
                        && let Some(n) = b.nodes().get(child)
                    {
                        if slot.repeatable
                            && let Some(k) = n.handle.and_then(|e| handle(b, e))
                        {
                            repeated.insert(k);
                        }
                        if !slot.parts.is_empty()
                            && let Some(t) = nominal_name(b, n.tag)
                            && let Some(cc) = self
                                .scope
                                .resolve(&t)
                                .and_then(|s| self.universe.component_contracts.get(&s.owner))
                            && cc
                                .root_capability_mask
                                .is_none_or(|caps| slot.capability_mask & !caps != 0)
                        {
                            r.error_at(
                                owner,
                                child,
                                "E412",
                                "slot part requires explicit root capabilities",
                            );
                        }
                    }
                }
            }
        }
        for (e, n, own, kind) in uses {
            if repeated.contains(n) {
                r.error_at(
                    owner,
                    e,
                    "E_LOOP_SCOPED_HANDLE",
                    "handle belongs to a repeated fill",
                );
            }
            if kind == AttachmentKind::Directive(BuiltinDirective::Portal)
                && (own == Some(n) || (!slot_handles.contains(n) && hosts.get(n) != Some(&true)))
            {
                r.error_at(
                    owner,
                    e,
                    "E310",
                    "@portal target requires an independent @portal_host",
                );
            }
        }
    }
}

pub(crate) fn node_items<'a>(b: &'a BodyHir, node: &HirNode) -> impl Iterator<Item = HirStmt> + 'a {
    [
        Some(node.children),
        node_actuals_block(b, node),
        node_body_block(b, node),
    ]
    .into_iter()
    .flatten()
    .flat_map(|x| b.block(x).unwrap_or_default())
    .copied()
}

pub(crate) fn node_wire(b: &BodyHir, node: &HirNode) -> Option<WireRole> {
    node_items(b, node).find_map(|stmt| {
        let HirStmt::Attach(id) = stmt else {
            return None;
        };
        b.attachments().get(id)?.wire
    })
}

#[derive(Default)]
pub(crate) struct EventWires {
    pub thumbs: u32,
    pub dynamic_thumbs: bool,
    pub items: Vec<NodeId>,
    pub containers: Vec<NodeId>,
}

/// Collect only endpoints owned by this controller. A nested controller can itself
/// carry an outer role, but its descendants belong to the new controller.
pub(crate) fn event_wires(
    universe: &SemaUniverse<'_>,
    file: FileId,
    b: &BodyHir,
    children: Option<Block>,
    controller: Controller,
) -> EventWires {
    use Controller::*;
    let mut result = EventWires::default();
    let roles: &[&str] = match controller {
        Slider => &["thumb"],
        Tabs => &["tab"],
        Accordion => &["trigger", "content"],
        TreeView | CheckboxGroup | ToggleGroup | RadioGroup | Menu | MenuBar => &["item"],
        Listbox | Select | Combobox | CommandPalette => &["option"],
        SlotTransfer => &["slot"],
        Sortable => &["sortable_item", "sortable_list"],
        _ => return result,
    };
    let Some(owner) = CONTROLLERS
        .iter()
        .find(|spec| Controller::for_tag(spec.tag) == Some(controller))
    else {
        return result;
    };
    let Some(children) = children else {
        return result;
    };
    enum Step {
        Block(Block),
        Stmt(HirStmt),
        Empty,
        Merge { alternative: bool },
        Loop,
    }
    let mut pending = vec![Step::Block(children)];
    let mut counts: Vec<(u32, u32)> = Vec::new();
    while let Some(step) = pending.pop() {
        match step {
            Step::Empty => counts.push((0, 0)),
            Step::Merge { alternative } => {
                let rhs = counts.pop().unwrap_or((0, 0));
                let lhs = counts.pop().unwrap_or((0, 0));
                let merged = if alternative {
                    (lhs.0.min(rhs.0), lhs.1.max(rhs.1))
                } else {
                    (lhs.0.saturating_add(rhs.0), lhs.1.saturating_add(rhs.1))
                };
                counts.push(merged);
            }
            Step::Loop => {
                let body = counts.pop().unwrap_or((0, 0));
                counts.push(if body.1 > 0 { (0, u32::MAX) } else { (0, 0) });
            }
            Step::Block(block) => {
                let stmts = b.block(block).unwrap_or_default();
                let start = pending.len();
                pending.push(Step::Empty);
                for &stmt in stmts {
                    pending.push(Step::Stmt(stmt));
                    pending.push(Step::Merge { alternative: false });
                }
                pending[start..].reverse();
            }
            Step::Stmt(stmt) => match stmt {
                HirStmt::Node(id) => {
                    let Some(node) = b.nodes().get(id) else {
                        counts.push((0, 0));
                        continue;
                    };
                    let tag = nominal_name(b, node.tag).unwrap_or_default();
                    let contract = universe
                        .resolve(file, &tag)
                        .and_then(|sym| universe.component_contract(sym.owner));
                    let wraps = contract.and_then(|c| c.wraps.as_ref());
                    let mut own = (0u32, 0u32);
                    let mut record = |wire: WireRole, (lo, hi): (u32, u32)| {
                        if wire.controller != owner.id || hi == 0 {
                            return;
                        }
                        let Some(role) = wire.spec().filter(|r| roles.contains(&r.name)) else {
                            return;
                        };
                        match role.name {
                            "thumb" => {
                                own.0 = own.0.saturating_add(lo);
                                own.1 = own.1.saturating_add(hi);
                            }
                            "sortable_list" => result.containers.push(id),
                            _ => result.items.push(id),
                        }
                    };
                    if let Some(wire) = node_wire(b, node) {
                        record(wire, (1, 1));
                    }
                    if let Some(c) = contract {
                        for (&(ctrl, role), &range) in &c.state_scopes.wire_roles {
                            if let Some(wire) = WireRole::from_ids(ctrl, role) {
                                record(wire, range);
                            }
                        }
                        if let Some(wire) = wraps.and_then(|w| w.wire_role)
                            && !c
                                .state_scopes
                                .wire_roles
                                .contains_key(&(wire.controller.0, wire.role.0))
                        {
                            record(wire, (1, 1));
                        }
                    }
                    let nested = wraps
                        .is_some_and(|w| w.controller_id.is_some() && w.wire_role.is_none())
                        || contract.is_none()
                            && (Controller::for_node_tag(&tag).is_some()
                                || tag.starts_with("headless::"));
                    counts.push(own);
                    if !nested && let Some(body) = node_body_block(b, node) {
                        pending.push(Step::Merge { alternative: false });
                        pending.push(Step::Block(body));
                    }
                }
                HirStmt::Control(kind @ (Control::If | Control::Match), arms) => {
                    let start = pending.len();
                    let mut condition = kind == Control::If;
                    let mut has_else = kind == Control::Match;
                    let mut alternative = false;
                    let mut any_arm = false;
                    pending.push(Step::Empty);
                    for &item in b.block(arms).unwrap_or_default() {
                        let arm = match item {
                            HirStmt::Control(Control::Scope | Control::Arm, arm) => {
                                if condition {
                                    condition = false;
                                    continue;
                                }
                                arm
                            }
                            HirStmt::Control(Control::Else, arm) => {
                                has_else = true;
                                arm
                            }
                            _ => continue,
                        };
                        any_arm = true;
                        pending.push(Step::Block(arm));
                        pending.push(Step::Merge { alternative });
                        alternative = true;
                    }
                    if !has_else && any_arm {
                        pending.push(Step::Empty);
                        pending.push(Step::Merge { alternative: true });
                    }
                    pending[start..].reverse();
                }
                HirStmt::Control(Control::For, inner) => {
                    pending.push(Step::Loop);
                    pending.push(Step::Block(inner));
                }
                HirStmt::Control(
                    Control::Scope | Control::Else | Control::Arm | Control::Fill(_),
                    inner,
                )
                | HirStmt::ValueArm(inner) => {
                    pending.push(Step::Block(inner));
                }
                HirStmt::Slot(id) => {
                    if let Some(slot) = b.slots().get(id) {
                        pending.push(Step::Block(slot.contract));
                    } else {
                        counts.push((0, 0));
                    }
                }
                _ => counts.push((0, 0)),
            },
        }
    }
    let (lo, hi) = counts.pop().unwrap_or((0, 0));
    result.thumbs = hi;
    result.dynamic_thumbs = lo != hi;
    result
}

pub(crate) fn event_keys(b: &BodyHir, node: &HirNode) -> [Option<ExprId>; 2] {
    let primary = ["item_key", "id", "row_key"]
        .into_iter()
        .find_map(|k| node_prop_expr(b, node, k));
    [primary, node_prop_expr(b, node, "key")]
}

fn names(mask: u16) -> String {
    crate::public_interface::capability_names(mask)
        .collect::<Vec<_>>()
        .join(", ")
}

fn grant(u: &SemaUniverse<'_>, owner: OwnerId, name: &str) -> Option<crate::RelatedSpan> {
    let (snap, _, b) = u.body(owner)?;
    let span = b
        .parts()
        .iter()
        .find_map(|(id, p)| {
            (p.exported && b.text(p.name) == Some(name))
                .then(|| checked_span(snap, owner, id))
                .flatten()
        })
        .or_else(|| {
            b.forwards().iter().find_map(|(id, f)| {
                (f.kind == ForwardKind::Part
                    && f.effective_outer.and_then(|n| b.text(n)) == Some(name))
                .then(|| checked_span(snap, owner, id))
                .flatten()
            })
        })?;
    Some(crate::RelatedSpan {
        path: u.path(owner.file).into(),
        span,
        message: format!("export part `{name}` declared here"),
    })
}

#[derive(Default)]
struct StyleUse {
    excluded: BTreeSet<String>,
    mask: u16,
    labels: Vec<(String, u16)>,
}
impl StyleUse {
    fn push(&mut self, name: String, bits: u16) {
        if bits != 0 {
            self.mask |= bits;
            self.labels.push((name, bits));
        }
    }
    fn collect(
        &mut self,
        u: &SemaUniverse<'_>,
        owner: OwnerId,
        b: &BodyHir,
        s: HirStmt,
        params: Option<&ComponentContract>,
    ) {
        let mut pending = vec![(s, params)];
        while let Some((s, params)) = pending.pop() {
            let mut descend = |block| {
                pending.extend(
                    b.block(block)
                        .unwrap_or_default()
                        .iter()
                        .rev()
                        .map(|s| (*s, None)),
                )
            };
            match s {
                HirStmt::Attr(id) => {
                    if let Some(HirAttr::Property(Some(k), e)) = b.attrs().get(id)
                        && let Some(k) = b.text(*k)
                        && params.is_none_or(|c| !c.parameters.contains_key(k))
                    {
                        // The expression checker has the inferred field types needed
                        // to validate partial border records, including named values.
                        if params.is_some_and(|c| c.root_capability_mask.is_some())
                            && crate::sema::border_fields(k).is_some()
                        {
                            continue;
                        }
                        if params.is_some_and(|c| {
                            c.root_exclusions.contains(k)
                                || crate::sema::root_keys(k)
                                    .any(|key| c.root_exclusions.contains(key))
                        }) {
                            self.excluded.insert(k.into());
                        }
                        self.push(
                            format!("property `{k}`"),
                            if params.is_some() {
                                crate::sema::root_caps(k)
                            } else {
                                crate::sema::property_caps_hir(b, k, Some(*e))
                            },
                        );
                    }
                }
                HirStmt::Attach(id) => {
                    if let Some(a) = b.attachments().get(id)
                        && let AttachmentKind::Directive(d) = a.kind
                    {
                        let mask = match d.name() {
                            "flip" if params.is_some_and(|c| c.root_capability_mask.is_none()) => 0,
                            "flip" => CAP_MOTION,
                            _ => crate::sema::resolve::attachment_caps(u, owner.file, b, id),
                        };
                        self.push(format!("directive `@{}`", d.name()), mask);
                    }
                }
                HirStmt::Rule(id) => {
                    if let Some(rule) = b.rules().get(id) {
                        if matches!(b.exprs().get(rule.condition),Some(HirExpr::Binary{lhs,..}) if matches!(b.exprs().get(*lhs),Some(HirExpr::Field{base,..}) if body_path_string(b,*base).as_deref()==Some("container")))
                        {
                            self.push("container condition".into(), CAP_LAYOUT);
                        }
                        for block in crate::sema::rule_blocks(b, s).into_iter().rev() {
                            descend(block);
                        }
                    }
                }
                HirStmt::SkinMatch(_) => {
                    for block in crate::sema::rule_blocks(b, s).into_iter().rev() {
                        descend(block);
                    }
                }
                HirStmt::Control(Control::Spread(_), fields) => {
                    if let Some(target) =
                        crate::sema::resolve::spread_owner(u, owner.file, b, fields)
                        && let Some((_, _, skin)) = u.body(target)
                    {
                        let mut mask = 0;
                        for sk in skin.skins().values() {
                            crate::sema::resolve::collect_style_block_caps(
                                u,
                                target.file,
                                skin,
                                sk.effects,
                                &mut mask,
                            );
                        }
                        self.push("skin spread".into(), mask);
                    }
                }
                HirStmt::Control(Control::Scope, sc) => descend(sc),
                _ => {}
            }
        }
    }
    fn block(&mut self, u: &SemaUniverse<'_>, owner: OwnerId, b: &BodyHir, sc: Block) {
        self.collect(u, owner, b, HirStmt::Control(Control::Scope, sc), None);
    }
    fn diagnostic(
        &self,
        u: &SemaUniverse<'_>,
        owner: OwnerId,
        target: OwnerId,
        name: &str,
        allowed: Option<u16>,
    ) -> CompilerDiagnostic {
        let mask = allowed.unwrap_or_default();
        let violations = self
            .labels
            .iter()
            .filter_map(|(n, b)| (*b & !mask != 0).then_some(n.as_str()))
            .chain(self.excluded.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join(", ");
        let mut d = CompilerDiagnostic::error(
            "E412",
            u.path(owner.file),
            u.snapshot(owner.file).and_then(|s| owner_span(s, owner)),
            format!(
                "`{name}` grants capabilities [{}], but {violations} requires [{}]",
                names(mask),
                names(self.mask)
            ),
        );
        d.suggestion = Some("Remove the unsupported styles or expose the required capabilities on the child via `...root: Props<...>` or `as export part ...: Skin<...>`.".into());
        if let Some(span) = grant(u, target, name) {
            d.related_spans = span.into();
        }
        d
    }
}

impl SlotWalkCtx<'_, '_> {
    fn check_ancestor(&mut self, name: &str, allowed: Option<u16>) {
        let mut used = StyleUse::default();
        let mut count = 0;
        for level in &self.ancestor_skins {
            let mut active = false;
            let mut seen = BTreeSet::new();
            let mut pending = level.iter().collect::<Vec<_>>();
            while let Some(skin) = pending.pop() {
                if !seen.insert(skin.owner) {
                    continue;
                }
                pending.extend(
                    skin.spreads
                        .iter()
                        .filter_map(|o| self.universe.skins.get(o)),
                );
                if let Some(&caps) = skin.part_caps.get(name) {
                    active = true;
                    used.mask |= caps;
                    if let Some(owner) = skin.owner
                        && let Some((_, _, b)) = self.universe.body(owner)
                    {
                        for s in b
                            .skins()
                            .values()
                            .iter()
                            .flat_map(|skin| b.block(skin.effects).unwrap_or_default())
                        {
                            if let HirStmt::Control(Control::Part, p) = *s
                                && label(b, p) == Some(name)
                            {
                                used.block(self.universe, owner, b, p);
                            }
                        }
                    }
                }
            }
            count += usize::from(active);
        }
        if count > 1 {
            self.resolver.error_owner(
                self.owner,
                "E416",
                format!("overlapping ancestor skins style part {name}"),
            );
        }
        if allowed.is_some_and(|mask| used.mask & !mask != 0) {
            self.resolver.diagnostics.push(used.diagnostic(
                self.universe,
                self.owner,
                self.owner,
                name,
                allowed,
            ));
        }
    }
    pub(super) fn check_part_forward(
        &mut self,
        id: Handle<Forward>,
        outer: &str,
        inner: &str,
        requested: Option<u16>,
        callee: Option<&ComponentContract>,
    ) {
        let Some(c) = callee else {
            self.resolver.error_at(
                self.owner,
                id,
                "E412",
                "forwarding requires a component part",
            );
            return;
        };
        let allowed = c.parts.get(inner).copied();
        if allowed.is_none() || requested.is_some_and(|m| m & !allowed.unwrap_or_default() != 0) {
            let used = StyleUse {
                mask: requested.unwrap_or_default(),
                ..Default::default()
            };
            self.resolver.diagnostics.push(used.diagnostic(
                self.universe,
                self.owner,
                c.owner,
                inner,
                allowed,
            ));
        }
        self.check_ancestor(outer, requested.or(allowed));
    }
    pub(super) fn check_styles(
        &mut self,
        id: NodeId,
        node: &HirNode,
        callee: Option<&ComponentContract>,
    ) {
        let b = self.body;
        let mut root = StyleUse::default();
        for s in node_items(b, node) {
            match s {
                HirStmt::Part(p) => {
                    if let Some(part) = b.parts().get(p)
                        && let Some(name) = b.text(part.name)
                    {
                        let requested = part.caps.map(|caps| resolve_caps(b, caps).0);
                        let inner = part.inner.and_then(|n| b.text(n));
                        let allowed = match (callee, inner) {
                            (Some(c), Some(n)) => c.parts.get(n).copied(),
                            (Some(c), None) => c.root_capability_mask,
                            (None, Some(_)) => None,
                            (None, None) => Some(u16::MAX),
                        };
                        if allowed.is_none()
                            || requested.is_some_and(|m| m & !allowed.unwrap_or_default() != 0)
                        {
                            let used = StyleUse {
                                mask: requested.unwrap_or_default(),
                                ..Default::default()
                            };
                            self.resolver.diagnostics.push(used.diagnostic(
                                self.universe,
                                self.owner,
                                callee.map_or(self.owner, |c| c.owner),
                                inner.unwrap_or(name),
                                allowed,
                            ));
                        }
                        self.check_ancestor(
                            name,
                            if callee.is_some() {
                                requested.or(allowed)
                            } else {
                                None
                            },
                        );
                    }
                }
                HirStmt::Control(Control::Override, sc) => {
                    if let Some(c) = callee
                        && let Some(name) = label(b, sc)
                    {
                        let mut used = StyleUse::default();
                        used.block(self.universe, self.owner, b, sc);
                        let allowed = c.parts.get(name).copied();
                        if allowed.is_none_or(|m| used.mask & !m != 0) {
                            self.resolver.diagnostics.push(used.diagnostic(
                                self.universe,
                                self.owner,
                                c.owner,
                                name,
                                allowed,
                            ));
                        }
                    }
                }
                HirStmt::Control(Control::CommandContext, _)
                    if callee.is_some_and(|c| !c.single_flow_root) =>
                {
                    self.resolver.error_at(
                        self.owner,
                        id,
                        "E412",
                        "command_context requires one concrete component root",
                    );
                }
                HirStmt::Control(_, _) => {}
                _ if callee.is_some() => root.collect(self.universe, self.owner, b, s, callee),
                _ => {}
            }
        }
        if let Some(c) = callee
            && (root.mask & !c.root_capability_mask.unwrap_or_default() != 0
                || !root.excluded.is_empty())
        {
            let mut d = root.diagnostic(
                self.universe,
                self.owner,
                c.owner,
                "root",
                c.root_capability_mask,
            );
            d.span = checked_span(self.snapshot, self.owner, id);
            self.resolver.diagnostics.push(d);
        }
    }
}

pub(in crate::sema) fn mod_parts(
    u: &SemaUniverse<'_>,
    owner: OwnerId,
    contract: &ComponentContract,
    diags: &mut Vec<CompilerDiagnostic>,
) {
    let Some((snap, _, b)) = u.body(owner) else {
        return;
    };
    let mut pending = vec![b.root().fields];
    while let Some(block) = pending.pop() {
        for stmt in b.block(block).unwrap_or_default() {
            match *stmt {
                HirStmt::Control(Control::Part, p) => {
                    if let Some(name) = label(b, p) {
                        let mut used = StyleUse::default();
                        used.block(u, owner, b, p);
                        let allowed = contract.parts.get(name).copied();
                        if allowed.is_none_or(|m| used.mask & !m != 0) {
                            diags.push(used.diagnostic(u, owner, contract.owner, name, allowed));
                        }
                    }
                }
                HirStmt::Control(Control::Scope, sc) => pending.push(sc),
                _ => {}
            }
        }
    }
    for (id, attr) in b.attrs().iter() {
        if let HirAttr::Property(Some(key), value) = attr
            && let Some(prop) = b
                .text(*key)
                .and_then(fret_loader::schema::BuiltinProp::from_name)
            && !prop.is_mod_allowed()
            && !(matches!(
                prop,
                fret_loader::schema::BuiltinProp::Border
                    | fret_loader::schema::BuiltinProp::BorderStart
                    | fret_loader::schema::BuiltinProp::BorderEnd
                    | fret_loader::schema::BuiltinProp::BorderTop
                    | fret_loader::schema::BuiltinProp::BorderBottom
            ) && crate::sema::property_caps_hir(b, prop.as_str(), Some(*value)) == CAP_PAINT)
        {
            diags.push(CompilerDiagnostic::error(
                "E412",
                u.path(owner.file),
                checked_span(snap, owner, id),
                format!("{} is not allowed in a Mod override", prop.as_str()),
            ));
        }
    }
    for (_, rule) in b.rules().iter() {
        if matches!(b.exprs().get(rule.condition), Some(HirExpr::TokenRef(..))) {
            diags.push(CompilerDiagnostic::error(
                "E412",
                u.path(owner.file),
                checked_span(snap, owner, rule.condition),
                "Mod guards require pseudo states",
            ));
        }
    }
}
