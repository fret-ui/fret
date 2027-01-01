//! Project arena type identities and controller contracts into the host ABI.
use super::*;
use sema::{TypeArena, TypeId, TypeKind, types::NominalKind};

#[derive(Clone, Debug)]
pub(super) struct MaxDepthBound {
    pub limit: u16,
    pub binder: Option<String>,
}

// Component calls allocate slots in depth-first order. Retain only the caller's
// traversal state and the information needed to link a completed callee.
struct LayoutPlan<'a> {
    body: &'a BodyHir,
    scope: &'a sema::ModuleScope,
    rank: usize,
    local_count: u16,
    forwarded: u16,
    steps: std::vec::IntoIter<(Step, u16)>,
}
struct LayoutCall<'a> {
    key: InstanceKey,
    node: NodeId,
    relays: Vec<(ForwardKind, &'a str, &'a str)>,
    fresh: bool,
    pending: u16,
    start: u16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DepthVal {
    Bool(bool),
    Int(i64),
}

fn eval_depth_expr(
    b: &BodyHir,
    id: ExprId,
    binder: Option<&str>,
    remaining: i64,
) -> Option<DepthVal> {
    use DepthVal::{Bool, Int};
    crate::hir::worklist::fold_ops(
        b,
        id,
        |expr| match expr {
            HirExpr::Ident(k) if binder.is_some_and(|n| b.text(k) == Some(n)) => {
                Some(Int(remaining))
            }
            HirExpr::Literal(Literal::Bool(v)) => Some(Bool(v)),
            HirExpr::Literal(Literal::Int(k)) => {
                Some(Int(b.text(k)?.replace('_', "").parse::<i64>().ok()?))
            }
            _ => None,
        },
        |op, value| match (op, value) {
            (UnaryOp::Not, Bool(v)) => Some(Bool(!v)),
            (UnaryOp::Negate, Int(v)) => Some(Int(v.checked_neg()?)),
            _ => None,
        },
        |op, left| {
            matches!(
                (op, left),
                (_, None) | (BinaryOp::And, Some(Bool(false))) | (BinaryOp::Or, Some(Bool(true)))
            )
        },
        |op, left, right| {
            Some(match (op, left?, right?) {
                (BinaryOp::Equal, a, c)
                    if std::mem::discriminant(&a) == std::mem::discriminant(&c) =>
                {
                    Bool(a == c)
                }
                (BinaryOp::NotEqual, a, c)
                    if std::mem::discriminant(&a) == std::mem::discriminant(&c) =>
                {
                    Bool(a != c)
                }
                (BinaryOp::And, Bool(a), Bool(c)) => Bool(a && c),
                (BinaryOp::Or, Bool(a), Bool(c)) => Bool(a || c),
                (BinaryOp::Less, Int(a), Int(c)) => Bool(a < c),
                (BinaryOp::LessEqual, Int(a), Int(c)) => Bool(a <= c),
                (BinaryOp::Greater, Int(a), Int(c)) => Bool(a > c),
                (BinaryOp::GreaterEqual, Int(a), Int(c)) => Bool(a >= c),
                (BinaryOp::Add, Int(a), Int(c)) => Int(a.checked_add(c)?),
                (BinaryOp::Subtract, Int(a), Int(c)) => Int(a.checked_sub(c)?),
                (BinaryOp::Multiply, Int(a), Int(c)) => Int(a.checked_mul(c)?),
                (BinaryOp::Remainder, Int(a), Int(c)) => Int(a.checked_rem(c)?),
                _ => return None,
            })
        },
    )
}

fn pattern_binds(b: &BodyHir, block: Block, binder: &str) -> bool {
    b.block(block).unwrap_or_default().iter().any(|stmt| {
        let HirStmt::Pattern(p) = *stmt else {
            return false;
        };
        matches!(b.patterns().get(p), Some(HirPattern::Bind(k)) if b.text(*k) == Some(binder))
    })
}

fn stmt_shadows_binder(b: &BodyHir, stmt: HirStmt, binder: &str) -> bool {
    match stmt {
        HirStmt::Declare(
            Declaration::Let | Declaration::State | Declaration::Computed | Declaration::Output,
            block,
        ) => {
            if records::target(b, block).as_deref() == Some(binder) {
                return true;
            }
            pattern_binds(b, block, binder)
        }
        HirStmt::Control(Control::Consume(_), block) => projection::channel(b, block)
            .is_some_and(|(name, local, _)| local.as_deref().unwrap_or(&name) == binder),
        _ => false,
    }
}

/// Walk the component body in lexical order to statically evaluate every `@max_depth`
/// `if` condition at `remaining`, respecting lexical shadowing of `binder`.
pub(super) fn eval_depth_ifs(
    b: &BodyHir,
    binder: Option<&str>,
    remaining: i64,
) -> HashMap<Block, bool> {
    let mut out = HashMap::new();
    let Some(root) = sema::component::component_body_block(b) else {
        return out;
    };
    let mut work = vec![(b.block(root).unwrap_or_default(), binder)];
    while let Some((items, mut active)) = work.pop() {
        let Some((&stmt, rest)) = items.split_first() else {
            continue;
        };
        if let Some(name) = active
            && stmt_shadows_binder(b, stmt, name)
        {
            active = None;
        }
        if !rest.is_empty() {
            work.push((rest, active));
        }
        let mut descend = |block, scope| work.push((b.block(block).unwrap_or_default(), scope));
        match stmt {
            HirStmt::Control(Control::If, if_block) => {
                let stmts = b.block(if_block).unwrap_or_default();
                let mut scopes = stmts.iter().filter_map(|s| match *s {
                    HirStmt::Control(Control::Scope | Control::Handler, inner) => Some(inner),
                    _ => None,
                });
                let cond_scope = scopes.next();
                let then_scope = scopes.next();
                let mut then_active = active;
                let mut evaluated = None;
                if let Some(cs) = cond_scope {
                    match b.block(cs).unwrap_or_default() {
                        [HirStmt::Expr(e)] => {
                            if let Some(DepthVal::Bool(val)) =
                                eval_depth_expr(b, *e, active, remaining)
                            {
                                evaluated = Some(val);
                                out.insert(if_block, val);
                            }
                        }
                        [HirStmt::Control(Control::IfLet, let_block)] => {
                            if let Some(name) = active
                                && pattern_binds(b, *let_block, name)
                            {
                                then_active = None;
                            }
                        }
                        _ => {}
                    }
                }
                if evaluated != Some(true) {
                    for &s in stmts.iter().rev() {
                        if let HirStmt::Control(Control::Else, else_block) = s {
                            descend(else_block, active);
                        }
                    }
                }
                if evaluated != Some(false)
                    && let Some(ts) = then_scope
                {
                    descend(ts, then_active);
                }
            }
            HirStmt::Control(Control::For, for_block) => {
                let mut body_active = active;
                if let Some(name) = active
                    && pattern_binds(b, for_block, name)
                {
                    body_active = None;
                }
                for &s in b.block(for_block).unwrap_or_default().iter().rev() {
                    if let HirStmt::Control(Control::Scope, inner) = s {
                        descend(inner, body_active);
                    }
                }
            }
            HirStmt::Control(Control::Fill(_), fill_block) => {
                let mut body_active = active;
                if let Some(name) = active {
                    for &s in b.block(fill_block).unwrap_or_default() {
                        if let HirStmt::Control(Control::Bind(_), args) = s
                            && b.block(args).unwrap_or_default().iter().any(
                                |a| matches!(*a, HirStmt::Binder(k) if b.text(k) == Some(name)),
                            )
                        {
                            body_active = None;
                        }
                    }
                }
                for &s in b.block(fill_block).unwrap_or_default().iter().rev() {
                    if let HirStmt::Control(Control::Scope, inner) = s {
                        descend(inner, body_active);
                    }
                }
            }
            HirStmt::Control(_, inner) | HirStmt::ValueArm(inner) => {
                descend(inner, active);
            }
            HirStmt::Node(n) => {
                if let Some(node) = b.nodes().get(n) {
                    descend(node.children, active);
                }
            }
            HirStmt::Slot(id) => {
                if let Some(slot) = b.slots().get(id) {
                    descend(slot.contract, active);
                }
            }
            HirStmt::Forward(h) => {
                if let Some(f) = b.forwards().get(h) {
                    descend(f.payload, active);
                }
            }
            _ => {}
        }
    }
    out
}

