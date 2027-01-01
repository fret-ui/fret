//! Slot contracts, forwarded payloads and fill scopes.

use super::*;

impl<'a> StatementFrame<'_, '_, 'a> {
    pub(super) async fn check_slot_stmt(&mut self, sid: crate::hir::SlotId, env: &LocalEnv) {
        let Some(slot) = self.body.slots().get(sid) else {
            return;
        };
        let slot_name = slot
            .name
            .and_then(|n| self.body.text(n))
            .unwrap_or_default()
            .to_owned();
        let payload = self.slot_fields(slot.contract, env).await;
        self.record_slot(slot_name, payload);
    }

    async fn slot_fields(&mut self, contract: Block, env: &LocalEnv) -> Vec<(String, TypeId)> {
        let mut payload = Vec::new();
        for stmt in self.body.block(contract).unwrap_or_default() {
            match *stmt {
                HirStmt::Control(Control::Payload(true), args_b) => {
                    for arg_stmt in self.body.block(args_b).unwrap_or_default() {
                        if let HirStmt::Control(Control::Payload(false), item_b) = *arg_stmt {
                            let stmts = self.body.block(item_b).unwrap_or_default();
                            let key = stmts.iter().find_map(|s| match *s {
                                HirStmt::Label(sym) | HirStmt::Binder(sym) => self.body.text(sym),
                                _ => None,
                            });
                            if let (Some(k), Some(eid)) = (
                                key,
                                stmts.iter().find_map(|s| match *s {
                                    HirStmt::Expr(e) => Some(e),
                                    _ => None,
                                }),
                            ) {
                                if k == "wire" {
                                    continue;
                                }
                                if matches!(k, "anchor" | "handle" | "part") {
                                    self.check_expr(eid, env, None);
                                    continue;
                                }
                                let ty = self.check_expr(eid, env, None);
                                payload.push((k.to_owned(), ty));
                            }
                        }
                    }
                }
                HirStmt::Control(Control::Scope, fb_b) => {
                    let mut fb_env = env.clone();
                    self.check_block_stmts(fb_b, &mut fb_env, false).await;
                }
                _ => {}
            }
        }
        payload
    }
}

