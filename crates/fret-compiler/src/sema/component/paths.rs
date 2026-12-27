//! Path-sensitive ownership of forwarded properties, wire endpoints and state reads.
use super::structure::node_items;
use super::*;
use crate::hir::{
    SpreadCaps, StateReceiver,
    wire_table::{CONTROLLERS, Cardinality, ControllerSpec, Placement},
};

pub(in crate::sema) fn state_receiver(b: &BodyHir, id: ExprId) -> Option<StateReceiver> {
    if let Some(r) = b.state_receiver(id) {
        return Some(r);
    }
    // Accept the dotted nominal spelling alongside scope::Name.state.
    let HirExpr::Field {
        base,
        optional: false,
        ..
    } = *b.exprs().get(id)?
    else {
        return None;
    };
    let HirExpr::Field {
        base,
        field,
        optional: false,
    } = *b.exprs().get(base)?
    else {
        return None;
    };
    (body_path_string(b, base).as_deref() == Some("scope")).then_some(StateReceiver::Scope(field))
}

// Every capability has a residual partition and one atom per explicitly excluded
// property. This keeps coverage independent of the size of the property catalog.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Site {
    Prop(u8, String),
    Role(u8),
}
#[derive(Default)]
struct Counts(BTreeMap<Site, (u32, u32)>);
impl Counts {
    fn add(&mut self, k: Site) {
        let n = self.0.entry(k).or_default();
        n.0 += 1;
        n.1 += 1;
    }
    fn merge(&mut self, other: Self, alternative: bool) {
        if alternative {
            for (k, n) in &mut self.0 {
                if !other.0.contains_key(k) {
                    n.0 = 0;
                }
            }
        }
        for (key, (lo, hi)) in other.0 {
            let n = self.0.entry(key).or_default();
            *n = if alternative {
                (n.0.min(lo), n.1.max(hi))
            } else {
                (n.0.saturating_add(lo), n.1.saturating_add(hi))
            };
        }
    }
}
#[derive(Clone, Default)]
struct Tree {
    portal: Option<NodeId>,
    providers: BTreeSet<String>,
    roles: Vec<Option<&'static str>>,
    controller: Option<&'static ControllerSpec>,
    fill: Option<(OwnerId, NodeId)>,
}
impl Tree {
    fn portal(&mut self, node: NodeId) {
        self.portal = Some(node);
        self.providers.clear();
    }
    fn fill(&mut self, c: &ComponentContract, name: &str, id: NodeId) {
        if c.state_scopes.portal_slots.contains(name) {
            self.portal(id);
        }
        if let Some(names) = c.state_scopes.at_slots.get(name) {
            self.providers.extend(names.iter().cloned());
        }
    }
}
struct Check<'a, 'b> {
    r: &'b mut HirResolver<'a>,
    owner: OwnerId,
    b: &'a BodyHir,
    root: Option<NodeId>,
    atoms: BTreeMap<String, u8>,
    grant: Counts,
    scopes: ScopeContract,
    handles: BTreeMap<String, (Option<NodeId>, Option<OwnerId>)>,
    reads: Vec<(ExprId, StateReceiver, Option<NodeId>)>,
    has_reads: bool,
}
impl Check<'_, '_> {
    fn caps(&mut self, caps: crate::hir::Slice<crate::hir::CapRef>) -> Counts {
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
            }
            for bit in (0..8).map(|i| 1u8 << i).filter(|bit| bit & mask != 0) {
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
                format!("state_scope {name} crosses @portal"),
            );
        } else {
            self.scopes.required.insert(name.to_owned());
        }
    }
    fn read(&mut self, e: ExprId, t: &Tree) {
        if !self.has_reads {
            return;
        }
        let b = self.b;
        crate::sema::expr::visit_expr(b, e, |id, _| {
            match state_receiver(b, id) {
                Some(StateReceiver::Scope(s)) => self.need(b.text(s).unwrap_or_default(), t),
                Some(r) => self.reads.push((id, r, t.portal)),
                _ => {}
            }
            false
        });
    }
    fn slot(&mut self, k: &str, t: &Tree) {
        self.scopes
            .at_slots
            .entry(k.to_owned())
            .and_modify(|p| p.retain(|n| t.providers.contains(n)))
            .or_insert_with(|| t.providers.clone());
        if t.portal.is_some() {
            self.scopes.portal_slots.insert(k.into());
        }
    }
    fn block(&mut self, block: Block, t: &Tree) -> Counts {
        let mut counts = Counts::default();
        let b = self.b;
        for s in b.block(block).unwrap_or_default() {
            let mut filled;
            let t = if let Some((o, n)) = t.fill
                && let Some(c) = self.r.universe.component_contract(o)
            {
                filled = t.clone();
                filled.fill = None;
                let key = match *s {
                    HirStmt::Control(Control::Fill(_), a) => {
                        b.block(a).unwrap_or_default().iter().find_map(|s| {
                            if let HirStmt::Label(k) = *s {
                                b.text(k)
                            } else {
                                None
                            }
                        })
                    }
                    HirStmt::Forward(id) => b
                        .forwards()
                        .get(id)
                        .and_then(|f| f.inner)
                        .and_then(|k| b.text(k)),
                    HirStmt::Control(Control::ExportGroup(_) | Control::Scope, _) => {
                        filled.fill = t.fill;
                        None
                    }
                    _ => None,
                };
                if filled.fill.is_none()
                    && (is_flow_stmt(*s)
                        || matches!(
                            s,
                            HirStmt::Control(Control::Fill(_), _) | HirStmt::Forward(_)
                        ))
                {
                    filled.fill(c, key.unwrap_or_default(), n);
                }
                &filled
            } else {
                t
            };
            let next = match *s {
                HirStmt::Node(n) => self.node(n, t.clone()),
                HirStmt::Control(kind @ (Control::If | Control::Match), a) => {
                    let mut alternatives = None::<Counts>;
                    let mut condition = kind == Control::If;
                    let mut has_else = kind == Control::Match;
                    for item in b.block(a).unwrap_or_default() {
                        let arm = match *item {
                            HirStmt::Control(Control::Scope | Control::Arm, arm) => arm,
                            HirStmt::Control(Control::Else, arm) => {
                                has_else = true;
                                arm
                            }
                            HirStmt::Expr(e) => {
                                self.read(e, t);
                                continue;
                            }
                            _ => continue,
                        };
                        let items = self.block(arm, t);
                        if condition {
                            condition = false;
                            continue;
                        }
                        if let Some(prev) = &mut alternatives {
                            prev.merge(items, true)
                        } else {
                            alternatives = Some(items)
                        }
                    }
                    let mut set = alternatives.unwrap_or_default();
                    if !has_else {
                        set.merge(Counts::default(), true);
                    }
                    set
                }
                HirStmt::Control(Control::For, inner) => {
                    let mut c = self.block(inner, t);
                    for (k, bounds) in &mut c.0 {
                        if matches!(k, Site::Prop(..)) {
                            *bounds = (0, u32::MAX);
                        } else {
                            bounds.1 = u32::MAX;
                        }
                    }
                    c
                }
                HirStmt::Control(_, inner)
                | HirStmt::Declare(_, inner)
                | HirStmt::Motion(_, inner)
                | HirStmt::ValueArm(inner) => self.block(inner, t),
                HirStmt::Slot(id) => {
                    let Some(slot) = b.slots().get(id) else {
                        continue;
                    };
                    self.slot(slot.name.and_then(|k| b.text(k)).unwrap_or_default(), t);
                    self.block(slot.contract, t)
                }
                HirStmt::Forward(id) => {
                    if let Some(f) = b.forwards().get(id)
                        && f.kind == ForwardKind::Slot
                    {
                        self.slot(
                            f.effective_outer
                                .and_then(|s| b.text(s))
                                .unwrap_or_default(),
                            t,
                        );
                    }
                    continue;
                }
                HirStmt::Expr(e) => {
                    self.read(e, t);
                    continue;
                }
                HirStmt::Attr(a) => {
                    match b.attrs().get(a) {
                        Some(HirAttr::Property(_, e)) => self.read(*e, t),
                        Some(HirAttr::Binding(_, _, bl)) => {
                            self.block(*bl, t);
                        }
                        _ => {}
                    }
                    continue;
                }
                HirStmt::Attach(a) => {
                    if let Some(att) = b.attachments().get(a) {
                        for arg in att.args.get(b.args()).unwrap_or_default() {
                            if let HirArg::Value(e) | HirArg::Named(_, e) = *arg {
                                self.read(e, t);
                            }
                        }
                    }
                    continue;
                }
                HirStmt::Rule(id) => {
                    if let Some(r) = b.rules().get(id) {
                        self.read(r.condition, t);
                        self.block(r.effects, t);
                        for branch in r.branches.get(b.branches().values()).unwrap_or_default() {
                            if let Some(e) = branch.condition {
                                self.read(e, t);
                            }
                            self.block(branch.effects, t);
                        }
                    }
                    continue;
                }
                HirStmt::SkinMatch(id) => {
                    if let Some(m) = b.skin_matches().get(id) {
                        self.read(m.input, t);
                        self.block(m.arms, t);
                    }
                    continue;
                }
                _ => continue,
            };
            counts.merge(next, false);
        }
        counts
    }

    fn node(&mut self, id: NodeId, mut t: Tree) -> Counts {
        let b = self.b;
        let mut counts = Counts::default();
        let Some(node) = b.nodes().get(id) else {
            return counts;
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
        if let Some(HirExpr::HandleRef(s)) = node.handle.and_then(|e| b.exprs().get(e)) {
            self.handles.insert(
                b.text(*s).unwrap_or_default().into(),
                (t.portal, c.map(|c| c.owner)),
            );
        }
        let mut wire = c.and_then(|c| c.wraps.as_ref()?.wire_role);
        for stmt in node_items(b, node) {
            match stmt {
                HirStmt::StateScope(s) => {
                    let n = b.text(s).unwrap_or_default();
                    if !t.providers.insert(n.to_owned()) {
                        self.r
                            .error_at(self.owner, id, "E207", "duplicate active state_scope");
                    }
                    self.scopes.provided.insert(n.into());
                }
                HirStmt::Attach(a) => {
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
                    // A named parameter may explicitly carry a property omitted
                    // from the bulk forwarding site (for example pad: pad).
                    if let Some(&HirAttr::Property(Some(key), value)) = b.attrs().get(a)
                        && let Some(name) = b.text(key)
                        && self.atoms.contains_key(name)
                        && body_path_string(b, unwrap_group(b, value)).as_deref() == Some(name)
                        && b.params()
                            .values()
                            .iter()
                            .any(|p| b.text(p.name) == Some(name))
                    {
                        for site in self.grant.0.keys() {
                            if matches!(site, Site::Prop(_, k) if k == name) {
                                counts.add(site.clone());
                            }
                        }
                    }
                    if let Some(HirAttr::Spread(caps)) = b.attrs().get(a) {
                        match *caps {
                            SpreadCaps::Whole => {
                                if self.root != Some(id) || self.grant.0.is_empty() {
                                    self.r.error_at(
                                        self.owner,
                                        id,
                                        "E411",
                                        "whole root spread requires a declared unique root",
                                    );
                                }
                                for k in self.grant.0.keys() {
                                    counts.add(k.clone());
                                }
                            }
                            SpreadCaps::Explicit(slice) => {
                                let parts = self.caps(slice);
                                if let Some(c) = c
                                    && parts.0.keys().any(|k| match k {
                                        Site::Prop(bit, name) => {
                                            bit & !c.root_capability_mask.unwrap_or_default() != 0
                                                || c.root_exclusions.contains(name)
                                        }
                                        Site::Role(_) => false,
                                    })
                                {
                                    self.r.error_at(
                                        self.owner,
                                        id,
                                        "E412",
                                        "partition exceeds child root grant",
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
        let mut role = None;
        if let Some(w) = wire
            && let Some(spec) = w.spec()
        {
            role = Some(spec.name);
            let direct = t.roles.len() == 1;
            let placed = match spec.placement {
                Placement::DirectChild => direct,
                Placement::Descendant => true,
                Placement::DescendantOf(k) => t.roles.contains(&Some(k)),
                Placement::DirectChildOrChildOf(k) => direct || t.roles.last() == Some(&Some(k)),
            };
            if t.controller.is_none_or(|c| c.id != w.controller) || !placed {
                self.r.error_at(
                    self.owner,
                    id,
                    "E205",
                    format!("wrong owner or placement for @wire {}", spec.nominal),
                );
            }
            counts.add(Site::Role(w.role.0));
        }
        if let Some(c) = c {
            for n in &c.state_scopes.required {
                self.need(n, &t);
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
                    .find(|c| Some(c.name) == tag.strip_prefix("headless::"))
            });
        if let Some(ctrl) = nested {
            t.controller = Some(ctrl);
            t.roles.clear();
        }
        t.roles.push(role);
        let mut children = self.block(node.children, &t);
        if let Some(ctrl) = nested {
            self.check_counts(ctrl, &children);
            children.0.retain(|k, _| matches!(k, Site::Prop(..)));
        }
        counts.merge(children, false);
        counts
    }
    fn check_counts(&mut self, c: &ControllerSpec, counts: &Counts) {
        // Legacy part-wired controllers are validated by the Freeze A path.
        if !counts.0.keys().any(|k| matches!(k, Site::Role(_))) {
            return;
        }
        for spec in c.roles {
            let (lo, hi) = counts
                .0
                .get(&Site::Role(spec.wire.role.0))
                .copied()
                .unwrap_or_default();
            if (lo == 0 && matches!(spec.cardinality, Cardinality::One | Cardinality::OneOrMore))
                || spec.max_count.is_some_and(|m| hi > u32::from(m))
            {
                self.r.error_owner(
                    self.owner,
                    "E205",
                    format!(
                        "invalid @wire cardinality for {}::{} ({lo}..{hi})",
                        c.name, spec.nominal
                    ),
                );
            }
        }
    }
}
pub(super) fn validate<'a>(
    r: &mut HirResolver<'a>,
    owner: OwnerId,
    b: &'a BodyHir,
    root: Option<NodeId>,
    wraps: Option<&WrappedControllerSummary>,
) -> (BTreeSet<String>, ScopeContract) {
    let mut tree = Tree::default();
    if let Some(w) = wraps
        && let Some(rest) = w.path.strip_prefix("headless::")
    {
        let ctrl = CONTROLLERS
            .iter()
            .find(|c| Some(c.name) == rest.split("::").next());
        // Host-only kits still declare two-segment wrappers in Freeze A. They
        // are not controller IDs and can never acquire a wire endpoint.
        let host = matches!(
            rest,
            "TextInput"
                | "TextArea"
                | "Calendar"
                | "ColorPicker"
                | "DataGrid"
                | "DataTable"
                | "DatePicker"
                | "DateField"
                | "DateTimePicker"
                | "DevToolsPanel"
                | "DevToolsElement"
                | "GameCombatFeed"
                | "GameCompassTape"
                | "GameDamageNumbers"
                | "GameResourceBar"
                | "GameThreatRing"
                | "GameWorldMarkers"
                | "GraphCanvas"
                | "TimelineCurveEditor"
                | "TimelineDopeSheet"
                | "TimePicker"
        ) || root
            .and_then(|id| b.nodes().get(id))
            .and_then(|n| nominal_name(b, n.tag))
            .is_some_and(|tag| crate::catalog::wrapper_declares_tag(&w.path, &tag));
        if rest.contains("::") && w.wire_role.is_none() || ctrl.is_none() && !host {
            r.error_owner(
                owner,
                "E205",
                format!("unknown controller or role {}", w.path),
            );
        }
        tree.controller = ctrl;
    }
    let atoms = b
        .caps()
        .values()
        .iter()
        .flat_map(|c| c.exclusions.get(b.names()).unwrap_or_default())
        .filter_map(|s| b.text(*s))
        .map(|k| (k.into(), crate::sema::property_caps_hir(b, k, None)))
        .collect();
    let mut check = Check {
        r,
        owner,
        b,
        root,
        atoms,
        grant: Counts::default(),
        scopes: Default::default(),
        handles: Default::default(),
        reads: Vec::new(),
        has_reads: b
            .exprs()
            .iter()
            .any(|(id, _)| state_receiver(b, id).is_some()),
    };
    if let Some(caps) = b.params().values().iter().find_map(|p| p.caps) {
        check.grant = check.caps(caps);
    }
    let counts = check.block(b.root().fields, &tree);
    if let Some(ctrl) = tree.controller
        && wraps.is_some_and(|w| w.wire_role.is_none())
    {
        check.check_counts(ctrl, &counts);
    }
    if check.grant.0.values().any(|n| n.1 > 1)
        || counts.0.iter().any(|(k, n)| {
            matches!(k, Site::Prop(..)) && (n.1 > 1 || !check.grant.0.contains_key(k))
        })
    {
        check
            .r
            .error_owner(owner, "E411", "overlapping or undeclared root partition");
    }
    if let Some(missing) = check
        .grant
        .0
        .keys()
        .find(|k| counts.0.get(k).is_none_or(|n| n.0 == 0))
    {
        check.r.error_owner(
            owner,
            "E411",
            format!("missing root partition {missing:?} on a control-flow path"),
        );
    }
    for (e, receiver, portal) in check.reads {
        let StateReceiver::Handle(s) = receiver else {
            continue;
        };
        let Some(HirExpr::Field { field, .. }) = b.exprs().get(e) else {
            continue;
        };
        let k = b.text(*field).unwrap_or_default();
        let target = check.handles.get(b.text(s).unwrap_or_default());
        if target.is_some_and(|(_, o)| {
            o.and_then(|o| check.r.universe.component_contract(o))
                .is_some_and(|c| c.outputs.contains_key(k))
        }) {
            continue;
        }
        if target.is_none() {
            check.r.error_at(owner, e, "E202", "unknown state handle");
        } else if crate::sema::lut::pseudo::<u32>(k).is_some() {
            if target.is_some_and(|(p, _)| *p != portal) {
                check
                    .r
                    .error_at(owner, e, "E310", "state handle crosses @portal");
            }
        } else if !b.nodes().iter().any(|(id, n)| {
            if n.handle.and_then(|e| b.exprs().get(e)) != Some(&HirExpr::HandleRef(s)) {
                return false;
            }
            let tag = nominal_name(b, n.tag).unwrap_or_default();
            let controller = wraps
                .filter(|_| root == Some(id))
                .map_or(tag.as_str(), |w| w.path.as_str());
            crate::model::nodes::Controller::for_tag(controller)
                .and_then(|c| c.output_type(k))
                .is_some()
                || check.r.universe.control(owner.file, &tag).is_some()
        }) {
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
                .0
                .keys()
                .any(|site| matches!(site,Site::Prop(_,name) if name==*k))
        })
        .cloned()
        .collect();
    (excluded, check.scopes)
}