impl Image {
    pub(super) fn analyze_recursion(
        &mut self,
        i: &Inputs,
        r: &HirResolver<'_>,
        all: &[OwnerId],
    ) -> Result<()> {
        let mut graph: BTreeMap<OwnerId, BTreeSet<OwnerId>> = BTreeMap::new();
        for &origin in all {
            if origin.local.kind != ItemKind::Component {
                continue;
            }
            let Some((_, _, b)) = r.universe.body(origin) else {
                continue;
            };
            let fields = b.block(b.root().fields).unwrap_or_default();
            if let Some(depth_block) = fields.iter().find_map(|s| match *s {
                HirStmt::Declare(Declaration::MaxDepth, block) => Some(block),
                _ => None,
            }) {
                let stmts = b.block(depth_block).ok_or(INVALID)?;
                let limit = stmts
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Modifier(k) => b.text(k)?.parse::<u16>().ok(),
                        _ => None,
                    })
                    .ok_or(INVALID)?;
                if !(1..=8).contains(&limit) {
                    return Err(CAP);
                }
                let binder = stmts.iter().find_map(|s| match *s {
                    HirStmt::Binder(k) => b.text(k).map(str::to_owned),
                    _ => None,
                });
                self.max_depths
                    .insert(origin, MaxDepthBound { limit, binder });
            }
            let scope = i.scopes.get(&origin.file).ok_or(INVALID)?;
            let mut edges = BTreeSet::new();
            for node in b.nodes().values() {
                if let Some(tag) = sema::nominal_name(b, node.tag)
                    && let Some(sym) = scope.resolve(&tag)
                    && sym.kind == ItemKind::Component
                {
                    edges.insert(sym.owner);
                }
            }
            graph.insert(origin, edges);
        }
        if self.max_depths.is_empty() {
            return Ok(());
        }
        for group in sema::component::kosaraju_sccs(&graph) {
            let Some(&first) = group.first() else {
                continue;
            };
            let cyclic = group.len() > 1
                || graph
                    .get(&first)
                    .is_some_and(|edges| edges.contains(&first));
            if !cyclic || !group.iter().all(|site| self.max_depths.contains_key(site)) {
                continue;
            }
            for &site in &group {
                self.recursion_groups.insert(site, first);
            }
        }
        Ok(())
    }

    pub(super) fn same_recursion_group(&self, a: OwnerId, b: OwnerId) -> bool {
        self.recursion_groups
            .get(&a)
            .is_some_and(|g| Some(g) == self.recursion_groups.get(&b))
    }

    pub(super) fn project(
        &mut self,
        i: &Inputs,
        arena: &TypeArena,
        id: TypeId,
        depth: usize,
    ) -> Result<u16> {
        if let Some(&ty) = self.projected.get(&id) {
            return Ok(ty);
        }
        crate::hir::worklist::run(self, (id, depth), async |mut frame, (id, depth)| {
            if let Some(&ty) = frame.projected.get(&id) {
                return Ok(ty);
            }
            if depth >= 128 {
                return Err(CAP);
            }
            let ty = match arena.get(id) {
                TypeKind::Primitive(p) => p.abi(),
                TypeKind::TypeParam {
                    owner,
                    position,
                    name,
                } if frame.interface_origins.is_some() => {
                    let start = i
                        .snapshots
                        .get(&owner.file)
                        .and_then(|s| s.item_range(owner.local))
                        .ok_or(INVALID)?
                        .start;
                    frame
                        .types
                        .schema_parameter(
                            owner.file.raw() as usize,
                            start,
                            name,
                            usize::from(*position),
                        )
                        .map_err(|_| CAP)?
                }
                TypeKind::Option(t) => frame.child((*t, depth + 1)).await? | NULLABLE_TYPE_BIT,
                TypeKind::KeyedTable(key, value) => {
                    let k = frame.child((*key, depth + 1)).await?;
                    let v = frame.child((*value, depth + 1)).await?;
                    frame.types.keyed_table(k, v).map_err(|_| CAP)?
                }
                TypeKind::VirtualAdapter(t) => {
                    let t = frame.child((*t, depth + 1)).await?;
                    frame.types.virtual_adapter(t).map_err(|_| CAP)?
                }
                TypeKind::Nominal(def) if def.origin.is_none() && def.name == "VirtualCell" => {
                    let t = frame
                        .child((
                            def.members.last().and_then(|m| m.1).ok_or(INVALID)?,
                            depth + 1,
                        ))
                        .await?;
                    frame.types.virtual_cell(t).map_err(|_| CAP)?
                }
                TypeKind::List(t) => {
                    let t = frame.child((*t, depth + 1)).await?;
                    frame.types.list(t).map_err(|_| CAP)?
                }
                TypeKind::Tuple(ts) => {
                    let mut members = Vec::with_capacity(ts.len());
                    for &t in ts.iter() {
                        members.push(frame.child((t, depth + 1)).await?);
                    }
                    frame.types.tuple(members).map_err(|_| CAP)?
                }
                TypeKind::Record(fields) => {
                    let mut members = Vec::with_capacity(fields.len());
                    for (n, t) in fields.iter() {
                        members.push((n.clone(), frame.child((*t, depth + 1)).await?));
                    }
                    frame
                        .types
                        .anonymous(NominalTypeKind::Struct, members)
                        .map_err(|_| CAP)?
                }
                TypeKind::Nominal(def) if def.kind == NominalKind::PreludeEnum => {
                    frame.prelude(&def.name)?
                }
                TypeKind::Nominal(def) if def.origin.is_none() && def.name == "TextStyle" => {
                    frame.types.text_style().map_err(|_| CAP)?
                }
                TypeKind::Nominal(def) => {
                    let origin = def.origin.ok_or(INVALID)?;
                    let sym = origin.owner;
                    let mut args = Vec::with_capacity(def.type_args.len());
                    for &t in &def.type_args {
                        args.push(frame.child((t, depth + 1)).await?);
                    }
                    let pkg_name = &i.specs.get(&origin.package).ok_or(INVALID)?.name;
                    let name = format!("{pkg_name}::{}", def.name);
                    let kind = if def.kind == NominalKind::Struct {
                        NominalTypeKind::Struct
                    } else {
                        NominalTypeKind::Enum
                    };
                    let snapshot = i.snapshots.get(&sym.file).ok_or(INVALID)?;
                    let key = if let Some(origins) = &mut frame.interface_origins {
                        let key = (
                            sym.file.raw() as usize,
                            snapshot.item_range(sym.local).ok_or(INVALID)?.start,
                        );
                        origins.insert(key, sym);
                        key
                    } else {
                        let decl = snapshot.item_id(sym.local).ok_or(INVALID)?;
                        (
                            *i.module_rank.get(&sym.file).ok_or(INVALID)?,
                            count(decl.index())?,
                        )
                    };
                    let ty = frame
                        .types
                        .reserve_nominal(key, kind, name, args)
                        .map_err(|_| CAP)?;
                    frame.projected.insert(id, ty);
                    frame.origins.insert(ty, sym);
                    let mut members = Vec::new();
                    let mut units = BTreeSet::new();
                    for (n, t) in &def.members {
                        let ty = if let Some(t) = t {
                            frame.child((*t, depth + 1)).await?
                        } else {
                            units.insert(short(members.len())?);
                            TY_BOOL_ID
                        };
                        members.push((n.clone(), ty));
                    }
                    frame
                        .types
                        .define_nominal(ty, members, units)
                        .map_err(|_| INVALID)?;
                    ty
                }
                _ => return Err(INVALID),
            };
            frame.projected.insert(id, ty);
            Ok(ty)
        })
    }
    pub(super) fn annotation(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        owner: OwnerId,
        b: &BodyHir,
        h: Handle<HirType>,
    ) -> Result<u16> {
        if let Some(&t) = self.annotations.get(&(owner, h)) {
            return Ok(t);
        }
        let empty = BTreeMap::new();
        let id = r
            .resolve_hir_type(
                owner,
                b,
                h,
                self.substitutions.get(&owner).unwrap_or(&empty),
            )
            .map_err(|_| INVALID)?;
        let ty = self.project(i, &r.types, id, 0)?;
        self.annotations.insert((owner, h), ty);
        Ok(ty)
    }
    pub(super) fn declarations(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        all: &[OwnerId],
    ) -> Result<()> {
        self.analyze_recursion(i, r, all)?;
        // Reserve globals in declaration order before assigning any layout or scratch slots.
        let mut global_slots = BTreeMap::new();
        for &origin in all {
            if matches!(origin.local.kind, ItemKind::State | ItemKind::Computed) {
                global_slots.insert(origin, self.next_state);
                self.next_state = self.next_state.checked_add(1).ok_or(CAP)?;
            }
        }
        self.global_state_end = self.next_state;
        let mut deferred = Vec::new();
        for &origin in all {
            if matches!(
                origin.local.kind,
                ItemKind::Keyframes
                    | ItemKind::Context
                    | ItemKind::State
                    | ItemKind::Computed
                    | ItemKind::Keymap
                    | ItemKind::Const
                    | ItemKind::PureAlias
                    | ItemKind::ModOverride
            ) {
                self.ranks.insert(origin, self.next_rank);
                self.next_rank += 1;
            }
            let file = origin.file;
            let (snap, item, b) = r.universe.body(origin).ok_or(INVALID)?;
            let table = i.tables.get(&file).ok_or(INVALID)?;
            let scope = i.scopes.get(&file).ok_or(INVALID)?;
            let name = snap.items().name(item).unwrap_or_default();
            match origin.local.kind {
                ItemKind::Struct | ItemKind::Enum => {
                    if table
                        .structs
                        .get(&origin)
                        .is_some_and(|d| !d.type_parameters.is_empty())
                        || table
                            .enums
                            .get(&origin)
                            .is_some_and(|d| !d.type_parameters.is_empty())
                    {
                        continue;
                    }
                    let sym = scope.resolve(name).ok_or(INVALID)?;
                    let id = r.resolve_nominal_decl(&sym, &[]).map_err(|_| INVALID)?;
                    self.project(i, &r.types, id, 0)?;
                }
                ItemKind::Action | ItemKind::Bus => {
                    for (member, stmts) in bus_blocks(b, origin, Declaration::Action)? {
                        let m = if let Some(n) = &member {
                            table.bus_members.get(&(origin, n.clone()))
                        } else {
                            table.actions.get(&origin)
                        }
                        .ok_or(INVALID)?;
                        let fields = self.payload(i, r, origin, b, stmts)?;
                        let ty = match fields.as_slice() {
                            [] => None,
                            [(None, t)] => Some(*t),
                            _ => Some(
                                self.types
                                    .anonymous(
                                        NominalTypeKind::Struct,
                                        fields
                                            .iter()
                                            .map(|(k, t)| Ok((k.clone().ok_or(INVALID)?, *t)))
                                            .collect::<Result<_>>()?,
                                    )
                                    .map_err(|_| CAP)?,
                            ),
                        };
                        let desc = ActionDesc::new(
                            0,
                            ty.map_or(0, |t| self.types.abi_hash(t)),
                            0,
                            ty.and_then(|t| {
                                crate::model::wire_layout::wire_layout(&self.types, t, 0)
                            })
                            .map_or(0, |v| v.0),
                            0,
                        );
                        if let Some(ty) = ty {
                            self.bus.action_types.insert(m.host_key.clone(), ty);
                        }
                        if self.bus.actions.insert(m.host_key.clone(), desc).is_some() {
                            return Err(INVALID);
                        }
                        self.actions
                            .insert((origin, member), (m.host_key.clone(), fields));
                    }
                }
                ItemKind::Context | ItemKind::State | ItemKind::Computed => {
                    let mut annotation = None;
                    let mut init = None;
                    for &st in b.block(b.root().fields).ok_or(INVALID)? {
                        match st {
                            HirStmt::Type(t) => annotation = Some(t),
                            HirStmt::Expr(e) => init = Some(e),
                            _ => {}
                        }
                    }
                    let ty = self.annotation(i, r, origin, b, annotation.ok_or(INVALID)?)?;
                    let slot = if origin.local.kind == ItemKind::Context {
                        self.context_slot()?
                    } else {
                        let slot = *global_slots.get(&origin).ok_or(INVALID)?;
                        self.globals.insert(
                            (origin, None),
                            Expr::new(
                                ty,
                                E::Load {
                                    opcode: OP_LOAD_STATE,
                                    a: slot,
                                    b: 0,
                                },
                            ),
                        );
                        slot
                    };
                    self.contexts.insert(origin, (slot, ty, init));
                }
                ItemKind::Component | ItemKind::Skin => {
                    if !sema::resolve::extract_type_params(b).is_empty() {
                        continue;
                    }
                    if origin.local.kind == ItemKind::Component
                        && snap
                            .items()
                            .items()
                            .get(item)
                            .is_some_and(|h| h.visibility == Visibility::Private)
                        && b.params()
                            .values()
                            .iter()
                            .any(sema::resolve::is_root_props_param)
                    {
                        deferred.push(origin);
                        continue;
                    }
                    self.component_layout(
                        i,
                        r,
                        &(origin, BTreeMap::new(), NativeInputs::new(), 0),
                    )?;
                }
                ItemKind::Fn | ItemKind::Const | ItemKind::PureAlias | ItemKind::TypeAlias => {
                    if sema::resolve::extract_type_params(b).is_empty() {
                        if origin.local.kind == ItemKind::Fn {
                            for param in sema::resolve::extract_fn_params(b) {
                                if let Some(t) = param.ty {
                                    self.annotation(i, r, origin, b, t)?;
                                }
                                self.next_slot = self.next_slot.checked_add(1).ok_or(CAP)?;
                            }
                        }
                        for stmt in b.block(b.root().fields).ok_or(INVALID)? {
                            if let HirStmt::Type(t) = *stmt {
                                self.annotation(i, r, origin, b, t)?;
                            }
                        }
                        self.layouts(i, r, origin, b)?;
                    }
                }
                ItemKind::Keyframes | ItemKind::ModOverride => self.layouts(i, r, origin, b)?,
                _ => {}
            }
        }
        for origin in deferred {
            self.component_layout(i, r, &(origin, BTreeMap::new(), NativeInputs::new(), 0))?;
        }
        Ok(())
    }
    fn component_layout(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        key: &InstanceKey,
    ) -> Result<()> {
        if self.instances.contains_key(key) {
            return Ok(());
        }
        let mut plan = self.begin_layout(i, r, key)?;
        let mut parents: Vec<(LayoutPlan<'_>, LayoutCall<'_>)> = Vec::new();
        loop {
            let current = parents.last().map_or(key, |(_, call)| &call.key);
            if let Some(step) = plan.steps.next() {
                let Some(call) = self.prepare_call(i, r, current, &mut plan, step)? else {
                    continue;
                };
                if parents.len() >= 64 {
                    return Err(CAP);
                }
                if self.instances.contains_key(&call.key) {
                    self.finish_call(current.0, &plan, &call)?;
                } else {
                    let child = self.begin_layout(i, r, &call.key)?;
                    parents.push((plan, call));
                    plan = child;
                }
            } else {
                self.next_slot = self.next_slot.checked_add(plan.forwarded).ok_or(CAP)?;
                let Some((parent, call)) = parents.pop() else {
                    return Ok(());
                };
                plan = parent;
                let caller = parents.last().map_or(key.0, |(_, edge)| edge.key.0);
                self.finish_call(caller, &plan, &call)?;
            }
        }
    }

    fn begin_layout<'a, 'u: 'a>(
        &mut self,
        i: &'a Inputs,
        r: &mut HirResolver<'u>,
        key: &InstanceKey,
    ) -> Result<LayoutPlan<'a>> {
        let (origin, ref subst, _, rec_depth) = *key;
        if let Some(&group) = self.recursion_groups.get(&origin) {
            let count = self.recursion_clone_counts.entry(group).or_default();
            if *count >= 32 {
                return Err(CAP);
            }
            *count += 1;
        }
        let rank = self.next_rank;
        self.next_rank += 1;
        self.instances.insert(key.clone(), rank);
        if rec_depth == 0 {
            self.ranks.insert(origin, rank);
        } else {
            self.ranks.entry(origin).or_insert(rank);
        }

        let (snap, item, b) = r.universe.body(origin).ok_or(INVALID)?;
        let pruned_ifs = if let Some(bound) = self.max_depths.get(&origin) {
            if rec_depth >= bound.limit {
                return Err(CAP);
            }
            let remaining = i64::from(bound.limit - 1 - rec_depth);
            eval_depth_ifs(b, bound.binder.as_deref(), remaining)
        } else {
            HashMap::new()
        };

        self.projections.insert(
            rank,
            Layout {
                slot: self.next_slot,
                state: self.next_state,
                subst: subst.clone(),
                depth: rec_depth,
                pruned_ifs: pruned_ifs.clone(),
                ..Layout::default()
            },
        );
        let name = snap.items().name(item).unwrap_or_default();
        let scope = i.scopes.get(&origin.file).ok_or(INVALID)?;
        let file = origin.file;
        let wrap = i
            .libraries
            .get(&scope.package)
            .and_then(|lib| lib.component(origin))
            .and_then(|c| c.wraps());
        self.select_layout(origin, rank);
        let mut params = BTreeMap::new();
        for p in b.params().values() {
            if !sema::resolve::is_root_props_param(p)
                && let Some(t) = p.ty
            {
                self.next_slot = self.next_slot.checked_add(1).ok_or(CAP)?;
                let ty = self.annotation(i, r, origin, b, t)?;
                if let Some(default) = p.state_initializer.or(p.default) {
                    self.default_arguments(b, origin, default)?;
                }
                if wrap.is_some() {
                    params.insert(b.text(p.name).ok_or(INVALID)?, (ty, p.inout.is_some()));
                }
            }
        }
        if let Some(wrap) = wrap {
            self.controllers.insert(origin, wrap.path.clone());
            let protocol_hash = if let Some(protocol) = r.universe.protocol(file, &wrap.path) {
                // Sema has proved the declared ports against this specialization.
                self.attachments
                    .register(&wrap.path, protocol)
                    .protocol_hash()
            } else {
                use crate::hir::wire_table::{CONTROLLERS, Cardinality, Ownership, Placement};
                fn field(bytes: &mut Vec<u8>, s: &str) {
                    bytes.extend((s.len() as u64).to_le_bytes());
                    bytes.extend(s.as_bytes());
                }
                let mut bytes = b"fret.controller.wrap".to_vec();
                field(&mut bytes, &wrap.path);
                let spec = wrap
                    .path
                    .strip_prefix("headless::")
                    .and_then(|s| s.split("::").next())
                    .and_then(|name| CONTROLLERS.iter().find(|c| c.name == name));
                bytes.push(spec.map_or(0, |s| s.id.0));
                if let Some(spec) = spec {
                    field(&mut bytes, spec.tag);
                    bytes.extend(count(spec.roles.len())?.to_le_bytes());
                    for role in spec.roles {
                        bytes.extend([role.wire.controller.0, role.wire.role.0]);
                        field(&mut bytes, role.nominal);
                        field(&mut bytes, role.name);
                        bytes.push(match role.cardinality {
                            Cardinality::ZeroOrOne => 0,
                            Cardinality::One => 1,
                            Cardinality::ZeroOrMore => 2,
                            Cardinality::OneOrMore => 3,
                        });
                        let (placement, parent) = match role.placement {
                            Placement::Descendant => (0, ""),
                            Placement::DescendantOf(v) => (1, v),
                            Placement::DirectChild => (2, ""),
                            Placement::DirectChildOrChildOf(v) => (3, v),
                        };
                        bytes.push(placement);
                        field(&mut bytes, parent);
                        bytes.push(match role.ownership {
                            Ownership::Primary => 0,
                            Ownership::Decorator => 1,
                        });
                        bytes.extend(role.max_count.map_or(u32::MAX, u32::from).to_le_bytes());
                        bytes.extend([
                            role.paired_role.map_or(0, |id| id.0),
                            u8::from(role.projected),
                        ]);
                        bytes.extend(count(role.routes.len())?.to_le_bytes());
                        for route in role.routes {
                            field(&mut bytes, route);
                        }
                    }
                }
                bytes.extend(count(params.len())?.to_le_bytes());
                for (n, (ty, writable)) in params {
                    field(&mut bytes, n);
                    bytes.extend(self.types.abi_hash(ty).to_le_bytes());
                    bytes.push(u8::from(writable));
                }
                let outputs = &i.contracts.get(&origin).ok_or(INVALID)?.outputs;
                bytes.extend(count(outputs.len())?.to_le_bytes());
                for (name, out) in outputs {
                    field(&mut bytes, name);
                    field(&mut bytes, &out.ty_label);
                }
                blake3_64(&bytes)
            };
            let spec = i.specs.get(&scope.package).ok_or(INVALID)?;
            let path = i
                .paths
                .get(&file)
                .ok_or(INVALID)?
                .strip_prefix(&spec.root)
                .ok_or(INVALID)?
                .trim_start_matches('/');
            let identity = format!("{}/{path}::{name}", spec.name);
            self.bus
                .control_wraps
                .entry(wrap.path.clone())
                .or_default()
                .insert(
                    (identity, protocol_hash),
                    ControlWrapDesc::new(0, protocol_hash, 0, 0),
                );
        }
        self.layouts(i, r, origin, b)?;
        if let Some(payloads) = i.contracts.get(&origin).and_then(|c| c.payloads.as_deref()) {
            // A relayed slot can be consumed before the defining template is emitted.
            for (name, fields) in &payloads.fields.slots {
                let mut payload = Vec::new();
                for (field, ty) in fields {
                    let id = r.types.import(&payloads.types, *ty, subst);
                    if r.types.is_unknown(id) {
                        break;
                    }
                    payload.push((Some(field.clone()), self.project(i, &r.types, id, 0)?));
                }
                if payload.len() == fields.len() && !payload.is_empty() {
                    self.slot_fields.insert((origin, name.clone()), payload);
                }
            }
            for (event, fields) in &payloads.fields.events {
                let mut payload = Vec::new();
                for (name, ty) in fields {
                    let id = r.types.import(&payloads.types, *ty, subst);
                    if r.types.is_unknown(id) {
                        break;
                    }
                    payload.push((name.clone(), self.project(i, &r.types, id, 0)?));
                }
                if payload.len() == fields.len() {
                    self.events.insert((origin, event.clone()), payload);
                }
            }
        }
        let local_start = self.next_slot;
        let active_stmts = collect_active_stmts(b, &pruned_ifs)?;
        let mut local_reads = None;
        for st in &active_stmts {
            // A pure, unread initializer with inference holes has no runtime
            // representation. Omit its slot and its DAG together. A read in
            // any scope conservatively keeps all bindings of that name.
            if let HirStmt::Declare(Declaration::Let, block) = *st
                && let Some(typed) = i.typed.get(&origin)
                && let Some((name, None, value)) = records::local_parts(b, block)
                && let Some(ty) = typed.expr_type(value)
                && typed.types.contains_unknown(ty)
                && !local_reads
                    .get_or_insert_with(|| {
                        typed
                            .binding_targets
                            .values()
                            .filter_map(|target| match target {
                                sema::BindingTarget::Local(name) => Some(name.as_str()),
                                _ => None,
                            })
                            .collect::<BTreeSet<_>>()
                    })
                    .contains(name)
                && let imported = r.types.import(&typed.types, ty, subst)
                && r.types.contains_unknown(imported)
            {
                self.projections
                    .get_mut(&rank)
                    .ok_or(INVALID)?
                    .omitted_lets
                    .insert(block);
                continue;
            }
            if let HirStmt::Declare(Declaration::Event, block) = *st {
                let event = records::target(b, block).ok_or(INVALID)?;
                let payload = self.payload(i, r, origin, b, b.block(block).ok_or(INVALID)?)?;
                self.projections
                    .get_mut(&rank)
                    .ok_or(INVALID)?
                    .events
                    .insert(event.clone(), payload.clone());
                self.events.insert((origin, event), payload);
            }
            if origin.local.kind == ItemKind::Component
                && matches!(
                    st,
                    HirStmt::Declare(
                        Declaration::Let
                            | Declaration::State
                            | Declaration::Computed
                            | Declaration::Output,
                        _
                    )
                )
            {
                self.next_state = self.next_state.checked_add(1).ok_or(CAP)?;
            }
            let extra = match *st {
                HirStmt::Control(Control::Bind(false), block)
                    if b.block(block)
                        .is_some_and(|s| s.iter().any(|v| matches!(v, HirStmt::Binder(_)))) =>
                {
                    1
                }
                HirStmt::Control(Control::Consume(_), _) => 1,
                HirStmt::Control(Control::For, body) => short(
                    b.block(body)
                        .ok_or(INVALID)?
                        .iter()
                        .filter(|s| matches!(s, HirStmt::Pattern(_)))
                        .count(),
                )?,
                _ => 0,
            };
            self.next_slot = self.next_slot.checked_add(extra).ok_or(CAP)?;
        }

        let local_count = self.next_slot.checked_sub(local_start).ok_or(CAP)?;
        let mut handles: BTreeMap<Symbol, (String, NodeId)> = BTreeMap::new();
        for (nid, n) in b.nodes().iter() {
            if let Some(&HirExpr::HandleRef(h)) = n.handle.and_then(|e| b.exprs().get(e))
                && let Some(tag) = sema::nominal_name(b, n.tag)
            {
                handles.insert(h, (tag, nid));
            }
        }
        let mut reads = BTreeSet::new();
        for expr in b.exprs().values() {
            if let &HirExpr::Field { base, field, .. } = expr
                && let Some(&HirExpr::HandleRef(h)) = b.exprs().get(base)
                && reads.insert((h, field))
                && let Some((tag, nid)) = handles.get(&h)
            {
                use crate::model::nodes::{Controller, NativeOutput};
                let field_name = b.text(field).ok_or(INVALID)?;
                let mut resolved_ty = None;
                if let Some(sym) = scope.resolve(tag)
                    && sym.kind == ItemKind::Component
                    && let Some((_, _, callee_body)) = r.universe.body(sym.owner)
                {
                    // Resolve user component `out` port type (including generic substitution).
                    let out_ty_h = callee_body.stmts().iter().find_map(|s| {
                        let HirStmt::Declare(Declaration::Output, block) = *s else {
                            return None;
                        };
                        if records::target(callee_body, block).as_deref() != Some(field_name) {
                            return None;
                        }
                        callee_body.block(block)?.iter().find_map(|st| match *st {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                    });
                    if let Some(out_ty_h) = out_ty_h {
                        let mut callee_subst = BTreeMap::new();
                        if let Some(node) = b.nodes().get(*nid) {
                            let names = sema::resolve::extract_type_params(callee_body);
                            let explicit = sema::nominal_type_args(b, node.tag);
                            for (name, t) in names.iter().zip(explicit) {
                                if let Ok(resolved) = r.resolve_hir_type(origin, b, t, subst) {
                                    callee_subst.insert(name.clone(), resolved);
                                }
                            }
                        }
                        let id = r
                            .resolve_hir_type(sym.owner, callee_body, out_ty_h, &callee_subst)
                            .map_err(|_| INVALID)?;
                        resolved_ty = Some(self.project(i, &r.types, id, 0)?);
                    }
                }
                let ty = if let Some(ty) = resolved_ty {
                    ty
                } else {
                    let output = r
                        .universe
                        .control(origin.file, tag)
                        .and_then(|control| {
                            control.outputs.iter().find(|out| out.key == field_name)
                        })
                        .and_then(|out| NativeOutput::catalog(&out.kind))
                        .or_else(|| {
                            Controller::for_tag(tag).and_then(|c| c.output_type(field_name))
                        })
                        .or_else(|| {
                            wrap.and_then(|w| Controller::for_tag(&w.path))?
                                .output_type(field_name)
                        });
                    match output {
                        Some(NativeOutput::Scalar(ty)) => ty,
                        Some(NativeOutput::NullableList(t)) => {
                            self.types.list(t).map_err(|_| CAP)? | NULLABLE_TYPE_BIT
                        }
                        None => continue,
                    }
                };
                let slot = u16::MAX;
                self.next_slot = self.next_slot.checked_add(1).ok_or(CAP)?;
                self.projections
                    .get_mut(&rank)
                    .ok_or(INVALID)?
                    .outputs
                    .entry(b.text(h).ok_or(INVALID)?.to_owned())
                    .or_default()
                    .insert(field_name.to_owned(), (slot, ty));
            }
        }
        let projection = self.projections.get_mut(&rank).ok_or(INVALID)?;
        projection.layouts = b
            .exprs()
            .iter()
            .filter_map(|(id, _)| self.layouts.get(&(origin, id)).map(|&ty| (id, ty)))
            .collect();
        projection.annotations = b
            .types()
            .iter()
            .filter_map(|(h, _)| self.annotations.get(&(origin, h)).map(|&ty| (h, ty)))
            .collect();

        Ok(LayoutPlan {
            body: b,
            scope,
            rank,
            local_count,
            forwarded: 0,
            steps: call_order(b, &pruned_ifs)?.into_iter(),
        })
    }

    fn prepare_call<'a>(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        key: &InstanceKey,
        plan: &mut LayoutPlan<'a>,
        (step, before): (Step, u16),
    ) -> Result<Option<LayoutCall<'a>>> {
        let (origin, ref subst, _, rec_depth) = *key;
        let LayoutPlan {
            body: b,
            scope,
            local_count,
            ..
        } = *plan;
        if let Step::Channel(block) = step
            && let Some((name, _, _)) = channel(b, block)
            && let Some(sym) = scope.resolve(&name)
            && !self.channels.contains_key(&sym.owner)
        {
            let id = self.context_slot()?;
            self.channels.insert(sym.owner, id);
        }
        let Step::Node(node) = step else {
            return Ok(None);
        };
        let n = b.nodes().get(node).ok_or(INVALID)?;
        let arguments = sema::nominal_type_args(b, n.tag);

        let Some(tag) = sema::nominal_name(b, n.tag) else {
            return Ok(None);
        };
        let Some(sym) = scope.resolve(&tag) else {
            return Ok(None);
        };
        if sym.kind != ItemKind::Component {
            return Ok(None);
        }
        let Some((_, _, callee)) = r.universe.body(sym.owner) else {
            return Ok(None);
        };

        let mut relays = Vec::new();
        let callee_pkg = i.scopes.get(&sym.owner.file).ok_or(INVALID)?.package;
        if let Some(component) = i
            .libraries
            .get(&callee_pkg)
            .and_then(|lib| lib.component(sym.owner))
        {
            for stmt in b.block(n.children).unwrap_or_default() {
                let HirStmt::Control(Control::Scope, children) = *stmt else {
                    continue;
                };
                for s in b
                    .block(children)
                    .unwrap_or_default()
                    .iter()
                    .flat_map(|s| match *s {
                        HirStmt::Control(Control::ExportGroup(_), group) => {
                            b.block(group).unwrap_or_default()
                        }
                        _ => std::slice::from_ref(s),
                    })
                {
                    if let HirStmt::Forward(h) = *s
                        && let Some(f) = b.forwards().get(h)
                        && (!f.has_binder_list || f.kind == ForwardKind::Slot)
                    {
                        let slot = f.inner.and_then(|k| b.text(k)).unwrap_or_default();
                        if matches!(f.kind, ForwardKind::Slot | ForwardKind::Event) {
                            let outer = f
                                .effective_outer
                                .and_then(|k| b.text(k))
                                .unwrap_or_default();
                            relays.push((f.kind, slot, outer));
                        }
                        let n = match f.kind {
                            ForwardKind::Slot => component
                                .contract
                                .slots
                                .get(slot)
                                .map_or(0, |c| c.fields.len()),
                            ForwardKind::Event => {
                                component.contract.events.get(slot).map_or(0, Vec::len)
                            }
                            ForwardKind::Part => 0,
                        };
                        if !f.has_binder_list {
                            plan.forwarded = plan.forwarded.checked_add(short(n)?).ok_or(CAP)?;
                        }
                    }
                }
            }
        }
        let names = sema::resolve::extract_type_params(callee);
        let mut bound = BTreeMap::new();
        for (name, t) in names.iter().zip(arguments) {
            bound.insert(
                name.clone(),
                r.resolve_hir_type(origin, b, t, subst)
                    .map_err(|_| INVALID)?,
            );
        }
        if bound.len() != names.len()
            && let Some(args) = sema::component::node_actuals_block(b, n).and_then(|s| b.block(s))
        {
            for arg in args {
                let HirStmt::Attr(a) = *arg else { continue };
                let (key, e, place) = match b.attrs().get(a) {
                    Some(&HirAttr::Property(Some(k), e)) => (k, Some(e), None),
                    Some(&HirAttr::Binding(k, _, fields)) => {
                        let xs = b.block(fields).unwrap_or_default();
                        let expr = xs.iter().find_map(|s| {
                            if let HirStmt::Expr(e) = *s {
                                Some(e)
                            } else {
                                None
                            }
                        });
                        let place = xs.iter().find_map(|s| {
                            if let HirStmt::Control(Control::Place, path) = *s {
                                Some(path)
                            } else {
                                None
                            }
                        });
                        (k, expr, place)
                    }
                    _ => continue,
                };
                let Some(t) = callee
                    .params()
                    .values()
                    .iter()
                    .find(|p| callee.text(p.name) == b.text(key))
                    .and_then(|p| p.ty)
                else {
                    continue;
                };
                let local = place
                    .and_then(|path| records::target(b, path))
                    .or_else(|| sema::body_path_string(b, e?));
                let mut value = local
                    .as_ref()
                    .and_then(|n| {
                        b.params()
                            .values()
                            .iter()
                            .find(|p| b.text(p.name) == Some(n))
                            .and_then(|p| p.ty)
                    })
                    .and_then(|h| r.resolve_hir_type(origin, b, h, subst).ok());
                if value.is_none()
                    && let Some(n) = &local
                {
                    for s in b.stmts() {
                        if let HirStmt::Declare(
                            Declaration::State
                            | Declaration::Let
                            | Declaration::Computed
                            | Declaration::Output,
                            fields,
                        ) = *s
                            && records::target(b, fields).as_ref() == Some(n)
                        {
                            value =
                                b.block(fields)
                                    .unwrap_or_default()
                                    .iter()
                                    .find_map(|s| match *s {
                                        HirStmt::Type(t) => {
                                            r.resolve_hir_type(origin, b, t, subst).ok()
                                        }
                                        _ => None,
                                    });
                            break;
                        }
                    }
                }
                // A writable actual has a place instead of an expression.
                // Resolve its declaration before inferring generic arguments.
                if value.is_none()
                    && let Some(sym) = local.as_deref().and_then(|n| scope.resolve(n))
                    && matches!(
                        sym.kind,
                        ItemKind::Extern | ItemKind::State | ItemKind::Computed
                    )
                    && let Some((_, _, decl)) = r.universe.body(sym.owner)
                {
                    let fields = if sym.bus_member.is_some() {
                        bus_blocks(decl, sym.owner, Declaration::Extern)?
                            .into_iter()
                            .find_map(|(name, fields)| (name == sym.bus_member).then_some(fields))
                    } else {
                        decl.block(decl.root().fields)
                    };
                    if let Some(fields) = fields
                        && let Some(t) = fields.iter().find_map(|s| match *s {
                            HirStmt::Type(t) => Some(t),
                            _ => None,
                        })
                    {
                        value = r
                            .resolve_hir_type(sym.owner, decl, t, &BTreeMap::new())
                            .ok();
                    }
                }
                // Infer T from the writable leaf, e.g. rows[i].number_value,
                // after resolving the root in the caller's scope.
                if let Some(path) = place {
                    value = value.and_then(|ty| writable_type(&mut r.types, b, path, ty));
                }
                if value.is_none()
                    && let Some(typed) = i.typed.get(&origin)
                    && let Some(ty) = e.and_then(|id| typed.expr_type(id))
                {
                    value = Some(r.types.import(&typed.types, ty, subst));
                }
                if let Some(value) = value
                    && !r.types.is_unknown(value)
                    && !r.types.is_null(value)
                {
                    r.infer_hir_type_args(sym.owner.file, callee, t, value, &names, &mut bound);
                }
                if names.len() == bound.len() {
                    break;
                }
            }
        }
        if names.len() != bound.len() {
            return Ok(None);
        }
        let same_group = self.same_recursion_group(origin, sym.owner);
        let callee_depth = if same_group {
            let next = rec_depth.checked_add(1).ok_or(CAP)?;
            let caller_limit = self.max_depths.get(&origin).ok_or(INVALID)?.limit;
            let callee_limit = self.max_depths.get(&sym.owner).ok_or(INVALID)?.limit;
            if next >= caller_limit || next >= callee_limit {
                return Err(CAP);
            }
            next
        } else {
            0
        };
        let native = native_inputs(i, origin, b, n, callee, &mut r.types, subst);
        let key = (sym.owner, bound, native, callee_depth);
        let fresh = !self.instances.contains_key(&key);
        // Allocate a new callee after its actuals, before any caller handlers or fills.
        let pending = local_count.saturating_sub(before);
        self.next_slot = self.next_slot.checked_sub(pending).ok_or(CAP)?;
        let start = self.next_slot;
        Ok(Some(LayoutCall {
            key,
            node,
            relays,
            fresh,
            pending,
            start,
        }))
    }

    fn finish_call(
        &mut self,
        origin: OwnerId,
        plan: &LayoutPlan<'_>,
        call: &LayoutCall<'_>,
    ) -> Result<()> {
        let LayoutPlan { body: b, rank, .. } = *plan;
        let LayoutCall {
            ref key,
            node,
            ref relays,
            fresh,
            pending,
            start,
        } = *call;
        let callee = key.0;
        // Resolve relays in the declaring scope. A private payload type
        // need not be imported by the forwarding component.
        for &(kind, inner, outer) in relays {
            let fields = match kind {
                ForwardKind::Event => &mut self.events,
                ForwardKind::Slot => &mut self.slot_fields,
                ForwardKind::Part => continue,
            };
            if let Some(payload) = fields.get(&(callee, inner.to_owned())).cloned() {
                if kind == ForwardKind::Event {
                    self.projections
                        .get_mut(&rank)
                        .ok_or(INVALID)?
                        .events
                        .insert(outer.to_owned(), payload.clone());
                }
                fields.insert((origin, outer.to_owned()), payload);
            }
        }
        let size = self.next_slot.checked_sub(start).ok_or(CAP)?;

        self.next_slot = self.next_slot.checked_add(pending).ok_or(CAP)?;
        let callee_rank = *self.instances.get(key).ok_or(INVALID)?;
        if fresh {
            let layout = self.projections.get_mut(&callee_rank).ok_or(INVALID)?;
            layout.caller = Some((rank, node));
            layout.reserved = size;
        }
        if let Some(controller) = self.controllers.get(&origin).cloned()
            && sema::component::component_body_block(b)
                .and_then(|body| b.block(body))
                .is_some_and(|ss| {
                    ss.iter()
                        .any(|s| matches!(*s, HirStmt::Node(h) if h == node))
                })
        {
            self.controllers.entry(callee).or_insert(controller);
        }
        self.projections
            .get_mut(&rank)
            .ok_or(INVALID)?
            .calls
            .insert(node, callee_rank);
        Ok(())
    }
    fn context_slot(&mut self) -> Result<u16> {
        let id = self.next_context;
        self.next_context = id.checked_add(1).ok_or(CAP)?;
        Ok(id)
    }
}