impl<'a> ExprChecker<'a> {
    fn record_slot(&mut self, name: String, payload: Vec<(String, TypeId)>) {
        if payload.is_empty() {
            return;
        }
        let fields = self.payloads.slots.entry(name).or_default();
        for (key, ty) in payload {
            if let Some((_, previous)) = fields.iter_mut().find(|(k, _)| *k == key) {
                if let Some(joined) = self.resolver.types.merge_branch_types(*previous, ty) {
                    *previous = joined;
                } else {
                    self.resolver.error_owner(
                        self.owner,
                        "E410",
                        "incompatible slot payload fields",
                    );
                }
            } else {
                fields.push((key, ty));
            }
        }
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    pub(super) async fn check_forward_stmt(
        &mut self,
        fid: Handle<crate::hir::Forward>,
        env: &LocalEnv,
    ) {
        let Some(fwd) = self.body.forwards().get(fid) else {
            return;
        };
        let inner = fwd
            .inner
            .and_then(|s| self.body.text(s))
            .unwrap_or_default();
        let outer = if fwd.kind == ForwardKind::Slot {
            fwd.effective_outer
                .and_then(|s| self.body.text(s))
                .unwrap_or_default()
        } else {
            fwd.effective_outer
                .and_then(|s| self.body.text(s))
                .unwrap_or(inner)
        };
        if fwd.kind == ForwardKind::Event {
            let Some(fields) = env
                .attached
                .events
                .get(inner)
                .cloned()
                .or_else(|| self.controller_event(env, inner, None))
            else {
                let owner = self.owner;
                self.resolver
                    .error_at(owner, fid, "E408", format!("unknown event {inner}"));
                return;
            };
            if self
                .payloads
                .events
                .get(outer)
                .is_some_and(|prev| prev != &fields)
            {
                let owner = self.owner;
                self.resolver.error_at(
                    owner,
                    fid,
                    "E408",
                    format!("forwarded event {outer} must match payload names and types"),
                );
            }
            self.payloads
                .events
                .insert(outer.to_owned(), fields.clone());
        }
        if fwd.kind != ForwardKind::Slot {
            return;
        }
        let stmts = self.body.block(fwd.payload).unwrap_or_default();
        let fill_env = self.fill_environment(env, inner, stmts);
        let mut payload = env.attached.slots.get(inner).cloned().unwrap_or_default();
        if fwd.has_binder_list
            && stmts
                .iter()
                .filter(|s| matches!(s, HirStmt::Control(Control::Bind(false), _)))
                .count()
                != payload.len()
        {
            let owner = self.owner;
            self.resolver.error_at(
                owner,
                fid,
                "E410",
                "a forwarding binder list must cover every payload field, use _ for ignored fields",
            );
        }
        for stmt in stmts {
            if let HirStmt::Control(Control::Scope, block) = *stmt {
                let explicit = self.slot_fields(block, &fill_env).await;
                if !explicit.is_empty() {
                    payload = explicit;
                }
            }
        }
        self.record_slot(outer.to_owned(), payload);
    }
}

impl<'a> ExprChecker<'a> {
    fn fill_environment(&mut self, env: &LocalEnv, fill_name: &str, stmts: &[HirStmt]) -> LocalEnv {
        for stmt in stmts {
            if let HirStmt::Expr(id) = *stmt {
                let expected = self.prim(PrimitiveType::Bool);
                let ty = self.check_expr(id, env, Some(expected));
                if ty != expected && !self.resolver.types.is_indeterminate(ty) {
                    self.expr_error(id, "E205", "fill guard must be Bool");
                }
            }
        }
        let mut fill_env = env.clone();
        let callee_fields = env
            .attached
            .slots
            .get(fill_name)
            .map(Vec::as_slice)
            .unwrap_or_default();

        // Bind fill arguments.
        self.check_fill_fields(fill_name, callee_fields, stmts);
        let mut pos_idx = 0usize;
        for s in stmts {
            if let HirStmt::Control(Control::Bind(false), arg_b) = *s {
                let astmts = self.body.block(arg_b).unwrap_or_default();
                let key = astmts.iter().find_map(|x| match *x {
                    HirStmt::Label(sym) => self.body.text(sym),
                    _ => None,
                });
                let binder = astmts.iter().find_map(|x| match *x {
                    HirStmt::Binder(sym) => self.body.text(sym),
                    _ => None,
                });
                let ty = if let Some(k) = key {
                    callee_fields
                        .iter()
                        .find(|(fnm, _)| fnm == k)
                        .map(|(_, t)| *t)
                } else {
                    callee_fields.get(pos_idx).map(|(_, t)| *t)
                }
                .unwrap_or_else(|| self.resolver.types.unknown());
                pos_idx += 1;
                if let Some(bname) = binder {
                    fill_env.bind(bname.to_owned(), ty, false, false, false);
                }
            }
        }

        fill_env
    }
}

impl<'a> StatementFrame<'_, '_, 'a> {
    pub(super) async fn check_fill_stmt(&mut self, fb: Block, env: &LocalEnv, parens: bool) {
        let stmts = self.body.block(fb).unwrap_or_default();
        let fill_name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Label(sym) => self.body.text(sym),
                _ => None,
            })
            .unwrap_or_default();

        // Omitting the binder list ignores the payload. An explicit list,
        // including a forwarded list, must account for its declared arity.
        if parens
            && !stmts
                .iter()
                .any(|s| matches!(s, HirStmt::Control(Control::Bind(_), _)))
        {
            let owner = self.owner;
            self.resolver.error_owner(
                owner,
                "E410",
                "an explicit fill binder list cannot be empty",
            );
        }
        let mut fill_env = self.fill_environment(env, fill_name, stmts);
        for s in stmts {
            if let HirStmt::Control(Control::Scope, body_b) = *s {
                self.check_block_stmts(body_b, &mut fill_env, false).await;
            }
        }
    }
}
