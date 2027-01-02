//! Path-sensitive ownership of forwarded properties, wire endpoints and state reads.
use super::structure::node_items;
use super::*;
use crate::hir::{
    SpreadCaps, StateReceiver,
    wire_table::{CONTROLLERS, Cardinality, ControllerSpec, Placement, WireFailure},
};
use std::rc::Rc;

// Every capability has a residual partition and one atom per explicitly excluded
// property. This keeps coverage independent of the size of the property catalog.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Site {
    Prop(u16, String),
    Role(u8, u8),
    Custom(String),
    Slot(String),
    Fill(String, Option<Box<Site>>),
}
enum Walk {
    Block(Block, Rc<Tree>),
    Statement(HirStmt, Rc<Tree>),
    Read(ExprId, Rc<Tree>),
    Empty,
    Merge { alternative: bool },
    Loop,
    Controller(&'static ControllerSpec, Counts),
    Project(RetainedCardinality),
    CollectFill(String),
    RequireRoles(String, BTreeSet<(u8, u8)>),
    CheckFills(OwnerId),
    SlotFallback(String),
    Discard,
}
#[derive(Clone, Copy, Default)]
struct PropCount {
    spread: (u32, u32),
    param: (u8, u8),
    total: (u32, u32),
}

impl PropCount {
    const SPREAD: Self = Self {
        spread: (1, 1),
        param: (0, 0),
        total: (1, 1),
    };
    const PARAM: Self = Self {
        spread: (0, 0),
        param: (1, 1),
        total: (1, 1),
    };

    fn merge(self, other: Self, alternative: bool) -> Self {
        if alternative {
            Self {
                spread: (
                    self.spread.0.min(other.spread.0),
                    self.spread.1.max(other.spread.1),
                ),
                param: (
                    self.param.0.min(other.param.0),
                    self.param.1.max(other.param.1),
                ),
                total: (
                    self.total.0.min(other.total.0),
                    self.total.1.max(other.total.1),
                ),
            }
        } else {
            let spread_lo = self.spread.0.saturating_add(other.spread.0);
            let spread_hi = self.spread.1.saturating_add(other.spread.1);
            let param_lo = self.param.0 | other.param.0;
            let param_hi = self.param.1 | other.param.1;
            let total_lo = self
                .total
                .0
                .saturating_add(other.spread.0)
                .max(self.spread.0.saturating_add(other.total.0))
                .max(spread_lo.saturating_add(u32::from(param_lo)));
            let total_hi = self
                .total
                .1
                .saturating_add(other.total.1)
                .min(spread_hi.saturating_add(u32::from(param_hi)));
            Self {
                spread: (spread_lo, spread_hi),
                param: (param_lo, param_hi),
                total: (total_lo, total_hi),
            }
        }
    }

    fn looped(self) -> Self {
        if self.spread.1 > 0 {
            Self {
                spread: (0, u32::MAX),
                param: (0, self.param.1),
                total: (0, u32::MAX),
            }
        } else {
            Self {
                spread: (0, 0),
                param: (0, self.param.1),
                total: (0, u32::from(self.param.1)),
            }
        }
    }
}

#[derive(Clone, Default)]
struct Counts {
    projections: BTreeMap<String, RetainedCardinality>,
    sites: BTreeMap<Site, (u32, u32)>,
    props: BTreeMap<Site, PropCount>,
}
fn placed_at(placement: Placement, roles: &[Option<&str>]) -> bool {
    let direct = roles.len() == 1;
    match placement {
        Placement::DirectChild => direct,
        Placement::Descendant => true,
        Placement::DescendantOf(k) => roles.contains(&Some(k)),
        Placement::DirectChildOrChildOf(k) => direct || roles.last() == Some(&Some(k)),
    }
}

impl Counts {
    fn add_custom(&mut self, path: &str, protocol: &fret_loader::ControllerProtocol, role: usize) {
        self.add(Site::Custom(path.to_owned()));
        for (kind, target) in protocol.roles()[role].edges() {
            if kind == fret_loader::WireEdgeKind::KitMultiRole {
                self.add(Site::Custom(format!(
                    "{}::{}::{target}",
                    protocol.namespace(),
                    protocol.controller()
                )));
            }
        }
    }
    fn add_roles(&mut self, roles: &WireCounts) {
        for (&(controller, role), &(lo, hi)) in roles {
            let entry = self.sites.entry(Site::Role(controller, role)).or_default();
            entry.0 = entry.0.saturating_add(lo);
            entry.1 = entry.1.saturating_add(hi);
        }
    }

    fn add(&mut self, k: Site) {
        if matches!(k, Site::Prop(..)) {
            let entry = self.props.entry(k).or_default();
            *entry = entry.merge(PropCount::SPREAD, false);
        } else {
            let n = self.sites.entry(k).or_default();
            n.0 += 1;
            n.1 += 1;
        }
    }

    fn add_param_prop(&mut self, k: Site) {
        let entry = self.props.entry(k).or_default();
        *entry = entry.merge(PropCount::PARAM, false);
    }

    fn prop_count(&self, k: &Site) -> (u32, u32) {
        self.props.get(k).map_or((0, 0), |p| p.total)
    }