/// Collects statements reachable in preorder while skipping pruned `@max_depth` branches.
fn collect_active_stmts(b: &BodyHir, pruned_ifs: &HashMap<Block, bool>) -> Result<Vec<HirStmt>> {
    let mut out = Vec::new();
    let mut stack: Vec<HirStmt> = b
        .block(b.root().fields)
        .ok_or(INVALID)?
        .iter()
        .rev()
        .copied()
        .collect();
    while let Some(stmt) = stack.pop() {
        out.push(stmt);
        match stmt {
            HirStmt::Control(Control::If, block) => {
                let stmts = b.block(block).ok_or(INVALID)?;
                let mut seen_scopes = 0usize;
                let branch = pruned_ifs.get(&block).copied();
                let mut children = Vec::new();
                for &s in stmts {
                    match s {
                        HirStmt::Control(Control::Scope | Control::Handler, _) => {
                            seen_scopes += 1;
                            if seen_scopes == 2 && branch == Some(false) {
                                continue;
                            }
                            children.push(s);
                        }
                        HirStmt::Control(Control::Else, _) if branch == Some(true) => {}
                        _ => children.push(s),
                    }
                }
                stack.extend(children.into_iter().rev());
            }
            HirStmt::Control(_, block)
            | HirStmt::Declare(_, block)
            | HirStmt::Motion(_, block)
            | HirStmt::ValueArm(block) => {
                stack.extend(b.block(block).ok_or(INVALID)?.iter().rev().copied());
            }
            HirStmt::Node(n) => {
                let block = b.nodes().get(n).ok_or(INVALID)?.children;
                stack.extend(b.block(block).ok_or(INVALID)?.iter().rev().copied());
            }
            HirStmt::Slot(id) => {
                let block = b.slots().get(id).ok_or(INVALID)?.contract;
                stack.extend(b.block(block).ok_or(INVALID)?.iter().rev().copied());
            }
            HirStmt::Forward(h) => {
                let block = b.forwards().get(h).ok_or(INVALID)?.payload;
                stack.extend(b.block(block).ok_or(INVALID)?.iter().rev().copied());
            }
            HirStmt::Skin(id) => {
                let block = b.skins().get(id).ok_or(INVALID)?.effects;
                stack.extend(b.block(block).ok_or(INVALID)?.iter().rev().copied());
            }
            HirStmt::Rule(id) => {
                let block = b.rules().get(id).ok_or(INVALID)?.effects;
                stack.extend(b.block(block).ok_or(INVALID)?.iter().rev().copied());
            }
            _ => {}
        }
    }
    Ok(out)
}

