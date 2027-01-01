//! Ordered effective properties at an attachment site, with a bounded boolean truth table.
use super::*;
use fret_syntax::BuiltinDirective as D;
fn atom(b: &BodyHir, id: ExprId) -> Option<(String, &str)> {
    match *b.exprs().get(id)? {
        HirExpr::DotMember { name, .. } if sema::lut::pseudo::<u32>(b.text(name)?).is_some() => {
            Some((String::new(), b.text(name)?))
        }
        HirExpr::Field { field, .. } => Some((
            match b.state_receiver(id)? {
                crate::hir::StateReceiver::Handle(h) => format!("&{}", b.text(h)?),
                crate::hir::StateReceiver::Scope(h) => format!("scope::{}", b.text(h)?),
            },
            b.text(field)?,
        )),
        _ => None,
    }
}
const ALL: u64 = u64::MAX;
pub(super) type Bindings = BTreeMap<String, String>;
#[derive(Clone, Copy)]
pub(super) struct Value<'a> {
    pub b: &'a BodyHir,
    pub e: ExprId,
    pub owner: OwnerId,
}
impl<'a> Value<'a> {
    pub fn dot(self) -> Option<&'a str> {
        sema::dot_member_name(self.b, self.e)
    }
    pub fn number(self) -> Option<(f64, &'a str)> {
        numeric(self.b, self.e)
    }
    pub fn literal(self) -> Option<&'a str> {
        match *self.b.exprs().get(sema::unwrap_group(self.b, self.e))? {
            HirExpr::Literal(
                Literal::Color(k) | Literal::Length(k) | Literal::Int(k) | Literal::Str(k),
            ) => self.b.text(k),
            _ => None,
        }
    }
    pub fn same(self, other: Self) -> bool {
        if self.owner == other.owner && self.e == other.e {
            return true;
        }
        if let (Some(a), Some(b)) = (self.literal(), other.literal()) {
            return a == b;
        }
        if let (Some(&HirExpr::TokenRef(a, _)), Some(&HirExpr::TokenRef(b, _))) =
            (self.b.exprs().get(self.e), other.b.exprs().get(other.e))
        {
            return self.owner.file == other.owner.file
                && a.get(self.b.names())
                    .unwrap_or_default()
                    .iter()
                    .map(|&k| self.b.text(k))
                    .eq(b
                        .get(other.b.names())
                        .unwrap_or_default()
                        .iter()
                        .map(|&k| other.b.text(k)));
        }
        false
    }
    pub fn clamp(self) -> Option<[Option<Self>; 3]> {
        let HirExpr::Call { callee, args } =
            *self.b.exprs().get(sema::unwrap_group(self.b, self.e))?
        else {
            return None;
        };
        Some(
            sema::size_clamp(
                &sema::body_path_string(self.b, callee)?,
                args.get(self.b.args())?,
            )?
            .map(|id| id.map(|e| Self { e, ..self })),
        )
    }
    pub fn variants(self) -> impl Iterator<Item = Self> {
        branches(self.b, self.e)
            .into_iter()
            .map(move |e| Self { e, ..self })
    }
}
#[derive(Clone, Copy)]
pub(super) struct Prop<'a> {
    pub key: &'a str,
    pub val: Value<'a>,
    pub id: Handle<HirAttr>,
    pub mask: u64,
    pub order: usize,
    /// An enclosing guard explicitly mentions the local disabled state.
    pub authored_disabled: bool,
    tier: u8,
}
#[derive(Default, Clone)]
pub(super) struct Styles<'a> {
    pub props: Vec<Prop<'a>>,
    pub guards: Vec<u64>,
    pub axes: BTreeMap<String, u64>,
    pub skinned: bool,
    pub transition: Option<(OwnerId, Handle<Attachment>, u64)>,
    cascade: sema::lut::Cascade,
    explicit: Vec<String>,
    lets: sema::lut::LetEnv,
    pub uncertain: bool,
    budget: usize,
}
fn discrete(b: &BodyHir, e: ExprId, env: &Bindings) -> Option<String> {
    match *b.exprs().get(sema::unwrap_group(b, e))? {
        HirExpr::Ident(k) => env.get(b.text(k)?).cloned(),
        HirExpr::Literal(Literal::Bool(v)) => Some(v.to_string()),
        HirExpr::DotMember { name, .. } => Some(format!(".{}", b.text(name)?)),
        _ => None,
    }
}
impl<'a> Styles<'a> {
    pub fn get(&self, name: &str) -> Option<Value<'a>> {
        self.props
            .iter()
            .rev()
            .find(|p| p.mask == ALL && p.key == name)
            .map(|p| p.val)
    }
    pub fn axis(&self, name: &str) -> Option<Value<'a>> {
        self.props
            .iter()
            .rev()
            .find(|p| {
                p.mask == ALL && (p.key == name || p.key == "size" && p.val.dot() != Some("Icon"))
            })
            .map(|p| p.val)
    }
    pub fn mask(&self, k: &str) -> u64 {
        self.axes.get(k).copied().unwrap_or_default()
    }
    pub fn requires(&self, g: u64, k: &str) -> bool {
        g != 0 && g & !self.mask(k) == 0
    }
    pub fn state_change(&self, g: u64) -> bool {
        self.axes.iter().any(|(k, &mask)| {
            k.starts_with('.')
                && !matches!(
                    k.as_str(),
                    ".high_contrast" | ".reduced_motion" | ".first_item" | ".last_item"
                )
                && g & mask & !((g & !mask) << mask.trailing_zeros()) != 0
        })
    }
    pub fn visual(&self, g: u64) -> bool {
        self.axes
            .iter()
            .any(|(k, m)| k.starts_with('.') && (g & m == 0 || g & !m == 0))
    }
    fn guard(&mut self, b: &BodyHir, e: ExprId, env: &Bindings) -> u64 {
        crate::hir::worklist::run::<_, _, u64>(
            self,
            (e, self.lets.len()),
            async |mut frame, (e, end)| {
                let (e, end) = sema::lut::guard_operand(b, e, &frame.lets, end);
                if let Some((source, name)) = atom(b, e) {
                    let mut mask = frame.axis_mask(format!("{source}.{name}"), false);
                    if mask != ALL
                        && sema::lut::pseudo::<u32>(name).unwrap_or_default()
                            & sema::lut::TRANSIENT_INTERACTIVE
                            != 0
                        && !frame.explicit.contains(&source)
                    {
                        mask &= frame.axis_mask(format!("{source}.disabled"), true);
                    }
                    return mask;
                }
                let mut negate = false;
                let key = match b.exprs().get(e) {
                    Some(&HirExpr::Unary {
                        op: UnaryOp::Not,
                        expr,
                    }) => return !frame.child((expr, end)).await,
                    Some(&HirExpr::Binary {
                        op: BinaryOp::And,
                        lhs,
                        rhs,
                    }) => return frame.child((lhs, end)).await & frame.child((rhs, end)).await,
                    Some(&HirExpr::Binary {
                        op: BinaryOp::Or,
                        lhs,
                        rhs,
                    }) => return frame.child((lhs, end)).await | frame.child((rhs, end)).await,
                    Some(&HirExpr::Binary {
                        op: op @ (BinaryOp::Equal | BinaryOp::NotEqual),
                        lhs,
                        rhs,
                    }) => {
                        negate = op == BinaryOp::NotEqual;
                        let boolean = |id| {
                            let (id, _) = sema::lut::guard_operand(b, id, &frame.lets, end);
                            if let Some(&HirExpr::Ident(key)) = b.exprs().get(id)
                                && let Some(name) = b.text(key)
                            {
                                return matches!(env.get(name).map(String::as_str), Some("true" | "false"))
                                || b.params().values().iter().any(|p| {
                                    b.text(p.name) == Some(name)
                                        && matches!(p.ty.and_then(|t| b.types().get(t)),
                                            Some(HirType::Named { path, nullable: false, .. })
                                            if sema::nominal_name(b, *path).as_deref() == Some("Bool"))
                                });
                            }
                            atom(b, id).is_some()
                                || matches!(
                                    b.exprs().get(id),
                                    Some(
                                        HirExpr::Literal(Literal::Bool(_))
                                            | HirExpr::Unary {
                                                op: UnaryOp::Not,
                                                ..
                                            }
                                            | HirExpr::Binary {
                                                op: BinaryOp::And
                                                    | BinaryOp::Or
                                                    | BinaryOp::Equal
                                                    | BinaryOp::NotEqual
                                                    | BinaryOp::Less
                                                    | BinaryOp::LessEqual
                                                    | BinaryOp::Greater
                                                    | BinaryOp::GreaterEqual,
                                                ..
                                            }
                                    )
                                )
                        };
                        // Equality is type-checked. Either Bool operand establishes
                        // the domain, including a pseudo compared with a model field.
                        if boolean(lhs) || boolean(rhs) {
                            let xor = frame.child((lhs, end)).await ^ frame.child((rhs, end)).await;
                            return if negate { xor } else { !xor };
                        }
                        if let (Some(a), Some(z)) = (discrete(b, lhs, env), discrete(b, rhs, env))
                            && a.starts_with('.')
                            && z.starts_with('.')
                        {
                            return if (a == z) == (op == BinaryOp::Equal) {
                                ALL
                            } else {
                                0
                            };
                        }
                        format!(
                            "{:?}={:?}",
                            sema::body_path_string(b, lhs),
                            discrete(b, rhs, env)
                        )
                    }
                    Some(&HirExpr::Binary {
                        op:
                            op @ (BinaryOp::Less
                            | BinaryOp::LessEqual
                            | BinaryOp::Greater
                            | BinaryOp::GreaterEqual),
                        lhs,
                        rhs,
                    }) => {
                        let side = |x| {
                            discrete(b, x, env)
                                .or_else(|| sema::body_path_string(b, x))
                                .or_else(|| match *b.exprs().get(sema::unwrap_group(b, x))? {
                                    HirExpr::Literal(
                                        Literal::Color(k)
                                        | Literal::Length(k)
                                        | Literal::Int(k)
                                        | Literal::Float(k)
                                        | Literal::Str(k),
                                    ) => b.text(k).map(str::to_owned),
                                    _ => None,
                                })
                                .unwrap_or_else(|| format!("?{}", x.index()))
                        };
                        format!("{op:?}({},{})", side(lhs), side(rhs))
                    }
                    Some(&HirExpr::TokenRef(s, _))
                        if s.get(b.names())
                            .and_then(|s| s.last())
                            .and_then(|k| b.text(*k))
                            == Some("prefers_high_contrast") =>
                    {
                        ".high_contrast".into()
                    }
                    _ => discrete(b, e, env)
                        .or_else(|| sema::body_path_string(b, e))
                        .unwrap_or_else(|| format!("?{}", e.index())),
                };
                match key.as_str() {
                    "true" => return ALL,
                    "false" => return 0,
                    _ => {}
                }
                frame.axis_mask(key, negate)
            },
        )
    }
    fn axis_mask(&mut self, key: String, negate: bool) -> u64 {
        let n = self.axes.len();
        if n >= 6 && !self.axes.contains_key(&key) {
            self.uncertain = true;
            return ALL;
        }
        let result = *self.axes.entry(key).or_insert_with(|| {
            (0..64)
                .filter(|i| i & (1 << n) != 0)
                .fold(0, |m, i| m | (1 << i))
        });
        if negate { !result } else { result }
    }
    pub fn collect(
        u: &sema::SemaUniverse<'a>,
        owner: OwnerId,
        b: &'a BodyHir,
        block: Block,
        skin: Option<ExprId>,
    ) -> Self {
        Self::collect_with_env(u, owner, b, block, skin, &Bindings::new())
    }
    pub fn collect_with_env(
        u: &sema::SemaUniverse<'a>,
        owner: OwnerId,
        b: &'a BodyHir,
        block: Block,
        skin: Option<ExprId>,
        env: &Bindings,
    ) -> Self {
        let mut s = Self {
            budget: 512,
            skinned: skin.is_some(),
            ..Self::default()
        };
        if let Some(e) = skin {
            s.selector(u, Value { owner, b, e }, ALL, env, 0)
        }
        s.read(u, owner, b, block, ALL, env, 0);
        s.props.sort_by_key(|p| p.tier);
        s
    }
    /// Splices `other`'s props at index `at`, remapping `other`'s guard masks into `self.axes`.
    pub fn splice_props(&mut self, at: usize, mut other: Self) {
        self.uncertain |= other.uncertain;
        if other.axes.is_empty() {
            self.props.splice(at..at, other.props);
            return;
        }
        if self.axes.is_empty() {
            self.axes = other.axes;
            self.props.splice(at..at, other.props);
            return;
        }
        let mut axis_map = Vec::with_capacity(other.axes.len());
        for (key, other_mask) in &other.axes {
            let self_mask = self.axis_mask(key.clone(), false);
            axis_map.push((*other_mask, self_mask));
        }
        for p in &mut other.props {
            if p.mask == ALL || p.mask == 0 {
                continue;
            }
            if self.uncertain {
                p.mask = ALL;
                continue;
            }
            let mut remapped = 0u64;
            for bit in 0..64u32 {
                if (p.mask >> bit) & 1 == 0 {
                    continue;
                }
                let mut state_mask = ALL;
                for &(om, sm) in &axis_map {
                    if (om >> bit) & 1 != 0 {
                        state_mask &= sm;
                    } else {
                        state_mask &= !sm;
                    }
                }
                remapped |= state_mask;
            }
            p.mask = remapped;
        }
        self.props.splice(at..at, other.props);
    }
    fn selector(
        &mut self,
        u: &sema::SemaUniverse<'a>,
        v: Value<'a>,
        mask: u64,
        env: &Bindings,
        depth: u8,
    ) {
        if depth > 32 || mask == 0 {
            return;
        }
        let Value { owner, b, e } = v;
        match b.exprs().get(sema::unwrap_group(b, e)) {
            Some(&HirExpr::List(args)) => {
                for e in args
                    .get(b.args())
                    .unwrap_or_default()
                    .iter()
                    .filter_map(arg_value)
                {
                    self.selector(u, Value { e, ..v }, mask, env, depth + 1)
                }
            }
            Some(&HirExpr::Ternary {
                cond,
                then_expr,
                else_expr,
            }) => {
                let g = self.guard(b, cond, env);
                self.selector(u, Value { e: then_expr, ..v }, mask & g, env, depth + 1);
                self.selector(u, Value { e: else_expr, ..v }, mask & !g, env, depth + 1)
            }
            Some(&HirExpr::Binary {
                op: BinaryOp::Coalesce,
                lhs,
                rhs,
            }) => {
                self.selector(u, Value { e: lhs, ..v }, mask, env, depth + 1);
                if branches(b, lhs)
                    .iter()
                    .any(|&i| matches!(b.exprs().get(i), Some(HirExpr::Literal(Literal::Null))))
                {
                    self.selector(u, Value { e: rhs, ..v }, mask, env, depth + 1)
                }
            }
            Some(&HirExpr::Match { input, arms }) => {
                for arm in b.block(arms).unwrap_or_default() {
                    if let HirStmt::ValueArm(a) = *arm
                        && let Some(e) = result(b, a)
                    {
                        if let Some(HirExpr::Literal(Literal::Bool(cond)))=b.exprs().get(input) && b.block(a).unwrap_or_default().iter().any(|s| {
                            let HirStmt::Pattern(p)=*s else{return false};
                            matches!(b.patterns().get(p),Some(HirPattern::Literal(Literal::Bool(c),_)) if c!=cond)
                        }){continue;}
                        self.selector(u, Value { e, ..v }, mask, env, depth + 1)
                    }
                }
            }
            other => {
                let (name, args) = match other {
                    Some(&HirExpr::Call { callee, args }) => {
                        (callee, args.get(b.args()).unwrap_or_default())
                    }
                    _ => (sema::unwrap_group(b, e), &[][..]),
                };
                if let Some(n) = sema::body_path_string(b, name)
                    && let Some(s) = u.resolve(owner.file, &n)
                {
                    self.skin(u, s.owner, bindings(b, args.iter(), env), mask, depth + 1)
                }
            }
        }
    }
    fn skin(
        &mut self,
        u: &sema::SemaUniverse<'a>,
        owner: OwnerId,
        mut env: Bindings,
        mask: u64,
        depth: u8,
    ) {
        if owner.local.kind != ItemKind::Skin {
            return;
        }
        let Some((_, _, b)) = u.body(owner) else {
            return;
        };
        for p in b.params().values() {
            if let Some(k) = b.text(p.name)
                && let Some(v) = p.default.and_then(|e| discrete(b, e, &env))
            {
                env.entry(k.to_owned()).or_insert(v);
            }
        }
        let caller = std::mem::take(&mut self.lets);
        self.read(u, owner, b, b.root().fields, mask, &env, depth);
        self.lets = caller;
    }
    #[allow(clippy::too_many_arguments)]
    fn read(
        &mut self,
        u: &sema::SemaUniverse<'a>,
        owner: OwnerId,
        b: &'a BodyHir,
        block: Block,
        mask: u64,
        env: &Bindings,
        depth: u8,
    ) {
        if depth > 48 || mask == 0 || self.budget == 0 {
            return;
        }
        self.budget -= 1;
        let mark = self.lets.len();
        for &s in b.block(block).unwrap_or_default() {
            match s {
                HirStmt::Declare(crate::hir::Declaration::Let, binding) => {
                    if let Some(entry) = sema::lut::let_binding(b, binding) {
                        self.lets.push(entry);
                    }
                }
                HirStmt::Control(Control::Scope | Control::Actuals, a) => {
                    self.read(u, owner, b, a, mask, env, depth + 1)
                }
                HirStmt::Skin(h) => {
                    if let Some(s) = b.skins().get(h) {
                        self.read(u, owner, b, s.effects, mask, env, depth + 1)
                    }
                }
                HirStmt::Rule(h) => {
                    if let Some(rule) = b.rules().get(h) {
                        let mut remaining = mask;
                        let parent = self.cascade;
                        let mut previous = parent;
                        for (condition, block) in sema::rule_branches(b, rule) {
                            let explicit = self.explicit.len();
                            let mut g = ALL;
                            self.cascade = parent.otherwise(previous);
                            if let Some(e) = condition {
                                let mut axes = 0;
                                let mut pending = vec![(e, self.lets.len())];
                                let mut seen = std::collections::BTreeSet::new();
                                while let Some((id, end)) = pending.pop() {
                                    let (id, end) =
                                        sema::lut::guard_operand(b, id, &self.lets, end);
                                    if !seen.insert((id, end)) {
                                        continue;
                                    }
                                    sema::expr::visit_expr(b, id, |id, x| {
                                        if matches!(x, HirExpr::Ident(_)) {
                                            pending.push((id, end));
                                        }
                                        if let Some((source, "disabled")) = atom(b, id) {
                                            self.explicit.push(source);
                                        }
                                        let name = match x {
                                            HirExpr::DotMember { name, .. } => b.text(name),
                                            HirExpr::Field { field, .. }
                                                if b.state_receiver(id).is_some() =>
                                            {
                                                b.text(field)
                                            }
                                            HirExpr::TokenRef(s, _)
                                                if sema::lut::is_env_preference_token(b, s) =>
                                            {
                                                Some("high_contrast")
                                            }
                                            _ => None,
                                        };
                                        axes |= match name {
                                            Some("high_contrast" | "reduced_motion") => {
                                                sema::lut::PREFERENCE
                                            }
                                            Some(n) => {
                                                sema::lut::pseudo::<u32>(n).unwrap_or_default()
                                            }
                                            None => 0,
                                        };
                                        false
                                    });
                                }
                                g = self.guard(b, e, env);
                                self.cascade = parent.child(
                                    axes,
                                    sema::lut::enabled_only(b, e, &self.lets),
                                    sema::lut::preference_override(b, e, &self.lets),
                                );
                                // Inline model guards share the authored ordering of interactive
                                // rules. Static skin parameters belong to the variant layer.
                                if self.cascade.tier == 0
                                    && !self.skinned
                                    && b.root().kind != ItemKind::Skin
                                {
                                    self.cascade.tier = 1;
                                }
                            }
                            g &= remaining;
                            remaining &= !g;
                            if g != 0 {
                                self.guards.push(g);
                                self.read(u, owner, b, block, g, env, depth + 1);
                            }
                            self.explicit.truncate(explicit);
                            previous = self.cascade;
                            self.cascade = parent;
                        }
                    }
                }
                HirStmt::SkinMatch(id) => {
                    if let Some(m) = b.skin_matches().get(id) {
                        let mut remaining = mask;
                        for arm in sema::rule_blocks(b, s) {
                            let test = b.block(arm).unwrap_or_default().iter().find_map(|s| {
                                if let HirStmt::Pattern(p) = *s {
                                    Some(p)
                                } else {
                                    None
                                }
                            });
                            let hit = test.and_then(|p| pattern(b, p, m.input, env));
                            let g = match hit {
                                Some(true) => remaining,
                                Some(false) => 0,
                                None => {
                                    // Both Boolean arms partition one axis, including
                                    // when the input is a lexical alias of a pseudo.
                                    let axis = match test.and_then(|p| b.patterns().get(p)) {
                                        Some(HirPattern::Literal(Literal::Bool(value), _)) => {
                                            let input = self.guard(b, m.input, env);
                                            if *value { input } else { !input }
                                        }
                                        _ => self.axis_mask(
                                            format!("match:{}:{test:?}", m.input.index()),
                                            false,
                                        ),
                                    };
                                    remaining & axis
                                }
                            };
                            remaining &= !g;
                            self.read(u, owner, b, arm, g, env, depth + 1);
                        }
                    }
                }
                HirStmt::Control(Control::Spread(_), a) => {
                    if let Some(n) = block_name(b, a)
                        .map(str::to_owned)
                        .or_else(|| result(b, a).and_then(|e| sema::body_path_string(b, e)))
                        && let Some(s) = u.resolve(owner.file, &n)
                    {
                        let args = b.block(a).unwrap_or_default().iter().filter_map(|x| {
                            if let HirStmt::Argument(h) = *x {
                                b.args().get(h.index())
                            } else {
                                None
                            }
                        });
                        self.skin(u, s.owner, bindings(b, args, env), mask, depth + 1)
                    }
                }
                HirStmt::Attr(id) => {
                    if let Some(&HirAttr::Property(Some(k), e)) = b.attrs().get(id)
                        && let Some(key) = b.text(k)
                    {
                        self.props.push(Prop {
                            order: self.props.len(),
                            authored_disabled: self.explicit.iter().any(String::is_empty),
                            tier: self.cascade.tier,
                            key,
                            val: Value { b, owner, e },
                            id,
                            mask,
                        })
                    }
                }
                HirStmt::Attach(h) => {
                    if let Some(a) = b.attachments().get(h)
                        && a.kind == AttachmentKind::Directive(D::Transition)
                    {
                        let arg = |name: &str| {
                            a.args.get(b.args())?.iter().find_map(|v| match *v {
                                HirArg::Named(k, e) if b.text(k) == Some(name) => Some(e),
                                _ => None,
                            })
                        };
                        if arg("prop").and_then(|e| sema::dot_member_name(b, e)) == Some("bg") {
                            if arg("duration").is_some_and(|e| {
                                branches(b, e)
                                    .iter()
                                    .all(|&e| zero_duration(u, owner, b, e, 0))
                            }) {
                                if let Some(t) = self.transition.as_mut() {
                                    t.2 &= !mask;
                                }
                            } else {
                                self.transition = Some((owner, h, mask))
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        self.lets.truncate(mark);
    }
}
fn bindings<'a>(b: &BodyHir, args: impl Iterator<Item = &'a HirArg>, env: &Bindings) -> Bindings {
    crate::collect_btree_map(args.filter_map(|a| {
        match *a {
            HirArg::Named(k, e) => Some((
                b.text(k)?.to_owned(),
                // A supplied dynamic argument still replaces the parameter default.
                discrete(b, e, env)
                    .or_else(|| sema::body_path_string(b, e))
                    .unwrap_or_else(|| format!("?{}", e.index())),
            )),
            _ => None,
        }
    }))
}

fn zero_duration(
    u: &sema::SemaUniverse<'_>,
    owner: OwnerId,
    b: &BodyHir,
    e: ExprId,
    depth: u8,
) -> bool {
    if let Some((n, _)) = numeric(b, e) {
        return n == 0.;
    }
    if depth < 12
        && let Some(path) = sema::body_path_string(b, e)
        && let Some(sym) = u.resolve(owner.file, &path)
        && sym.kind == ItemKind::Const
        && let Some((_, _, b)) = u.body(sym.owner)
        && let Some(e) = result(b, b.root().fields)
    {
        return zero_duration(u, sym.owner, b, e, depth + 1);
    }
    false
}

fn pattern(b: &BodyHir, p: Handle<HirPattern>, input: ExprId, env: &Bindings) -> Option<bool> {
    let pats = |a| {
        b.block(a)
            .unwrap_or_default()
            .iter()
            .filter_map(|s| match *s {
                HirStmt::Pattern(p) => Some(p),
                _ => None,
            })
    };
    crate::hir::worklist::run(&mut (), (p, input), async |mut frame, (p, input)| match *b
        .patterns()
        .get(p)?
    {
        HirPattern::Bind(_) => Some(true),
        HirPattern::Variant(e, _, _) => Some(discrete(b, input, env)? == discrete(b, e, env)?),
        HirPattern::Literal(Literal::Bool(v), _) => {
            Some(discrete(b, input, env)?.parse::<bool>().ok()? == v)
        }
        HirPattern::Alternative(a) => {
            for p in pats(a) {
                if frame.child((p, input)).await? {
                    return Some(true);
                }
            }
            Some(false)
        }
        HirPattern::Tuple(a) => {
            let HirExpr::Tuple(args) = *b.exprs().get(input)? else {
                return None;
            };
            for (p, arg) in pats(a).zip(args.get(b.args())?) {
                let HirArg::Value(e) = *arg else { return None };
                if !frame.child((p, e)).await? {
                    return Some(false);
                }
            }
            Some(true)
        }
        _ => None,
    })
}