    fn merge(&mut self, other: Self, alternative: bool) {
        if alternative {
            for (name, count) in &mut self.projections {
                if !other.projections.contains_key(name) {
                    *count = count.either(RetainedCardinality::Zero);
                }
            }
            for (k, n) in &mut self.sites {
                if !other.sites.contains_key(k) {
                    n.0 = 0;
                }
            }
            for (k, p) in &mut self.props {
                if !other.props.contains_key(k) {
                    *p = p.merge(PropCount::default(), true);
                }
            }
        }
        for (name, count) in other.projections {
            let entry = self.projections.entry(name).or_default();
            *entry = if alternative {
                entry.either(count)
            } else {
                entry.add(count)
            };
        }
        for (key, (lo, hi)) in other.sites {
            let n = self.sites.entry(key).or_default();
            *n = if alternative {
                (n.0.min(lo), n.1.max(hi))
            } else {
                (n.0.saturating_add(lo), n.1.saturating_add(hi))
            };
        }
        for (key, prop) in other.props {
            let entry = self.props.entry(key).or_default();
            *entry = entry.merge(prop, alternative);
        }
    }
}
#[derive(Clone, Default)]
struct Tree {
    portal: Option<NodeId>,
    containers: ContainerScope,
    providers: BTreeSet<String>,
    branch: Vec<Block>,
    paths: BTreeSet<WirePath>,
    controller: Option<&'static ControllerSpec>,
    slot_controllers: BTreeSet<u8>,
    nested_controller: bool,
    protocol: Option<String>,
    projected_role: Option<String>,
    fill: Option<(OwnerId, NodeId)>,
}
impl Tree {
    fn portal(&mut self, node: NodeId) {
        self.portal = Some(node);
        self.containers = ContainerScope {
            ambient: 0,
            blocked: 3,
        };
        self.providers.clear();
    }
    fn fill(&mut self, c: &ComponentContract, name: &str, id: NodeId) -> bool {
        if let Some(owner) = c.state_scopes.slot_protocols.get(name) {
            self.protocol = owner.clone();
            if owner.is_some() {
                self.controller = None;
                self.slot_controllers.clear();
            }
        }
        if let Some(path) = c.slots.get(name).and_then(|s| s.wire.as_ref()) {
            self.projected_role = Some(path.clone());
        }
        let outer = self.containers;
        if c.state_scopes.portal_slots.contains(name) {
            self.portal(id);
        }
        if let Some(slot) = c.state_scopes.container_slots.get(name) {
            // Only paths escaping the callee continue lookup in the caller.
            self.containers = ContainerScope {
                ambient: slot.ambient & outer.ambient,
                blocked: slot.blocked | (slot.ambient & outer.blocked),
            };
        }
        if let Some(names) = c.state_scopes.at_slots.get(name) {
            self.providers.extend(names.iter().cloned());
        }
        if let Some(paths) = c.state_scopes.slot_paths.get(name) {
            self.paths.clone_from(paths);
        }
        if let Some(ctrls) = c.state_scopes.slot_controllers.get(name)
            && !ctrls.is_empty()
        {
            self.slot_controllers = ctrls.clone();
            self.controller = (ctrls.len() == 1)
                .then(|| {
                    let id = *ctrls.iter().next()?;
                    CONTROLLERS.iter().find(|v| v.id.0 == id)
                })
                .flatten();
            self.nested_controller = true;
            return true;
        }
        false
    }
}

fn fill_name(b: &BodyHir, stmt: HirStmt) -> Option<&str> {
    match stmt {
        HirStmt::Control(Control::Fill(_), a) => Some(
            b.block(a)?
                .iter()
                .find_map(|s| match *s {
                    HirStmt::Label(k) => b.text(k),
                    _ => None,
                })
                .unwrap_or_default(),
        ),
        HirStmt::Forward(id) => {
            let f = b.forwards().get(id)?;
            (f.kind == ForwardKind::Slot)
                .then(|| f.inner.and_then(|s| b.text(s)).unwrap_or_default())
        }
        other if is_flow_stmt(other) => Some(""),
        _ => None,
    }
}

struct HandleSite {
    portal: Option<NodeId>,
    node: Option<NodeId>,
    unique_root: bool,
    branch: Vec<Block>,
}
struct Check<'a, 'b> {
    r: &'b mut HirResolver<'a>,
    owner: OwnerId,
    b: &'a BodyHir,
    root: Option<NodeId>,
    exclusive_roots: &'a BTreeSet<NodeId>,
    slot_contracts: &'b BTreeMap<String, SlotAcc>,
    slot_wires: &'b BTreeMap<NodeId, String>,
    root_wire: Option<WireRole>,
    atoms: BTreeMap<String, u16>,
    body_exclusions: BTreeSet<String>,
    grant: Counts,
    scopes: ScopeContract,
    handles: std::collections::HashMap<String, HandleSite>,
    reads: Vec<(ExprId, StateReceiver, Option<NodeId>, Vec<Block>)>,
    has_reads: bool,
}
impl Check<'_, '_> {
    fn caps(&mut self, caps: crate::hir::Slice<crate::hir::CapRef>, spread: bool) -> Counts {
        let mut result = Counts::default();
        let b = self.b;
        for cap in caps.get(b.caps().values()).unwrap_or_default() {
            let name = b.text(cap.name).unwrap_or_default();
            let Some(mask) = crate::sema::cap_bit(name) else {
                self.r
                    .error_owner(self.owner, "E412", format!("unknown capability {name}"));
                continue;
            };
            let mut excluded = BTreeSet::new();
            for &s in cap.exclusions.get(b.names()).unwrap_or_default() {
                let k = b.text(s).unwrap_or_default();
                if self.atoms.get(k).is_none_or(|m| m & mask == 0) || !excluded.insert(k) {
                    self.r.error_owner(
                        self.owner,
                        "E412",
                        format!("invalid exclusion {name} - {k}"),
                    );
                }
                excluded.extend(crate::sema::root_exclusion_keys(b, k, mask, spread));
            }
            for bit in (0..u16::BITS)
                .map(|i| 1u16 << i)
                .filter(|bit| bit & mask != 0)
            {
                result.add(Site::Prop(bit, String::new()));
                for (k, m) in &self.atoms {
                    if bit & m != 0 && !excluded.contains(k.as_str()) {
                        result.add(Site::Prop(bit, k.clone()));
                    }
                }
            }
        }
        result
    }
    fn need(&mut self, name: &str, t: &Tree) {
        if t.providers.contains(name) {
            return;
        }
        if t.portal.is_some() {
            self.r.error_owner(
                self.owner,
                "E310",
                format!("@state_scope({name}) crosses @portal"),
            );
        } else {
            self.scopes.required.insert(name.to_owned());
        }
    }
    fn need_container<T: crate::hir::BodyRecord + crate::hir::Mapped>(
        &mut self,
        site: crate::hir::Handle<T>,
        axes: u8,
        t: &Tree,
    ) {
        self.scopes.reads_container |= axes & t.containers.ambient;
        let query = match axes & t.containers.blocked {
            0 => return,
            1 => "container.w",
            2 => "container.h",
            _ => "container.w and container.h",
        };
        self.r.error_at_with_help(
            self.owner,
            site,
            "E306",
            format!("{query} cannot cross an @portal boundary"),
            Some("Declare an @container covering the queried axis inside the @portal."),
        );
    }
    fn read(&mut self, e: ExprId, t: &Tree) {
        if !self.has_reads {
            return;
        }
        let b = self.b;
        crate::sema::expr::visit_expr(b, e, |id, expr| {
            self.need_container(id, crate::sema::expr::container_query_axes(b, expr), t);
            match b.state_receiver(id) {
                Some(StateReceiver::Scope(s)) => self.need(b.text(s).unwrap_or_default(), t),
                Some(r @ StateReceiver::Handle(_)) => {
                    self.reads.push((id, r, t.portal, t.branch.clone()))
                }
                _ => {}
            }
            false
        });
    }
    fn slot(&mut self, k: &str, t: &Tree) {
        if t.protocol.is_some() && t.controller.is_none() {
            self.scopes
                .slot_protocols
                .entry(k.to_owned())
                .and_modify(|existing| {
                    if *existing != t.protocol {
                        *existing = None;
                    }
                })
                .or_insert_with(|| t.protocol.clone());
        }
        self.scopes
            .at_slots
            .entry(k.to_owned())
            .and_modify(|p| p.retain(|n| t.providers.contains(n)))
            .or_insert_with(|| t.providers.clone());
        if t.portal.is_some() {
            self.scopes.portal_slots.insert(k.into());
        }
        self.scopes
            .container_slots
            .entry(k.into())
            .and_modify(|paths| {
                paths.ambient |= t.containers.ambient;
                paths.blocked |= t.containers.blocked;
            })
            .or_insert(t.containers);
        if t.controller.is_some() || !t.slot_controllers.is_empty() {
            self.scopes
                .slot_paths
                .entry(k.into())
                .or_default()
                .extend(t.paths.iter().cloned());
        }
        if t.nested_controller {
            let entry = self
                .scopes
                .slot_controllers
                .entry(k.to_owned())
                .or_default();
            if let Some(ctrl) = t.controller {
                entry.insert(ctrl.id.0);
            } else {
                entry.extend(t.slot_controllers.iter().copied());
            }
        }
    }
    fn walk(&mut self, block: Block, tree: Tree) -> Counts {
        let mut pending = vec![Walk::Block(block, Rc::new(tree))];
        let mut counts = Vec::new();
        while let Some(work) = pending.pop() {
            match work {
                Walk::Block(block, tree) => {
                    for &stmt in self.b.block(block).unwrap_or_default().iter().rev() {
                        pending.push(Walk::Merge { alternative: false });
                        pending.push(Walk::Statement(stmt, Rc::clone(&tree)));
                    }
                    counts.push(Counts::default());
                }
                Walk::Statement(stmt, tree) => {
                    self.statement(stmt, tree, &mut pending, &mut counts)
                }
                Walk::Read(e, tree) => self.read(e, &tree),
                Walk::Empty => counts.push(Counts::default()),
                Walk::Merge { alternative } => {
                    let rhs = counts.pop().expect("right path counts");
                    counts
                        .last_mut()
                        .expect("left path counts")
                        .merge(rhs, alternative);
                }
                Walk::Loop => {
                    let loop_counts = counts.last_mut().expect("loop path counts");
                    for count in loop_counts.projections.values_mut() {
                        *count = count.repeated(RetainedCardinality::ManyOrUnknown);
                    }
                    for bounds in loop_counts.sites.values_mut() {
                        bounds.0 = 0;
                        bounds.1 = u32::MAX;
                    }
                    for prop in loop_counts.props.values_mut() {
                        *prop = prop.looped();
                    }
                }
                Walk::Controller(controller, defaults) => {
                    let children = counts.last_mut().expect("controller path counts");
                    children.merge(defaults, false);
                    self.check_counts(controller, children, true);
                    children.sites.retain(|k, _| matches!(k, Site::Prop(..)));
                }
                Walk::RequireRoles(name, required) => {
                    let actual = counts.last().expect("replacement counts");
                    for (controller, role) in required {
                        if actual
                            .sites
                            .get(&Site::Role(controller, role))
                            .is_none_or(|&(lo, _)| lo == 0)
                            && let Some(wire) = WireRole::from_ids(controller, role)
                            && let Some(spec) = wire.spec()
                        {
                            self.r.error_owner(
                                self.owner,
                                "E205",
                                format!("fill {name} requires @wire role {}", spec.nominal),
                            );
                        }
                    }
                }
                Walk::Project(times) => {
                    for count in counts
                        .last_mut()
                        .expect("projected path counts")
                        .projections
                        .values_mut()
                    {
                        *count = count.repeated(times);
                    }
                }
                Walk::CollectFill(name) => {
                    let children = counts.last_mut().expect("slot controller counts");
                    children.sites = crate::collect_btree_map(
                        std::mem::take(&mut children.sites)
                            .into_iter()
                            .map(|(key, range)| {
                                let key = match key {
                                    Site::Prop(..) => key,
                                    _ => Site::Fill(name.clone(), Some(Box::new(key))),
                                };
                                (key, range)
                            }),
                    );
                    // Preserve even an empty replacement, which suppresses its fallback.
                    children.add(Site::Fill(name, None));
                }
                Walk::CheckFills(owner) => {
                    let children = counts.last_mut().expect("collected fills");
                    let scopes = &self
                        .r
                        .universe
                        .component_contract(owner)
                        .expect("callee")
                        .state_scopes;
                    for group in &scopes.nested_controllers {
                        let mut effective = Counts::default();
                        effective.add_roles(&group.fixed);
                        for slot in &group.slots {
                            let mut filled = false;
                            for (key, &range) in &children.sites {
                                if let Site::Fill(name, site) = key
                                    && name == slot
                                {
                                    filled = true;
                                    let Some(site) = site else { continue };
                                    let n = effective.sites.entry((**site).clone()).or_default();
                                    n.0 = n.0.saturating_add(range.0);
                                    n.1 = n.1.saturating_add(range.1);
                                }
                            }
                            if !filled && let Some(fallback) = scopes.slot_wire_roles.get(slot) {
                                effective.add_roles(fallback);
                            }
                        }
                        if let Some(ctrl) = CONTROLLERS.iter().find(|c| c.id.0 == group.id) {
                            self.check_counts(ctrl, &effective, true);
                        }
                    }
                    children.sites.retain(|k, _| !matches!(k, Site::Fill(..)));
                }
                Walk::SlotFallback(slot_name) => {
                    let fallback = counts.last_mut().expect("slot fallback counts");
                    // Supplying the outer slot suppresses its entire fallback.
                    for count in fallback.projections.values_mut() {
                        *count = count.either(RetainedCardinality::Zero);
                    }
                    let mut roles = BTreeMap::new();
                    fallback.sites.retain(|k, v| {
                        let (lo, hi) = *v;
                        match *k {
                            Site::Role(c, r) => {
                                let e = roles.entry((c, r)).or_insert((0u32, 0u32));
                                e.0 = e.0.saturating_add(lo);
                                e.1 = e.1.saturating_add(hi);
                                false
                            }
                            _ => true,
                        }
                    });
                    if !roles.is_empty() {
                        let entry = self.scopes.slot_wire_roles.entry(slot_name).or_default();
                        for (k, (lo, hi)) in roles {
                            let e = entry.entry(k).or_insert((0, 0));
                            e.0 = e.0.saturating_add(lo);
                            e.1 = e.1.saturating_add(hi);
                        }
                    }
                }
                Walk::Discard => {
                    counts.pop().expect("discarded path counts");
                }
            }
        }
        counts.pop().expect("root path counts")
    }