pub(super) fn channel(
    b: &BodyHir,
    block: Block,
) -> Option<(String, Option<String>, Option<ExprId>)> {
    let mut name = None;
    let mut local = None;
    let mut value = None;
    for &stmt in b.block(block)? {
        match stmt {
            HirStmt::Binder(k) if name.is_none() => name = Some(b.text(k)?.to_owned()),
            HirStmt::Binder(k) => local = Some(b.text(k)?.to_owned()),
            HirStmt::Expr(e) if name.is_none() => name = sema::body_path_string(b, e),
            HirStmt::Expr(e) => value = Some(e),
            _ => {}
        }
    }
    Some((name?, local, value))
}

type BusBlock<'a> = (Option<String>, &'a [HirStmt]);
fn bus_blocks(b: &BodyHir, owner: OwnerId, kind: Declaration) -> Result<Vec<BusBlock<'_>>> {
    let root = b.block(b.root().fields).ok_or(INVALID)?;
    if owner.local.kind != ItemKind::Bus {
        return Ok(vec![(None, root)]);
    }
    let mut members = Vec::new();
    for s in root {
        if let HirStmt::Declare(k, block) = *s
            && k == kind
        {
            members.push((
                Some(records::target(b, block).ok_or(INVALID)?),
                b.block(block).ok_or(INVALID)?,
            ));
        }
    }
    Ok(members)
}
impl Image {
    // External slots are allocated in host-key order before declaration traversal.
    pub(super) fn external_types(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        all: &[OwnerId],
        role: BundleRole,
    ) -> Result<()> {
        let mut slots = BTreeMap::new();
        for &origin in all {
            if !matches!(origin.local.kind, ItemKind::Bus | ItemKind::Extern) {
                continue;
            }
            let (_, _, b) = r.universe.body(origin).ok_or(INVALID)?;
            let tab = i.tables.get(&origin.file).ok_or(INVALID)?;
            for (member, stmts) in bus_blocks(b, origin, Declaration::Extern)? {
                let m = if let Some(n) = &member {
                    tab.bus_members.get(&(origin, n.clone()))
                } else {
                    tab.externs.get(&origin)
                }
                .ok_or(INVALID)?;
                // Private host types, including secrets, must never enter a Mod image.
                if role == BundleRole::Mod
                    && (member.is_some()
                        || !i
                            .scopes
                            .get(&origin.file)
                            .and_then(|scope| scope.resolve_public(&m.name))
                            .is_some_and(|s| s.owner == origin))
                {
                    continue;
                }
                if slots
                    .insert(m.host_key.clone(), (origin, member, m, b, stmts))
                    .is_some()
                {
                    return Err(INVALID);
                }
            }
        }
        for (key, (origin, member, m, b, stmts)) in slots {
            let ty = self.field_type(i, r, origin, b, stmts)?;
            self.externs
                .insert(key, (origin, member, m.name.clone(), m.readonly, ty));
        }
        Ok(())
    }
    fn field_type(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        origin: OwnerId,
        b: &BodyHir,
        stmts: &[HirStmt],
    ) -> Result<u16> {
        let t = stmts
            .iter()
            .find_map(|s| {
                if let HirStmt::Type(t) = *s {
                    Some(t)
                } else {
                    None
                }
            })
            .ok_or(INVALID)?;
        self.annotation(i, r, origin, b, t)
    }
    fn payload(
        &mut self,
        i: &Inputs,
        r: &mut HirResolver<'_>,
        origin: OwnerId,
        b: &BodyHir,
        stmts: &[HirStmt],
    ) -> Result<Payload> {
        let mut fields = Vec::new();
        for stmt in stmts {
            if let HirStmt::Declare(Declaration::Payload, block) = *stmt {
                for s in b.block(block).ok_or(INVALID)? {
                    match *s {
                        HirStmt::Type(t) => {
                            fields.push((None, self.annotation(i, r, origin, b, t)?))
                        }
                        HirStmt::Declare(Declaration::Field, field) => fields.push((
                            Some(records::target(b, field).ok_or(INVALID)?),
                            self.field_type(i, r, origin, b, b.block(field).ok_or(INVALID)?)?,
                        )),
                        _ => {}
                    }
                }
            }
        }
        Ok(fields)
    }
}

