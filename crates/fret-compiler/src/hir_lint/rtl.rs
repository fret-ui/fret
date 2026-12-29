//! Per-icon RTL coverage in resting/conditional cascade order.
use super::states::field;
use super::*;

// Bit i describes assignment i to at most six independent boolean inputs.
const AXES: [u64; 6] = [
    0xaaaa_aaaa_aaaa_aaaa,
    0xcccc_cccc_cccc_cccc,
    0xf0f0_f0f0_f0f0_f0f0,
    0xff00_ff00_ff00_ff00,
    0xffff_0000_ffff_0000,
    0xffff_ffff_0000_0000,
];
const RTL: u64 = AXES[0];
#[derive(Default)]
struct Cascade {
    axes: BTreeMap<String, usize>,
    mirrored: bool,
    uncertain: bool,
    resting: bool,
    responses: Vec<(u64, bool)>,
}
fn directional(r: &mut HirResolver<'_>, owner: OwnerId, b: &BodyHir, expr: ExprId) -> Option<bool> {
    let mut e = sema::unwrap_group(b, expr);
    if let Some(HirExpr::Unary {
        op: UnaryOp::Negate,
        expr,
    }) = b.exprs().get(e)
    {
        e = *expr;
    }
    let Some(&HirExpr::Literal(Literal::Length(k))) = b.exprs().get(e) else {
        return r
            .eval_const_expr(owner, b, e, &BTreeMap::new(), None)
            .and_then(|value| value.as_f64())
            .map(|value| value != 0.0 && value.abs() != 0.5);
    };
    let text = b.text(k).unwrap_or_default();
    [("deg", 180.0), ("rad", std::f64::consts::PI), ("turn", 0.5)]
        .into_iter()
        .any(|(unit, half)| {
            text.strip_suffix(unit)
                .and_then(|s| s.replace('_', "").parse::<f64>().ok())
                .is_some_and(|v| v != 0.0 && v.abs() != half)
        })
        .into()
}
impl Cascade {
    fn guard(&mut self, b: &BodyHir, e: ExprId, scope: OwnerId) -> Option<u64> {
        crate::hir::worklist::run(self, e, async |mut frame, e| {
            let atom = match *b.exprs().get(sema::unwrap_group(b, e))? {
                HirExpr::DotMember { name, .. } => match b.text(name)? {
                    "rtl" => return Some(RTL),
                    n => format!(".{n}"),
                },
                HirExpr::Ident(n) => format!("{scope:?}:{}", b.text(n)?),
                HirExpr::Literal(Literal::Bool(v)) => return Some(if v { u64::MAX } else { 0 }),
                HirExpr::Unary {
                    op: UnaryOp::Not,
                    expr,
                } => return Some(!frame.child(expr).await?),
                HirExpr::Binary { op, lhs, rhs } => {
                    let l = frame.child(lhs).await?;
                    let r = frame.child(rhs).await?;
                    return match op {
                        BinaryOp::And => Some(l & r),
                        BinaryOp::Or => Some(l | r),
                        _ => None,
                    };
                }
                _ => return None,
            };
            let next = frame.axes.len() + 1;
            AXES.get(*frame.axes.entry(atom).or_insert(next)).copied()
        })
    }
    fn read(
        &mut self,
        r: &mut HirResolver<'_>,
        owner: OwnerId,
        b: &BodyHir,
        block: Block,
        guard: u64,
        budget: &mut usize,
    ) -> Option<()> {
        *budget = budget.checked_sub(1)?;
        for &stmt in b.block(block)? {
            match stmt {
                HirStmt::Attr(a) => {
                    let HirAttr::Property(Some(k), e) = *b.attrs().get(a)? else {
                        continue;
                    };
                    let angle = match b.text(k)? {
                        "mirror_rtl" if guard == u64::MAX => {
                            match b.exprs().get(e) {
                                Some(HirExpr::Literal(Literal::Bool(value))) => {
                                    self.mirrored = *value
                                }
                                _ => self.uncertain = true,
                            }
                            continue;
                        }
                        "mirror_rtl" => {
                            self.uncertain = true;
                            continue;
                        }
                        "rotate" => e,
                        "transform" => {
                            let Some(angle) = field(b, e, "rotate") else {
                                continue;
                            };
                            angle
                        }
                        _ => continue,
                    };
                    let rotate = directional(r, owner, b, angle)?;
                    if guard == u64::MAX {
                        self.resting = rotate;
                    } else {
                        self.responses.push((guard, rotate));
                    }
                }
                HirStmt::Rule(id) => {
                    let rule = b.rules().get(id)?;
                    let mut remaining = guard;
                    for (condition, block) in sema::rule_branches(b, rule) {
                        let mask = if let Some(e) = condition {
                            self.guard(b, e, owner)?
                        } else {
                            u64::MAX
                        };
                        self.read(r, owner, b, block, remaining & mask, budget)?;
                        remaining &= !mask;
                    }
                }
                HirStmt::Control(Control::Actuals | Control::Scope, body) => {
                    self.read(r, owner, b, body, guard, budget)?
                }
                HirStmt::Skin(s) => {
                    self.read(r, owner, b, b.skins().get(s)?.effects, guard, budget)?
                }
                HirStmt::Control(Control::Spread(_), body) => {
                    let name = b.block(body)?.iter().find_map(|s| match *s {
                        HirStmt::Label(k) | HirStmt::Binder(k) => b.text(k).map(str::to_owned),
                        HirStmt::Expr(e) => sema::body_path_string(b, e),
                        _ => None,
                    })?;
                    self.skin(r, owner, &name, guard, budget)?;
                }
                _ => {}
            }
        }
        Some(())
    }
    fn skin(
        &mut self,
        r: &mut HirResolver<'_>,
        caller: OwnerId,
        name: &str,
        guard: u64,
        budget: &mut usize,
    ) -> Option<()> {
        let owner = r.universe.resolve(caller.file, name)?.owner;
        let (_, _, b) = r.universe.body(owner)?;
        self.read(r, owner, b, b.root().fields, guard, budget)
    }
    fn uncovered(self) -> bool {
        if !self.mirrored {
            return false;
        }
        let mut remaining = RTL;
        for (mask, rotate) in self.responses.into_iter().rev() {
            if rotate && mask & !RTL != 0 && remaining & mask != 0 {
                return true;
            }
            remaining &= !mask;
        }
        self.resting && remaining != 0
    }
}
impl Walk<'_> {
    pub(super) fn mirrored_icon(
        &mut self,
        id: NodeId,
        node: &HirNode,
        r: &mut HirResolver<'_>,
        skin: Option<ExprId>,
        mirror: Option<ExprId>,
    ) {
        let Some(site) = skin.or(mirror) else { return };
        let mut cascade = Cascade::default();
        let mut budget = 128;
        if skin.is_some_and(|e| {
            sema::body_path_string(self.b, e)
                .and_then(|name| cascade.skin(r, self.owner, &name, u64::MAX, &mut budget))
                .is_none()
        }) || cascade
            .read(r, self.owner, self.b, node.children, u64::MAX, &mut budget)
            .is_none()
            || cascade.uncertain
        {
            self.report.proofs.push(Proof {
                owner: self.owner,
                expression: site,
                status: ProofStatus::Unknown,
            });
        } else if cascade.uncovered() {
            self.lint(
                id,
                "rtl_mirrored_rotated_icon",
                "set an explicit rotation in `when .rtl` for this mirrored icon",
            );
        }
    }
}