    fn statement(
        &mut self,
        stmt: HirStmt,
        t: Rc<Tree>,
        pending: &mut Vec<Walk>,
        result: &mut Vec<Counts>,
    ) {
        let b = self.b;
        let t = if let Some((o, n)) = t.fill
            && let Some(c) = self.r.universe.component_contract(o)
        {
            let mut filled = (*t).clone();
            filled.fill = None;
            if matches!(
                stmt,
                HirStmt::Control(Control::ExportGroup(_) | Control::Scope, _)
            ) {
                filled.fill = t.fill;
            } else if let Some(name) = fill_name(b, stmt) {
                let slot = c.slots.get(name);
                let mut times = slot.map_or(RetainedCardinality::ANY, |slot| slot.projections);
                let guard = match stmt {
                    HirStmt::Control(Control::Fill(_), block) => Some(block),
                    HirStmt::Forward(id) => b.forwards().get(id).map(|f| f.payload),
                    _ => None,
                };
                if guard.is_some_and(|block| {
                    b.block(block)
                        .unwrap_or_default()
                        .iter()
                        .any(|s| matches!(s, HirStmt::Expr(_)))
                }) {
                    times = times.either(RetainedCardinality::Zero);
                }
                if times != RetainedCardinality::ONE || slot.is_some_and(|slot| slot.repeatable) {
                    filled.branch.extend(match stmt {
                        HirStmt::Control(Control::Fill(_), body) => Some(body),
                        _ => b.nodes().get(n).map(|call| call.children),
                    });
                    pending.push(Walk::Project(times));
                }
                if filled.fill(c, name, n) {
                    pending.push(Walk::CollectFill(name.into()));
                }
                let scopes = &c.state_scopes;
                let required = scopes.slot_required_roles.get(name);
                if let HirStmt::Forward(id) = stmt
                    && let Some(f) = b.forwards().get(id)
                {
                    let outer = f
                        .effective_outer
                        .and_then(|s| b.text(s))
                        .unwrap_or_default();
                    if let Some(roles) = required {
                        self.scopes
                            .slot_required_roles
                            .entry(outer.into())
                            .or_default()
                            .extend(roles);
                    }
                    // A true delegation inherits the inner fallback unless the caller overrides it.
                    let scope = |block| {
                        b.block(block)?.iter().find_map(|s| match *s {
                            HirStmt::Control(Control::Scope, inner) => Some(inner),
                            _ => None,
                        })
                    };
                    let custom = scope(f.payload).and_then(scope).is_some();
                    if !custom && let Some(roles) = scopes.slot_wire_roles.get(name) {
                        self.scopes
                            .slot_wire_roles
                            .insert(outer.into(), roles.clone());
                    }
                } else if let Some(required) = required
                    && matches!(stmt, HirStmt::Control(Control::Fill(_), _))
                {
                    pending.push(Walk::RequireRoles(name.into(), required.clone()));
                }
            }
            Rc::new(filled)
        } else {
            t
        };
        match stmt {
            HirStmt::Node(id) => {
                self.node(id, (*t).clone(), pending, result);
                return;
            }
            HirStmt::Control(kind @ (Control::If | Control::Match), arms) => {
                self.branches(kind, arms, t, pending);
                return;
            }
            HirStmt::Control(Control::For, inner) => {
                let mut t = t;
                Rc::make_mut(&mut t).branch.push(inner);
                pending.push(Walk::Loop);
                pending.push(Walk::Block(inner, t));
                return;
            }
            HirStmt::Control(_, inner)
            | HirStmt::Declare(_, inner)
            | HirStmt::Motion(_, inner)
            | HirStmt::ValueArm(inner) => {
                pending.push(Walk::Block(inner, t));
                return;
            }
            HirStmt::Slot(id) => {
                if let Some(slot) = b.slots().get(id) {
                    let sname = slot.name.and_then(|k| b.text(k)).unwrap_or_default();
                    self.slot(sname, &t);
                    for &stmt in b.block(slot.contract).unwrap_or_default() {
                        let HirStmt::Control(Control::Payload(true), args) = stmt else {
                            continue;
                        };
                        for &arg in b.block(args).unwrap_or_default() {
                            let HirStmt::Control(Control::Payload(false), fields) = arg else {
                                continue;
                            };
                            let items = b.block(fields).unwrap_or_default();
                            if !items.iter().any(|s|matches!(*s,HirStmt::Label(k)|HirStmt::Binder(k) if b.text(k)==Some("handle"))) {continue}
                            for &item in items {
                                if let HirStmt::Expr(e) = item
                                    && let Some(HirExpr::HandleRef(h)) = b.exprs().get(e)
                                    && let Some(name) = b.text(*h)
                                {
                                    self.handles.insert(
                                        name.into(),
                                        HandleSite {
                                            portal: t.portal,
                                            node: None,
                                            unique_root: true,
                                            branch: t.branch.clone(),
                                        },
                                    );
                                }
                            }
                        }
                    }
                    let mut c = Counts::default();
                    c.add(Site::Slot(sname.into()));
                    c.projections.insert(sname.into(), RetainedCardinality::One);
                    let mut t = t;
                    if let Some(path) = self
                        .slot_contracts
                        .get(sname)
                        .and_then(|slot| slot.wire.as_ref())
                        && let Some((protocol, role)) =
                            self.r.universe.protocol_role(self.owner.file, path)
                    {
                        if t.controller.is_some()
                            || t.protocol.as_deref() != path.rsplit_once("::").map(|v| v.0)
                        {
                            self.r.error_owner(
                                self.owner,
                                "E205",
                                format!("slot wire {path} requires its controller owner"),
                            );
                        }
                        c.add_custom(path, protocol, role);
                        Rc::make_mut(&mut t).projected_role = Some(path.clone());
                    }
                    result.push(c);
                    pending.push(Walk::Merge { alternative: false });
                    pending.push(Walk::SlotFallback(sname.to_owned()));
                    Rc::make_mut(&mut t).branch.push(slot.contract);
                    pending.push(Walk::Block(slot.contract, t));
                    return;
                }
            }
            HirStmt::Forward(id) => {
                if let Some(f) = b.forwards().get(id) {
                    if f.kind == ForwardKind::Slot {
                        let sname = f
                            .effective_outer
                            .and_then(|s| b.text(s))
                            .unwrap_or_default();
                        if let Some(path) = self
                            .slot_contracts
                            .get(sname)
                            .and_then(|slot| slot.wire.as_deref())
                        {
                            if let Some(wire) = builtin_wire(path) {
                                if t.controller.is_some_and(|ctrl| ctrl.id != wire.controller)
                                    || (!t.slot_controllers.is_empty()
                                        && !t.slot_controllers.contains(&wire.controller.0))
                                {
                                    self.r.error_owner(
                                        self.owner,
                                        "E205",
                                        format!("wrong controller owner for forwarded slot {path}"),
                                    );
                                }
                            } else if t.projected_role.as_deref() != Some(path)
                                && t.protocol.as_deref() != path.rsplit_once("::").map(|v| v.0)
                            {
                                self.r.error_owner(
                                    self.owner,
                                    "E205",
                                    format!("wrong controller owner for forwarded slot {path}"),
                                );
                            }
                        }
                        self.slot(sname, &t);
                        let mut c = Counts::default();
                        c.add(Site::Slot(sname.into()));
                        c.projections.insert(sname.into(), RetainedCardinality::One);
                        result.push(c);
                        pending.push(Walk::Merge { alternative: false });
                        pending.push(Walk::SlotFallback(sname.to_owned()));
                    }
                    let mut t = t;
                    if f.kind == ForwardKind::Slot {
                        Rc::make_mut(&mut t).branch.push(f.payload);
                    }
                    pending.push(Walk::Block(f.payload, t));
                    return;
                }
            }
            HirStmt::Expr(e) => self.read(e, &t),
            HirStmt::Attr(a) => match b.attrs().get(a) {
                Some(HirAttr::Property(_, e)) => self.read(*e, &t),
                Some(HirAttr::Binding(_, _, block)) => Self::inspect(*block, t, pending),
                _ => {}
            },
            HirStmt::Attach(a) => {
                if let Some(att) = b.attachments().get(a) {
                    for arg in att.args.get(b.args()).unwrap_or_default() {
                        if let HirArg::Value(e) | HirArg::Named(_, e) = *arg {
                            self.read(e, &t);
                        }
                    }
                }
            }
            HirStmt::Rule(id) => {
                if let Some(r) = b.rules().get(id) {
                    for branch in r
                        .branches
                        .get(b.branches().values())
                        .unwrap_or_default()
                        .iter()
                        .rev()
                    {
                        Self::inspect(branch.effects, Rc::clone(&t), pending);
                        if let Some(e) = branch.condition {
                            pending.push(Walk::Read(e, Rc::clone(&t)));
                        }
                    }
                    Self::inspect(r.effects, Rc::clone(&t), pending);
                    self.read(r.condition, &t);
                }
            }
            HirStmt::SkinMatch(id) => {
                if let Some(m) = b.skin_matches().get(id) {
                    self.read(m.input, &t);
                    Self::inspect(m.arms, t, pending);
                }
            }
            _ => {}
        }
        result.push(Counts::default());
    }