// A root spread can specialize the native input protocol of a called template.
pub(super) fn native_inputs(
    i: &Inputs,
    owner: OwnerId,
    b: &BodyHir,
    node: &HirNode,
    callee: &BodyHir,
    types: &mut TypeArena,
    subst: &sema::types::TypeSubst,
) -> NativeInputs {
    let params = callee.params().values();
    let mut inputs = BTreeMap::new();
    if !params.iter().any(sema::resolve::is_root_props_param) {
        return inputs;
    }
    for s in b.block(node.children).unwrap_or_default() {
        let HirStmt::Control(Control::Actuals | Control::Scope, block) = *s else {
            continue;
        };
        for st in b.block(block).unwrap_or_default() {
            if let HirStmt::Attr(a) = *st
                && let Some(&HirAttr::Property(Some(k), e)) = b.attrs().get(a)
                && let Some(key) = b.text(k)
                && matches!(
                    key,
                    "value"
                        | "default_value"
                        | "key"
                        | "item_key"
                        | "preview_target"
                        | "multiple"
                        | "integer"
                        | "allow_empty"
                        | "selection_mode"
                )
                && !params.iter().any(|p| callee.text(p.name) == Some(key))
            {
                let ty = i
                    .typed
                    .get(&owner)
                    .and_then(|t| Some(types.import(&t.types, t.expr_type(e)?, subst)));
                let mode = match b.exprs().get(e) {
                    Some(HirExpr::Literal(Literal::Bool(true))) => "true",
                    Some(HirExpr::Literal(Literal::Bool(false))) => "false",
                    _ => sema::dot_member_name(b, e).unwrap_or_default(),
                };
                inputs.insert(key.to_owned(), (ty, mode.to_owned()));
            }
        }
    }
    inputs
}