pub(super) fn physical_edge(b: &BodyHir, key: &str, value: ExprId) -> bool {
    let physical = |name: &str| name.split('_').any(|n| matches!(n, "left" | "right"));
    if matches!(key, "left" | "right")
        || physical(key)
            && ["pad_", "padding_", "margin_", "border_", "radius_"]
                .iter()
                .any(|p| key.starts_with(p))
    {
        return true;
    }
    let mut pending = vec![value];
    while let Some(id) = pending.pop() {
        let id = sema::unwrap_group(b, id);
        if key == "anchor" && sema::dot_member_name(b, id).is_some_and(physical) {
            return true;
        }
        match b.exprs().get(id) {
            Some(&HirExpr::Ternary {
                then_expr,
                else_expr,
                ..
            }) => pending.extend([then_expr, else_expr]),
            Some(&HirExpr::Record(args))
                if matches!(
                    key,
                    "pad" | "padding" | "margin" | "border" | "radius" | "bg_image"
                ) =>
            {
                for arg in args.get(b.args()).unwrap_or_default() {
                    if let HirArg::Named(k, e) = *arg {
                        if b.text(k).is_some_and(physical) {
                            return true;
                        }
                        pending.push(e);
                    }
                }
            }
            _ => {}
        }
    }
    false
}