    fn inspect(block: Block, t: Rc<Tree>, pending: &mut Vec<Walk>) {
        pending.push(Walk::Discard);
        pending.push(Walk::Block(block, t));
    }

    fn branches(&self, kind: Control, arms: Block, tree: Rc<Tree>, pending: &mut Vec<Walk>) {
        let start = pending.len();
        let mut condition = kind == Control::If;
        let mut has_else = kind == Control::Match;
        let mut alternative = false;
        pending.push(Walk::Empty);
        for item in self.b.block(arms).unwrap_or_default() {
            let arm = match *item {
                HirStmt::Control(Control::Scope | Control::Arm, arm) => arm,
                HirStmt::Control(Control::Else, arm) => {
                    has_else = true;
                    arm
                }
                HirStmt::Expr(e) => {
                    pending.push(Walk::Read(e, Rc::clone(&tree)));
                    continue;
                }
                _ => continue,
            };
            let mut branch = tree.clone();
            Rc::make_mut(&mut branch).branch.push(arm);
            pending.push(Walk::Block(arm, branch));
            if condition {
                condition = false;
                pending.push(Walk::Discard);
            } else {
                pending.push(Walk::Merge { alternative });
                alternative = true;
            }
        }
        if !has_else {
            pending.extend([Walk::Empty, Walk::Merge { alternative: true }]);
        }
        pending[start..].reverse();
    }