// Literal row-template references are lexical entry points even when their
// containing component is later discarded by the application projection.
pub(super) use sema::lut::row_template_names as row_names;

fn writable_type(
    types: &mut TypeArena,
    body: &BodyHir,
    path: Block,
    mut ty: TypeId,
) -> Option<TypeId> {
    for &stmt in body.block(path)? {
        match stmt {
            HirStmt::Control(Control::Index, _) => ty = types.list_elem(ty)?,
            HirStmt::Control(Control::Field, field) => {
                let name = body.block(field)?.iter().find_map(|s| match *s {
                    HirStmt::Modifier(k) | HirStmt::Label(k) | HirStmt::Binder(k) => body.text(k),
                    _ => None,
                })?;
                for member in name.split('.') {
                    let (_, child) = types.field(ty, member)?;
                    ty = child;
                }
            }
            _ => {}
        }
    }
    Some(ty)
}

impl Image {
    // Only the previous specialization's entries can be stale. Avoid scanning
    // every other component's expressions when switching an owner.
    fn select_layout(&mut self, origin: OwnerId, rank: usize) {
        let previous = self.active_ranks.insert(origin, rank);
        if previous == Some(rank) {
            return;
        }
        if let Some(old) = previous.and_then(|r| self.projections.get(&r)) {
            for &(id, _) in &old.layouts {
                self.layouts.remove(&(origin, id));
            }
            for &(h, _) in &old.annotations {
                self.annotations.remove(&(origin, h));
            }
        }
        if let Some(p) = self.projections.get(&rank) {
            if p.subst.is_empty() {
                self.substitutions.remove(&origin);
            } else {
                self.substitutions.insert(origin, p.subst.clone());
            }
            for &(id, ty) in &p.layouts {
                self.layouts.insert((origin, id), ty);
            }
            for &(t, ty) in &p.annotations {
                self.annotations.insert((origin, t), ty);
            }
        }
    }

