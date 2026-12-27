//! Exhaustive traversal from each declaration. Check structural operands, pool
//! coverage and location alignment independently of the lowering stack.
use super::*;
use HirExpr as E;
use HirStmt as S;
use rustc_hash::FxHashSet;
impl Lowered {
    /// Reject detached records, invalid handles and malformed operands.
    pub fn validate(&self) -> Result<(), ArenaError> {
        if self.hir.bodies().len() != self.items.items().len()
            || self.source_map.len() != self.hir.bodies().len()
        {
            return Err(ArenaError);
        }
        for (id, h) in self.items.items().iter() {
            let b = self.hir.body(id).ok_or(ArenaError)?;
            if b.root().kind != h.key.kind
                || !self.source_map.aligned(id, b)
                || self.items.binders(id).is_none_or(|binders| {
                    binders.len() != self.source_map.anchors(id, Anchor::DeclBinder).count()
                })
                || !b.reachable()
            {
                return Err(ArenaError);
            }
        }
        Ok(())
    }
}
impl BodyHir {
    fn reachable(&self) -> bool {
        let mut seen = FxHashSet::default();
        let mut blocks = FxHashSet::default();
        let mut covered = vec![false; self.stmts().len()];
        let mut long = 0;
        let mut args = FxHashSet::default();
        let mut caps = FxHashSet::default();
        let mut branches = FxHashSet::default();
        let mut patches = FxHashSet::default();
        let mut entries = FxHashSet::default();
        let mut names = FxHashSet::default();
        let mut paths = FxHashSet::default();
        let mut work = vec![S::Control(Control::Scope, self.root().fields)];
        macro_rules! check {
            ($condition:expr) => {
                if !$condition {
                    return false;
                }
            };
        }
        macro_rules! get {
            ($v:expr) => {
                match $v {
                    Some(x) => x,
                    None => return false,
                }
            };
        }
        macro_rules! symbol {
            ($s:expr) => {
                check!(self.text($s).is_some())
            };
        }
        macro_rules! block {
            ($b:expr) => {{
                let block = $b;
                if !block.is_empty() {
                    check!(blocks.insert(block));
                    let range = get!(self.block_range(block));
                    let values = get!(range.get(self.stmts()));
                    long += usize::from(block.0 & 255 == 0);
                    for flag in &mut covered[range.start()..range.start() + range.len()] {
                        check!(!*flag);
                        *flag = true;
                    }
                    work.extend(values);
                }
            }};
        }
        macro_rules! segments {
            ($s:expr) => {{
                let s = $s;
                check!(!s.is_empty());
                for (i, &n) in get!(s.get(self.names())).iter().enumerate() {
                    names.insert(i + s.start());
                    symbol!(n);
                }
            }};
        }
        macro_rules! arguments {
            ($a:expr) => {{
                let a = $a;
                check!(a.get(self.args()).is_some());
                for i in a.start()..a.start() + a.len() {
                    work.push(S::Argument(get!(Handle::new(i))))
                }
            }};
        }
        macro_rules! capabilities {
            ($c:expr) => {
                if let Some(range) = $c {
                    for (i, cap) in get!(range.get(self.caps().values())).iter().enumerate() {
                        check!(caps.insert(range.start() + i));
                        symbol!(cap.name);
                        if !cap.exclusions.is_empty() {
                            segments!(cap.exclusions);
                        } else {
                            check!(cap.exclusions.get(self.names()).is_some());
                        }
                    }
                }
            };
        }
        macro_rules! nominal {
            ($n:expr) => {
                match $n {
                    Nominal::Path(e) => work.push(S::Expr(e)),
                    Nominal::Name(s) => symbol!(s),
                }
            };
        }
        while let Some(stmt) = work.pop() {
            if matches!(
                stmt,
                S::Expr(_)
                    | S::Node(_)
                    | S::Attr(_)
                    | S::Param(_)
                    | S::Part(_)
                    | S::Forward(_)
                    | S::Slot(_)
                    | S::Pattern(_)
                    | S::Type(_)
                    | S::Attach(_)
                    | S::Suffix(_)
                    | S::Skin(_)
                    | S::SkinMatch(_)
                    | S::Rule(_)
            ) && !seen.insert(stmt)
            {
                return false;
            }
            match stmt {
                S::StateScope(name) => symbol!(name),
                S::SkinMatch(id) => {
                    let SkinMatch { input, arms } = *get!(self.skin_matches().get(id));
                    work.push(S::Expr(input));
                    for arm in get!(self.block(arms)) {
                        let S::Control(Control::Arm, b) = *arm else {
                            return false;
                        };
                        check!(matches!(
                            self.block(b),
                            Some([S::Pattern(_), S::Control(Control::Scope, _)])
                        ));
                    }
                    block!(arms)
                }
                S::Control(_, b) | S::Motion(_, b) | S::Declare(_, b) | S::ApplyAt(_, b) => {
                    block!(b)
                }
                S::ValueArm(b) => {
                    check!(matches!(self.block(b), Some([S::Pattern(_), S::Expr(_)])));
                    block!(b)
                }
                S::HostBinding(n) | S::Label(n) | S::Binder(n) | S::Modifier(n) | S::Generic(n) => {
                    symbol!(n)
                }
                S::Error | S::Visibility(_) => (),
                S::Wraps(e, wire) => {
                    check!(wire.is_none_or(|w| w.spec().is_some()));
                    work.push(S::Expr(e))
                }
                S::Expr(id) => {
                    let expr = *get!(self.exprs().get(id));
                    match expr {
                        E::Ident(s) | E::HandleRef(s) => symbol!(s),
                        E::Path(s) => segments!(s),
                        E::TokenRef(s, ns) => {
                            check!((ns as usize) < s.len());
                            segments!(s)
                        }
                        E::Specialized(p) => {
                            paths.insert(p);
                            let path = get!(self.paths().get(p));
                            segments!(path.segments);
                            block!(path.arguments)
                        }
                        E::Literal(l) => check!(self.literal_valid(l)),
                        E::Error => (),
                        E::DotMember {
                            name,
                            has_argument_list,
                            args,
                        } => {
                            symbol!(name);
                            check!(has_argument_list || args.is_empty());
                            arguments!(args)
                        }
                        E::Call { callee, args } => {
                            check!(matches!(
                                self.exprs().get(callee),
                                Some(E::Ident(_) | E::Path(_) | E::Specialized(_))
                            ));
                            work.push(S::Expr(callee));
                            arguments!(args)
                        }
                        E::Unary { expr, .. } | E::Group(expr) => work.push(S::Expr(expr)),
                        E::Field { base, field, .. } => {
                            symbol!(field);
                            work.push(S::Expr(base))
                        }
                        E::Index {
                            base: lhs,
                            index: rhs,
                            ..
                        }
                        | E::Binary { lhs, rhs, .. } => work.extend([S::Expr(lhs), S::Expr(rhs)]),
                        E::Ternary {
                            cond,
                            then_expr,
                            else_expr,
                        } => work.extend([S::Expr(cond), S::Expr(then_expr), S::Expr(else_expr)]),
                        E::List(a) | E::Tuple(a) | E::Record(a) | E::FmtString(a) => {
                            for arg in get!(a.get(self.args())) {
                                check!(matches!(
                                    (expr, arg),
                                    (E::List(_), HirArg::Value(_) | HirArg::Spread(_))
                                        | (E::Tuple(_), HirArg::Value(_))
                                        | (E::Record(_), HirArg::Named(..) | HirArg::Spread(_))
                                        | (
                                            E::FmtString(_),
                                            HirArg::Text(_)
                                                | HirArg::Escape(_)
                                                | HirArg::Interpolate(..)
                                        )
                                ))
                            }
                            arguments!(a)
                        }
                        E::Match { input, arms } => {
                            work.push(S::Expr(input));
                            check!(
                                get!(self.block(arms))
                                    .iter()
                                    .all(|s| matches!(s, S::ValueArm(_)))
                            );
                            block!(arms)
                        }
                        E::Block(b) => block!(b),
                        E::Lambda { params, body } => {
                            block!(params);
                            work.push(S::Expr(body))
                        }
                    }
                }
                S::Argument(a) => {
                    check!(args.insert(a));
                    match *get!(self.args().get(a.index())) {
                        HirArg::Value(e) | HirArg::Spread(e) => work.push(S::Expr(e)),
                        HirArg::Named(n, e) => {
                            symbol!(n);
                            work.push(S::Expr(e))
                        }
                        HirArg::Text(t) | HirArg::Escape(t) => symbol!(t),
                        HirArg::Interpolate(e, p) => {
                            if let Some(n) = p {
                                symbol!(n)
                            }
                            work.push(S::Expr(e))
                        }
                    }
                }
                S::Type(t) => match *get!(self.types().get(t)) {
                    HirType::Named { path, args, .. } => {
                        nominal!(path);
                        block!(args)
                    }
                    HirType::Group(b, _) | HirType::Tuple(b, _) => block!(b),
                    HirType::Error => (),
                },
                S::Pattern(p) => match *get!(self.patterns().get(p)) {
                    HirPattern::Bind(s) => symbol!(s),
                    HirPattern::Literal(l, _) => check!(self.literal_valid(l)),
                    HirPattern::Alternative(b) | HirPattern::Tuple(b) => block!(b),
                    HirPattern::Variant(e, b, _) => {
                        work.push(S::Expr(e));
                        block!(b)
                    }
                    HirPattern::Named(n, p) => {
                        symbol!(n);
                        work.push(S::Pattern(p))
                    }
                    HirPattern::Error | HirPattern::Rest => (),
                },
                S::Attr(a) => match *get!(self.attrs().get(a)) {
                    HirAttr::Property(n, e) => {
                        if let Some(n) = n {
                            symbol!(n)
                        }
                        work.push(S::Expr(e))
                    }
                    HirAttr::Binding(n, _, b) => {
                        symbol!(n);
                        block!(b)
                    }
                    HirAttr::Spread(SpreadCaps::Whole) => (),
                    HirAttr::Spread(SpreadCaps::Explicit(c)) => capabilities!(Some(c)),
                },
                S::Param(p) => {
                    let p = get!(self.params().get(p));
                    symbol!(p.name);
                    capabilities!(p.caps);
                    block!(p.suffixes);
                    if let Some(t) = p.ty {
                        work.push(S::Type(t))
                    }
                    if let Some(e) = p.default {
                        work.push(S::Expr(e))
                    }
                    if let Some(InoutMode::LocalState(e)) = p.inout {
                        check!(p.default == Some(e))
                    }
                    check!(p.inout.is_some() == p.inout_kind.is_some());
                    check!(
                        p.state_initializer.is_some()
                            == (p.inout_kind == Some(InoutKind::LocalState))
                    );
                    if let Some(init) = p.state_initializer {
                        let E::Call { callee, args } = *get!(self.exprs().get(get!(p.default)))
                        else {
                            return false;
                        };
                        check!(
                            matches!(self.exprs().get(callee), Some(E::Ident(n)) if self.text(*n) == Some("state"))
                        );
                        check!(args.get(self.args()) == Some(&[HirArg::Value(init)][..]));
                    }
                }
                S::Node(n) => {
                    let n = get!(self.nodes().get(n));
                    nominal!(n.tag);
                    if let Some(e) = n.handle {
                        check!(matches!(self.exprs().get(e), Some(E::HandleRef(_))));
                        work.push(S::Expr(e))
                    }
                    block!(n.children)
                }
                S::Slot(s) => {
                    let s = get!(self.slots().get(s));
                    if let Some(name) = s.name {
                        symbol!(name);
                    }
                    block!(s.contract)
                }
                S::Forward(f) => {
                    let f = get!(self.forwards().get(f));
                    for n in [f.inner, f.effective_outer].into_iter().flatten() {
                        symbol!(n)
                    }
                    if f.explicit_outer {
                        check!(f.effective_outer.is_some());
                    } else {
                        check!(f.kind == ForwardKind::Slot && f.inner == f.effective_outer);
                    }
                    let has_binders = get!(self.block(f.payload))
                        .iter()
                        .any(|s| matches!(s, S::Control(Control::Bind(_), _)));
                    match f.kind {
                        ForwardKind::Slot => check!(!has_binders || f.has_binder_list),
                        ForwardKind::Event | ForwardKind::Part => {
                            check!(!f.has_binder_list && !has_binders)
                        }
                    }
                    capabilities!(f.caps);
                    block!(f.payload)
                }
                S::Part(p) => {
                    let p = get!(self.parts().get(p));
                    symbol!(p.name);
                    if let Some(inner) = p.inner {
                        symbol!(inner);
                    }
                    capabilities!(p.caps);
                    block!(p.suffixes)
                }
                S::Rule(r) => {
                    let r = get!(self.rules().get(r));
                    work.push(S::Expr(r.condition));
                    block!(r.effects);
                    for (i, branch) in get!(r.branches.get(self.branches().values()))
                        .iter()
                        .enumerate()
                    {
                        check!(branches.insert(r.branches.start() + i));
                        if let Some(e) = branch.condition {
                            work.push(S::Expr(e))
                        } else {
                            check!(i + 1 == r.branches.len());
                        }
                        block!(branch.effects);
                    }
                }
                S::Skin(s) => block!(get!(self.skins().get(s)).effects),
                S::Suffix(a) | S::Attach(a) => {
                    let a = get!(self.attachments().get(a));
                    if let Some(role) = a.wire {
                        check!(
                            a.kind
                                == AttachmentKind::Directive(fret_syntax::BuiltinDirective::Wire)
                        );
                        check!(role.spec().is_some());
                    }
                    if let Some(patch) = a.patch {
                        check!(matches!(
                            a.kind,
                            AttachmentKind::ThemeApply(_)
                                | AttachmentKind::Directive(fret_syntax::BuiltinDirective::Theme)
                        ));
                        let mut pending = vec![patch];
                        while let Some(id) = pending.pop() {
                            check!(patches.insert(id));
                            let range = get!(self.patches().get(id)).entries;
                            for (i, entry) in get!(range.get(self.patch_entries().values()))
                                .iter()
                                .enumerate()
                            {
                                check!(entries.insert(range.start() + i));
                                check!(matches!(
                                    self.exprs().get(entry.path),
                                    Some(E::TokenRef(..))
                                ));
                                work.push(S::Expr(entry.path));
                                match entry.value {
                                    ThemePatchValue::Expr(e) => work.push(S::Expr(e)),
                                    ThemePatchValue::Group(group) => pending.push(group),
                                }
                            }
                        }
                    }
                    if let AttachmentKind::ThemeApply(id) = a.kind {
                        let apply =
                            get!(a.args.get(self.args()))
                                .iter()
                                .find_map(|arg| match arg {
                                    HirArg::Named(name, e) if self.text(*name) == Some("apply") => {
                                        Some(*e)
                                    }
                                    _ => None,
                                });
                        check!(apply == Some(id));
                    }
                    if let AttachmentKind::Unknown(name) = a.kind {
                        symbol!(name);
                    }
                    arguments!(a.args)
                }
            }
        }
        for dep in self.dependencies() {
            match *dep {
                BodyDependency::Signature(name) | BodyDependency::Value(name) => symbol!(name),
            }
        }
        let expected = self.exprs().len()
            + self.nodes().len()
            + self.types().len()
            + self.params().len()
            + self.patterns().len()
            + self.slots().len()
            + self.attrs().len()
            + self.parts().len()
            + self.forwards().len()
            + self.rules().len()
            + self.skin_matches().len()
            + self.attachments().len()
            + self.skins().len();
        self.valid_digests()
            && seen.len() == expected
            && paths.len() == self.paths().len()
            && covered.into_iter().all(|flag| flag)
            && long == self.long_blocks().len()
            && args.len() == self.args().len()
            && names.len() == self.names().len()
            && caps.len() == self.caps().len()
            && branches.len() == self.branches().len()
            && patches.len() == self.patches().len()
            && entries.len() == self.patch_entries().len()
            && self
                .candidates()
                .iter()
                .all(|c| matches!(self.exprs().get(c.expr), Some(E::DotMember { .. })))
    }
    fn valid_digests(&self) -> bool {
        let mut required = FxHashSet::default();
        for p in self.params().values() {
            if let Some(expr) = p.default {
                required.insert((DigestSite::Default, DigestOwner::Expr(expr)));
            }
        }
        if self.root().kind == ItemKind::Context
            && let Some(fields) = self.block(self.root().fields)
        {
            for stmt in fields {
                if let S::Expr(expr) = stmt {
                    required.insert((DigestSite::Default, DigestOwner::Expr(*expr)));
                }
            }
        }
        for stmt in self.stmts() {
            match *stmt {
                S::Declare(Declaration::Field, b) | S::Motion(Motion::Choreography, b) => {
                    let site = if matches!(stmt, S::Declare(..)) {
                        DigestSite::Default
                    } else {
                        DigestSite::Choreography
                    };
                    if let Some(fields) = self.block(b) {
                        for stmt in fields {
                            if let S::Expr(expr) = stmt {
                                required.insert((site, DigestOwner::Expr(*expr)));
                            }
                        }
                    }
                }
                S::Control(Control::For, b) => {
                    required.insert((DigestSite::Loop, DigestOwner::Block(b)));
                }
                S::Control(Control::Source, b) => {
                    required.insert((DigestSite::LoopHeader, DigestOwner::Block(b)));
                }
                _ => {}
            }
        }
        let mut exact = FxHashSet::default();
        for site in self.digests() {
            let key = (site.site, site.owner);
            let valid = match key {
                (DigestSite::Loop | DigestSite::LoopHeader, DigestOwner::Block(_)) => {
                    required.remove(&key)
                }
                (DigestSite::Ancestor, DigestOwner::Block(_)) => {
                    exact.contains(&(DigestSite::Loop, site.owner))
                }
                (DigestSite::Default | DigestSite::Choreography, DigestOwner::Expr(e)) => {
                    self.exprs().get(e).is_some() && required.remove(&key)
                }
                _ => false,
            };
            if !valid
                || matches!(site.site, DigestSite::Default | DigestSite::Loop) && !exact.insert(key)
            {
                return false;
            }
        }
        required.is_empty()
            && self.exact().iter().all(|d| {
                exact.remove(&match *d {
                    ExactDigest::Correspondence(owner, _) => (DigestSite::Loop, owner),
                    ExactDigest::PublicDefault(e, _) => (DigestSite::Default, DigestOwner::Expr(e)),
                })
            })
            && exact.is_empty()
    }
    fn literal_valid(&self, l: Literal) -> bool {
        use Literal::*;
        match l {
            Bool(_) | Null => true,
            Int(s) | U64(s) | Float(s) | Length(s) | Color(s) | Str(s) | RawStr(s) => {
                self.text(s).is_some()
            }
        }
    }
}