    fn node(&mut self, id: NodeId, mut t: Tree, pending: &mut Vec<Walk>, result: &mut Vec<Counts>) {
        let b = self.b;
        let mut counts = Counts::default();
        let mut defaults = Counts::default();
        let Some(node) = b.nodes().get(id) else {
            result.push(counts);
            return;
        };
        let tag = nominal_name(b, node.tag).unwrap_or_default();
        let c = self
            .r
            .universe
            .resolve(self.owner.file, &tag)
            .and_then(|s| self.r.universe.component_contract(s.owner));
        if node_has_directive(b, node, BuiltinDirective::Portal) {
            t.portal(id);
        }
        // The portal root itself may introduce a fresh container.
        let local = crate::sema::expr::container_axes(b, Some(id));
        t.containers.ambient &= !local;
        t.containers.blocked &= !local;
        if let Some(HirExpr::HandleRef(s)) = node.handle.and_then(|e| b.exprs().get(e)) {
            self.handles.insert(
                b.text(*s).unwrap_or_default().into(),
                HandleSite {
                    portal: t.portal,
                    node: Some(id),
                    unique_root: c.map_or_else(
                        || {
                            !self
                                .r
                                .universe
                                .resolve(self.owner.file, &tag)
                                .is_some_and(|sym| sym.kind == ItemKind::Component)
                        },
                        |contract| {
                            if contract.root_slot.is_some() {
                                let Some(scope) = self.r.universe.scope(self.owner.file) else {
                                    return false;
                                };
                                let flow = HirFlow {
                                    body: b,
                                    scope,
                                    universe: self.r.universe,
                                    slot_exact: &BTreeMap::new(),
                                };
                                return flow.flow::<RetainedCardinality>(FlowTask::Stmt(
                                    HirStmt::Node(id),
                                )) == RetainedCardinality::ONE;
                            }
                            contract.retained_roots == RetainedCardinality::ONE
                        },
                    ),
                    branch: t.branch.clone(),
                },
            );
        }
        let root_wire = self.root_wire.filter(|_| self.root == Some(id));
        let mut wire = root_wire
            .or_else(|| self.slot_wires.get(&id).and_then(|p| builtin_wire(p)))
            .or_else(|| c.and_then(|c| c.wraps.as_ref()?.wire_role));
        let custom = explicit_wire(b, node).or_else(|| self.slot_wires.get(&id).cloned());
        if let Some(path) = custom
            && let Some((protocol, role)) = self.r.universe.protocol_role(self.owner.file, &path)
        {
            let projected = t.projected_role.as_ref() == Some(&path);
            let owner = path.rsplit_once("::").map(|(prefix, _)| prefix);
            let host = c.map_or(Some(tag.as_str()), |contract| {
                contract.native_host.as_deref()
            });
            if wire.is_some()
                || host.is_none_or(|host| !protocol.roles()[role].accepts(host))
                || !projected && (t.controller.is_some() || t.protocol.as_deref() != owner)
            {
                self.r.error_at(
                    self.owner,
                    id,
                    "E205",
                    format!("wrong controller owner or host kind for {path}"),
                );
            }
            if !projected {
                counts.add_custom(&path, protocol, role);
            }
        }
        t.projected_role = None;
        let mut attached = false;
        let mut local_providers = BTreeSet::new();
        for stmt in node_items(b, node) {
            match stmt {
                HirStmt::StateScope(s) => {
                    let n = b.text(s).unwrap_or_default();
                    t.providers.insert(n.to_owned());
                    if !local_providers.insert(n) {
                        self.r
                            .error_at(self.owner, id, "E207", "duplicate active @state_scope");
                    }
                    self.scopes.provided.insert(n.into());
                }
                HirStmt::Attach(a) => {
                    attached |= b.attachments().get(a).is_some_and(|a| {
                        a.kind
                            == crate::hir::AttachmentKind::Directive(
                                fret_syntax::BuiltinDirective::AttachTo,
                            )
                    });
                    if let Some(w) = b.attachments().get(a).and_then(|a| a.wire)
                        && wire.replace(w).is_some()
                    {
                        self.r.error_at(
                            self.owner,
                            id,
                            "E205",
                            "only one controller role per node",
                        );
                    }
                }
                HirStmt::Attr(a) => {
                    // A named parameter may explicitly forward an atomic root
                    // property excluded from a `...root<Cap - key>` spread in
                    // this component (for example `gap: gap` or `pad_top: pad_top`).
                    // Family exclusions (`Layout - pad`) must also be declared on
                    // the signature (`...root: Props<Layout - pad>`) so callers
                    // cannot pass sibling keys (`pad_x`, `pad_y`) that would be
                    // silently dropped.
                    if let Some(&HirAttr::Property(Some(key), value)) = b.attrs().get(a)
                        && let Some(name) = b.text(key)
                        && self.body_exclusions.contains(name)
                        && let Some(param) = body_path_string(b, unwrap_group(b, value))
                        && param == name
                        && b.params()
                            .values()
                            .iter()
                            .any(|p| b.text(p.name) == Some(param.as_str()))
                    {
                        for site in self.grant.props.keys() {
                            if matches!(site, Site::Prop(_, k) if k == name) {
                                counts.add_param_prop(site.clone());
                            }
                        }
                    }
                    if let Some(HirAttr::Spread(caps)) = b.attrs().get(a) {
                        match *caps {
                            SpreadCaps::Whole => {
                                if !self.exclusive_roots.contains(&id)
                                    || self.grant.props.is_empty()
                                {
                                    self.r.error_at_with_help(
                                        self.owner,
                                        id,
                                        "E411",
                                        "whole root spread requires a declared unique root", Some("Declare `...root: Props<Layout, Paint>` and forward `...root` once on the sole flow root. For multiple targets use disjoint `...root<Layout>` and `...root<Paint>` partitions."),
                                    );
                                }
                                for k in self.grant.props.keys() {
                                    if let Some(c) = c
                                        && let Site::Prop(bit, name) = k
                                        && (bit & !c.root_capability_mask.unwrap_or_default() != 0
                                            || c.root_exclusions.contains(name))
                                    {
                                        self.r.error_at_with_help(
                                            self.owner,
                                            id,
                                            "E412",
                                            "whole spread exceeds child root grant", Some("Forward only the capabilities the child accepts, e.g. `...root<Paint>`, and route the remaining properties to another node."),
                                        );
                                    }
                                    counts.add(k.clone());
                                }
                            }
                            SpreadCaps::Explicit(slice) => {
                                let parts = self.caps(slice, true);
                                if let Some(c) = c
                                    && parts.props.keys().any(|k| match k {
                                        Site::Prop(bit, name) => {
                                            bit & !c.root_capability_mask.unwrap_or_default() != 0
                                                || c.root_exclusions.contains(name)
                                        }
                                        Site::Role(_, _)
                                        | Site::Custom(_)
                                        | Site::Slot(_)
                                        | Site::Fill(..) => false,
                                    })
                                {
                                    self.r.error_at_with_help(
                                        self.owner,
                                        id,
                                        "E412",
                                        "partition exceeds child root grant", Some("Narrow this partition to the child's declared Props capabilities."),
                                    );
                                }
                                counts.merge(parts, false);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let from_callee_wrap = root_wire.is_none()
            && wire.is_some()
            && wire == c.and_then(|c| c.wraps.as_ref()?.wire_role);
        let delegated_root_wire = root_wire.is_some_and(|w| {
            c.is_some_and(|c| {
                c.state_scopes
                    .wire_roles
                    .contains_key(&(w.controller.0, w.role.0))
            })
        });
        let mut role = None;
        if let Some(w) = wire
            && let Some(spec) = w.spec()
        {
            role = Some(spec.name);
            let placed = t
                .paths
                .iter()
                .filter(|p| p.owner == w.controller.0)
                .all(|path| placed_at(spec.placement, &path.roles));
            if root_wire.is_none()
                && ((t
                    .controller
                    .is_some_and(|ctrl| ctrl.id != w.controller || !placed))
                    || (t.controller.is_none()
                        && !t.slot_controllers.is_empty()
                        && (!placed || !t.slot_controllers.contains(&w.controller.0))))
            {
                self.r.error_at(
                    self.owner,
                    id,
                    "E205",
                    format!("wrong owner or placement for @wire {}", spec.nominal),
                );
                if !placed && t.controller.is_some_and(|ctrl| ctrl.id == w.controller) {
                    self.r
                        .diagnostics
                        .last_mut()
                        .unwrap()
                        .related_spans
                        .set_wire_failure(WireFailure::Misplaced(w));
                }
            }
            if !from_callee_wrap && !delegated_root_wire {
                counts.add(Site::Role(w.controller.0, w.role.0));
            }
        }
        if let Some(c) = c {
            self.need_container(id, c.state_scopes.reads_container, &t);
            for n in &c.state_scopes.required {
                self.need(n, &t);
            }
            {
                let owns_controller = c
                    .wraps
                    .as_ref()
                    .is_some_and(|w| w.wire_role.is_none() && w.controller_id.is_some());
                let filled_slots: BTreeSet<_> = crate::collect_btree_set(
                    node_body_block(b, node)
                        .into_iter()
                        .flat_map(|body| super::structure::flattened(b, body))
                        .filter_map(|&s| fill_name(b, s)),
                );
                let merge_roles = |roles: &BTreeMap<(u8, u8), (u32, u32)>,
                                   counts: &mut Counts,
                                   r: &mut HirResolver<'_>| {
                    for (&(ctrl_id, role_id), &(lo, hi)) in roles {
                        if !owns_controller
                            && (t.controller.is_some_and(|ctrl| ctrl.id.0 != ctrl_id)
                                || (t.controller.is_none()
                                    && !t.slot_controllers.is_empty()
                                    && !t.slot_controllers.contains(&ctrl_id)))
                        {
                            r.error_at(
                                self.owner,
                                id,
                                "E205",
                                "wrong owner or placement for @wire",
                            );
                        }
                        let entry = counts
                            .sites
                            .entry(Site::Role(ctrl_id, role_id))
                            .or_default();
                        entry.0 = entry.0.saturating_add(lo);
                        entry.1 = entry.1.saturating_add(hi);
                    }
                };
                let target = if owns_controller {
                    &mut defaults
                } else {
                    &mut counts
                };
                let roles = if owns_controller {
                    &c.state_scopes.controller_roles
                } else {
                    &c.state_scopes.wire_roles
                };
                merge_roles(roles, target, self.r);
                for (name, roles) in &c.state_scopes.slot_wire_roles {
                    if !filled_slots.contains(name.as_str())
                        && !c.state_scopes.slot_controllers.contains_key(name)
                    {
                        merge_roles(roles, target, self.r);
                    }
                }
            }
            t.fill = Some((c.owner, id));
        }
        let nested = c
            .and_then(|c| c.wraps.as_ref())
            .filter(|w| w.wire_role.is_none())
            .and_then(|w| w.controller_id)
            .and_then(|i| CONTROLLERS.iter().find(|v| v.id == i))
            .or_else(|| {
                CONTROLLERS
                    .iter()
                    .find(|c| Some(c.name) == tag.strip_prefix("headless::") || c.tag == tag)
            });
        // The native root of a wrapper is the controller already being checked.
        let nested = nested.filter(|ctrl| {
            self.root != Some(id) || t.controller.is_none_or(|owner| owner.id != ctrl.id)
        });
        if let Some(ctrl) = nested {
            t.controller = Some(ctrl);
            t.slot_controllers.clear();
            t.nested_controller = true;
            t.paths.clear();
        }
        if t.paths.is_empty() {
            if let Some(ctrl) = t.controller {
                t.paths.insert(WirePath {
                    owner: ctrl.id.0,
                    roles: vec![role],
                });
            }
        } else {
            t.paths = t
                .paths
                .into_iter()
                .map(|mut path| {
                    path.roles.push(role);
                    path
                })
                .collect();
        }
        result.push(counts);
        pending.push(Walk::Merge { alternative: false });
        if let Some(ctrl) = nested {
            // A decorator borrows the primary control's trigger via @attach_to.
            if attached
                && matches!(ctrl.tag, "tooltip" | "hover_card")
                && let Some(trigger) = WireRole::lookup(ctrl.name, "Trigger")
            {
                defaults.add(Site::Role(ctrl.id.0, trigger.role.0));
            }
            pending.push(Walk::Controller(ctrl, defaults));
        }
        if let Some(c) = c
            && !c.state_scopes.nested_controllers.is_empty()
        {
            pending.push(Walk::CheckFills(c.owner));
        }
        pending.push(Walk::Block(node.children, Rc::new(t)));
    }
    fn check_counts(&mut self, c: &ControllerSpec, counts: &Counts, nested: bool) {
        let slots: Vec<_> = counts
            .sites
            .keys()
            .filter_map(|site| match site {
                Site::Slot(name) => Some(name),
                _ => None,
            })
            .collect();
        if nested && !slots.is_empty() {
            let fixed = crate::collect_btree_map(counts.sites.iter().filter_map(
                |(site, &range)| match *site {
                    Site::Role(ctrl, role) if ctrl == c.id.0 => Some(((ctrl, role), range)),
                    _ => None,
                },
            ));
            self.scopes.nested_controllers.push(SlotController {
                id: c.id.0,
                slots: slots.iter().copied().cloned().collect(),
                fixed,
            });
        }
        let mut effective = counts.clone();
        for &slot in &slots {
            if let Some(fallback) = self.scopes.slot_wire_roles.get(slot) {
                effective.add_roles(fallback);
            }
        }
        for spec in c.roles {
            let key = (c.id.0, spec.wire.role.0);
            let (lo, hi) = effective
                .sites
                .get(&Site::Role(key.0, key.1))
                .copied()
                .unwrap_or_default();
            let required = matches!(spec.cardinality, Cardinality::One | Cardinality::OneOrMore);
            let mut missing =
                required && (hi == 0 || spec.cardinality == Cardinality::One && lo == 0);
            if required {
                // A fallback that supplies a mandatory endpoint binds that obligation to
                // its slot. Optional decoration roles can disappear with the fallback.
                for &slot in &slots {
                    if self
                        .scopes
                        .slot_wire_roles
                        .get(slot)
                        .and_then(|r| r.get(&key))
                        .is_some_and(|&(lo, _)| lo > 0)
                    {
                        self.scopes
                            .slot_required_roles
                            .entry(slot.clone())
                            .or_default()
                            .insert(key);
                    }
                }
            }
            if missing {
                let mut eligible = slots.iter().copied().filter(|slot| {
                    self.scopes.slot_paths.get(*slot).is_some_and(|paths| {
                        paths.iter().any(|p| p.owner == c.id.0)
                            && paths
                                .iter()
                                .filter(|p| p.owner == c.id.0)
                                .all(|path| placed_at(spec.placement, &path.roles))
                    })
                });
                // Ambiguous slots remain a joint constraint on this instance. At the
                // call site all filled slots and the remaining fallbacks are checked together.
                if let Some(first) = eligible.next() {
                    if eligible.next().is_none() {
                        self.scopes
                            .slot_required_roles
                            .entry(first.clone())
                            .or_default()
                            .insert(key);
                    }
                    missing = false;
                }
            }
            let too_many = spec.max_count.is_some_and(|m| {
                if m == 1 {
                    hi > 1
                } else {
                    hi != u32::MAX && hi > u32::from(m)
                }
            });
            if missing || too_many {
                self.r.error_owner(
                    self.owner,
                    "E205",
                    format!(
                        "invalid @wire cardinality for {}::{} ({lo}..{hi}){}",
                        c.name,
                        spec.nominal,
                        if missing {
                            format!(": `{}` requires part `{}` via @wire", c.tag, spec.name)
                        } else {
                            String::new()
                        }
                    ),
                );
                self.r
                    .diagnostics
                    .last_mut()
                    .unwrap()
                    .related_spans
                    .set_wire_failure(if missing {
                        WireFailure::Missing(spec.wire, lo)
                    } else {
                        WireFailure::Duplicate(spec.wire, hi)
                    });
            }
        }
    }
}
pub(super) fn validate<'a>(
    r: &mut HirResolver<'a>,
    owner: OwnerId,
    b: &'a BodyHir,
    root: Option<NodeId>,
    exclusive_roots: &'a BTreeSet<NodeId>,
    wraps: Option<&WrappedControllerSummary>,
    (slot_wires, slot_contracts): (&BTreeMap<NodeId, String>, &BTreeMap<String, SlotAcc>),
) -> (
    BTreeSet<String>,
    ScopeContract,
    BTreeMap<String, RetainedCardinality>,
) {
    let mut tree = Tree::default();
    if let Some(w) = wraps {
        if r.universe.protocol(owner.file, &w.path).is_some() {
            tree.protocol = Some(w.path.clone());
        }
        let rest = w.path.strip_prefix("headless::").unwrap_or_default();
        let ctrl = CONTROLLERS
            .iter()
            .find(|c| Some(c.name) == rest.split("::").next());
        let segments = w.path.split("::").count();
        if segments >= 3 && (rest.is_empty() || ctrl.is_none() || w.wire_role.is_none()) {
            r.error_owner(
                owner,
                "E205",
                format!("unknown controller or role {}", w.path),
            );
        }
        tree.controller = ctrl;
    }
    let atoms = crate::collect_btree_map(
        b.caps()
            .values()
            .iter()
            .flat_map(|c| c.exclusions.get(b.names()).unwrap_or_default())
            .filter_map(|s| b.text(*s))
            .chain(
                b.nodes()
                    .values()
                    .iter()
                    .filter_map(|node| r.universe.resolve(owner.file, &nominal_name(b, node.tag)?))
                    .filter_map(|s| r.universe.component_contract(s.owner))
                    .flat_map(|c| c.root_exclusions.iter().map(String::as_str)),
            )
            .flat_map(|k| std::iter::once(k).chain(crate::sema::root_keys(k)))
            .filter_map(|k| {
                let caps = crate::sema::root_caps(k);
                (caps != 0).then(|| (k.into(), caps))
            }),
    );
    let body_exclusions = b
        .attrs()
        .values()
        .iter()
        .filter_map(|attr| match *attr {
            HirAttr::Spread(SpreadCaps::Explicit(slice)) => Some(slice),
            _ => None,
        })
        .flat_map(|slice| slice.get(b.caps().values()).unwrap_or_default())
        .flat_map(|cap| cap.exclusions.get(b.names()).unwrap_or_default())
        .filter_map(|s| b.text(*s))
        .flat_map(|k| std::iter::once(k).chain(crate::sema::root_keys(k)))
        .filter(|k| crate::sema::root_caps(k) != 0)
        .map(str::to_owned)
        .collect();
    let mut check = Check {
        r,
        owner,
        b,
        root,
        exclusive_roots,
        slot_wires,
        slot_contracts,
        root_wire: wraps.and_then(|w| w.wire_role),
        atoms,
        body_exclusions,
        grant: Counts::default(),
        scopes: Default::default(),
        handles: Default::default(),
        reads: Vec::new(),
        has_reads: b.exprs().iter().any(|(id, expr)| {
            b.state_receiver(id).is_some()
                || matches!(expr, HirExpr::Ident(s) if b.text(*s) == Some("container"))
        }),
    };
    if let Some(caps) = b.params().values().iter().find_map(|p| p.caps) {
        check.grant = check.caps(caps, false);
    }
    let controller = tree.controller;
    let counts = check.walk(b.root().fields, tree);
    if let Some(p) = wraps.and_then(|w| check.r.universe.protocol(owner.file, &w.path)) {
        for role in p.roles() {
            let path = format!("{}::{}::{}", p.namespace(), p.controller(), role.name());
            let (lo, hi) = counts
                .sites
                .get(&Site::Custom(path.clone()))
                .copied()
                .unwrap_or_default();
            if !role.accepts_range(lo, hi) {
                check.r.error_owner(
                    owner,
                    "E205",
                    format!("invalid @wire cardinality for {path} ({lo}..{hi})"),
                );
            }
        }
    }
    let owns_controller = controller.is_some() && wraps.is_some_and(|w| w.wire_role.is_none());
    if let Some(ctrl) = controller
        && owns_controller
    {
        for (site, &range) in &counts.sites {
            if let Site::Role(controller, role) = *site {
                check
                    .scopes
                    .controller_roles
                    .insert((controller, role), range);
            }
        }
        check.check_counts(ctrl, &counts, false);
    } else {
        for (site, &range) in &counts.sites {
            match *site {
                Site::Role(ctrl_id, role_id) => {
                    check.scopes.wire_roles.insert((ctrl_id, role_id), range);
                }
                Site::Custom(_) | Site::Slot(_) | Site::Fill(..) | Site::Prop(..) => {}
            }
        }
    }
    if check.grant.props.values().any(|p| p.total.1 > 1)
        || counts
            .props
            .iter()
            .any(|(k, p)| p.total.1 > 1 || !check.grant.props.contains_key(k))
    {
        check
            .r
            .error_owner(owner, "E411", "overlapping or undeclared root partition");
    }
    if let Some(missing) = check
        .grant
        .props
        .keys()
        .find(|k| counts.prop_count(k).0 == 0)
    {
        check.r.error_owner(
            owner,
            "E411",
            format!("missing root partition {missing:?} on a control-flow path"),
        );
    }
    let mut private_handles = None;
    for (e, receiver, portal, branch) in check.reads {
        let StateReceiver::Handle(s) = receiver else {
            continue;
        };
        let Some(HirExpr::Field { field, .. }) = b.exprs().get(e) else {
            continue;
        };
        let k = b.text(*field).unwrap_or_default();
        let target = check.handles.get(b.text(s).unwrap_or_default());
        if target.and_then(|site| site.node).is_some_and(|id| {
            super::resolve_handle_output(
                check.r.universe,
                owner.file,
                b,
                id,
                wraps.map(|w| (root, w.path.as_str())),
                k,
            )
            .is_some()
        }) {
            continue;
        }
        if target.is_none() {
            let name = b.text(s).unwrap_or_default();
            let private = private_handles
                .get_or_insert_with(|| {
                    let mut names = std::collections::HashSet::new();
                    let mut visited = std::collections::HashSet::new();
                    for node in b.nodes().values() {
                        let Some(tag) = nominal_name(b, node.tag) else {
                            continue;
                        };
                        let Some(child) = check
                            .r
                            .universe
                            .resolve(owner.file, &tag)
                            .filter(|s| s.kind == ItemKind::Component)
                        else {
                            continue;
                        };
                        if visited.insert(child.owner)
                            && let Some((_, _, body)) = check.r.universe.body(child.owner)
                        {
                            names.extend(body.nodes().values().iter().filter_map(|node| {
                                let HirExpr::HandleRef(h) = body.exprs().get(node.handle?)? else {
                                    return None;
                                };
                                body.text(*h)
                            }));
                        }
                    }
                    names
                })
                .contains(name);
            if private {
                check.r.error_at_with_help(
                    owner,
                    e,
                    "E310",
                    format!("state handle &{name} is private to another component"),
                    Some("Use a local slot handle or a shared @state_scope(name)."),
                );
            } else {
                check.r.error_at_with_help(
                    owner,
                    e,
                    "E202",
                    format!("unknown state handle &{name}"),
                    Some("Declare the handle on a sibling or ancestor in the same component."),
                );
            }
        } else if crate::sema::lut::pseudo::<u32>(k).is_some() {
            if target.is_some_and(|site| !site.unique_root) {
                check.r.error_at_with_help(
                    owner,
                    e,
                    "E310",
                    "state handle requires exactly one component root",
                    Some("Wrap the component body in one unconditional entity node."),
                );
            } else if target
                .is_some_and(|site| site.portal != portal || !branch.starts_with(&site.branch))
            {
                check.r.error_at_with_help(
                    owner,
                    e,
                    "E310",
                    "state handle is outside this portal, branch or iteration", Some("Declare the handle on an unconditional sibling or ancestor in the same portal."),
                );
            }
        } else {
            check
                .r
                .error_at(owner, e, "E205", format!("unknown handle state {k}"));
        }
    }
    let excluded = check
        .atoms
        .keys()
        .filter(|k| {
            !check
                .grant
                .props
                .keys()
                .any(|site| matches!(site, Site::Prop(_, name) if name == *k))
        })
        .cloned()
        .collect();
    (excluded, check.scopes, counts.projections)
}