    pub(super) fn activate(&mut self, origin: OwnerId, rank: usize) {
        self.select_layout(origin, rank);
        if let Some(p) = self.projections.get(&rank) {
            self.next_slot = p.slot;
            self.next_state = p.state.max(self.global_state_end);
            for (event, payload) in &p.events {
                self.events.insert((origin, event.clone()), payload.clone());
            }
            for (handle, outputs) in &p.outputs {
                self.outputs
                    .insert((origin, handle.clone()), outputs.clone());
            }
        }
    }
}

// The node arena is post-order. Follow block handles to recover evaluation order.
enum Step {
    Node(NodeId),
    Channel(Block),
}
fn call_order(b: &BodyHir, pruned_ifs: &HashMap<Block, bool>) -> Result<Vec<(Step, u16)>> {
    let mut calls = Vec::new();
    let mut pending = b
        .block(b.root().fields)
        .ok_or(INVALID)?
        .iter()
        .rev()
        .copied()
        .collect::<Vec<_>>();
    let mut before = 0u16;
    while let Some(stmt) = pending.pop() {
        if let HirStmt::Control(Control::If, block) = stmt {
            let stmts = b.block(block).ok_or(INVALID)?;
            let mut seen_scopes = 0usize;
            let branch = pruned_ifs.get(&block).copied();
            let mut children = Vec::new();
            for &s in stmts {
                match s {
                    HirStmt::Control(Control::Scope | Control::Handler, _) => {
                        seen_scopes += 1;
                        if seen_scopes == 2 && branch == Some(false) {
                            continue;
                        }
                        children.push(s);
                    }
                    HirStmt::Control(Control::Else, _) if branch == Some(true) => {}
                    _ => children.push(s),
                }
            }
            pending.extend(children.into_iter().rev());
            continue;
        }
        let block = match stmt {
            HirStmt::Node(node) => {
                calls.push((Step::Node(node), before));
                b.nodes().get(node).ok_or(INVALID)?.children
            }
            HirStmt::Control(op, block) => {
                let fields = b.block(block).ok_or(INVALID)?;
                if matches!(op, Control::Consume(_) | Control::Provide(_)) {
                    calls.push((Step::Channel(block), before));
                }
                let n = match op {
                    Control::Bind(false)
                        if fields.iter().any(|s| matches!(s, HirStmt::Binder(_))) =>
                    {
                        1
                    }
                    Control::Consume(_) => 1,
                    Control::For => short(
                        fields
                            .iter()
                            .filter(|s| matches!(s, HirStmt::Pattern(_)))
                            .count(),
                    )?,
                    _ => 0,
                };
                before = before.checked_add(n).ok_or(CAP)?;
                block
            }
            HirStmt::ValueArm(block) => block,
            HirStmt::Slot(id) => b.slots().get(id).ok_or(INVALID)?.contract,
            HirStmt::Forward(h) => b.forwards().get(h).ok_or(INVALID)?.payload,
            _ => continue,
        };
        pending.extend(b.block(block).ok_or(INVALID)?.iter().rev().copied());
    }
    Ok(calls)
}

impl Image {
    pub(super) fn prelude(&mut self, name: &str) -> Result<u16> {
        self.types.prelude_enum(name).map_err(|_| INVALID)
    }
}
