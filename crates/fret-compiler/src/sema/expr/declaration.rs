//! Function, value, skin and component bodies under type substitution.

use super::*;

impl<'a> ExprChecker<'a> {
    pub(super) fn check_fn_decl(&mut self) {
        // Walk declaration identities independently of type substitution or folding.
        let mut work = vec![(self.owner, false)];
        let mut active = BTreeSet::new();
        let mut done = BTreeSet::new();
        while let Some((owner, exit)) = work.pop() {
            if exit {
                active.remove(&owner);
                done.insert(owner);
                continue;
            }
            if done.contains(&owner) {
                continue;
            }
            let Some((_, _, body)) = self.universe.body(owner) else {
                continue;
            };
            active.insert(owner);
            work.push((owner, true));
            for (site, expr) in body.exprs().iter() {
                if let HirExpr::Call { callee, .. } = *expr
                    && let Some(name) = body_path_string(body, callee)
                    && let Some(sym) = self.universe.resolve(owner.file, &name)
                    && sym.kind == ItemKind::Fn
                {
                    if active.contains(&sym.owner) {
                        self.resolver
                            .error_at(owner, site, "E216", "cyclic function call");
                    } else {
                        work.push((sym.owner, false));
                    }
                }
            }
        }
        let type_params = extract_type_params(self.body);
        let subst = schema_subst(&mut self.resolver.types, self.owner, &type_params);
        self.active_functions.insert(self.owner);
        self.check_fn_with_subst(&subst);
    }

    pub(super) fn check_fn_with_subst(&mut self, subst: &TypeSubst) -> Option<TypeId> {
        let mut env = LocalEnv {
            subst: subst.clone(),
            ..LocalEnv::default()
        };
        for param in extract_fn_params(self.body) {
            let pname = self.body.text(param.name).unwrap_or_default().to_owned();
            let ty = param
                .ty
                .and_then(|t| {
                    self.resolver
                        .resolve_hir_type(self.owner, self.body, t, subst)
                        .ok()
                })
                .unwrap_or_else(|| self.resolver.types.unknown());
            if let Some(def) = param.default {
                self.check_expr_assigned(def, &env, ty);
            }
            env.bind(pname, ty, false, false, true);
        }
        let ret_ty = self
            .body
            .block(self.body.root().fields)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .and_then(|t| {
                self.resolver
                    .resolve_hir_type(self.owner, self.body, t, subst)
                    .ok()
            });
        let body_expr = self
            .body
            .block(self.body.root().fields)
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Expr(e) => Some(e),
                _ => None,
            });
        if let Some(expr_id) = body_expr {
            if let Some(expected) = ret_ty {
                self.check_expr_assigned(expr_id, &env, expected);
            } else {
                self.check_expr(expr_id, &env, None);
            }
        }
        ret_ty
    }

    pub(super) fn check_value_decl(&mut self) {
        let env = LocalEnv::default();
        let stmts = self.body.block(self.body.root().fields).unwrap_or_default();
        let expected = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Type(t) => Some(t),
                _ => None,
            })
            .and_then(|t| {
                self.resolver
                    .resolve_hir_type(self.owner, self.body, t, &env.subst)
                    .ok()
            });
        if let Some(expr_id) = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        }) {
            if let Some(ty) = expected {
                self.check_expr_assigned(expr_id, &env, ty);
            } else {
                self.check_expr(expr_id, &env, None);
            }
        }
    }

    pub(super) fn check_skin_decl(&mut self) {
        let mut env = LocalEnv {
            in_pseudo: true,
            ..LocalEnv::default()
        };
        for stmt in self.body.block(self.body.root().fields).unwrap_or_default() {
            match *stmt {
                HirStmt::Param(pid) => {
                    if let Some(p) = self.body.params().get(pid) {
                        let pname = self.body.text(p.name).unwrap_or_default().to_owned();
                        let ty =
                            p.ty.and_then(|t| {
                                self.resolver
                                    .resolve_hir_type(self.owner, self.body, t, &env.subst)
                                    .ok()
                            })
                            .unwrap_or_else(|| self.resolver.types.unknown());
                        if let Some(def) = p.default {
                            self.check_expr_assigned(def, &env, ty);
                        }
                        env.bind(pname, ty, false, false, true);
                    }
                }
                HirStmt::Skin(sid) => {
                    if let Some(skin) = self.body.skins().get(sid) {
                        self.check_block_stmts(skin.effects, &mut env, true);
                    }
                }
                _ => {}
            }
        }
    }

    pub(super) fn check_component_with_subst(
        &mut self,
        subst: &TypeSubst,
        wraps: Option<&WrappedControllerSummary>,
        verified_root: Option<NodeId>,
    ) {
        let mut env = LocalEnv {
            subst: subst.clone(),
            ..LocalEnv::default()
        };
        if let (Some(w), Some(root)) = (wraps, verified_root) {
            env.wrapped = Some((root, w.path.clone()));
        }
        for (_, param) in extract_param_handles(self.body) {
            if is_root_props_param(&param) {
                continue;
            }
            let pname = self.body.text(param.name).unwrap_or_default().to_owned();
            let ty = param
                .ty
                .and_then(|t| {
                    self.resolver
                        .resolve_hir_type(self.owner, self.body, t, subst)
                        .ok()
                })
                .unwrap_or_else(|| self.resolver.types.unknown());
            if let Some(def) = param.state_initializer.or(param.default) {
                self.check_expr_assigned(def, &env, ty);
                if param.state_initializer.is_some() && !self.static_value(def, &env, false, true) {
                    self.push_error(
                        self.expr_span(def),
                        "E413",
                        "state initializer must be pure and static",
                    );
                }
            }
            let channel = param.inout.is_some();
            env.bind(pname.clone(), ty, channel, channel, true);
            if let Some(mode) = param.inout
                && mode != crate::hir::InoutMode::Required
                && let Some(local) = env.locals.get_mut(&pname)
            {
                local.maybe_provided = true;
                local.unbacked = mode == crate::hir::InoutMode::PureRelay;
            }
        }
        if let Some((_, Some(rem))) = crate::sema::component::extract_max_depth(self.body) {
            if env.locals.contains_key(&rem) {
                self.resolver.error_owner(
                    self.owner,
                    "E207",
                    format!("duplicate binding `{rem}` from @max_depth"),
                );
            } else {
                let int = self.prim(PrimitiveType::Int);
                env.bind(rem, int, false, false, false);
            }
        }

        let Some(comp_body) = component_body_block(self.body) else {
            return;
        };

        // Pre-register component events and state/computed/out declarations so forward references work.
        for stmt in self.body.block(comp_body).unwrap_or_default() {
            if let HirStmt::Declare(Declaration::Event, eblock) = *stmt {
                let estmts = self.body.block(eblock).unwrap_or_default();
                let ename = estmts
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Binder(sym) => self.body.text(sym).map(str::to_owned),
                        _ => None,
                    })
                    .unwrap_or_default();
                let fields = self.resolve_event_payload_types(estmts, subst);
                self.payloads.events.insert(ename.clone(), fields.clone());
                if env.component_events.insert(ename, fields).is_some() {
                    self.resolver
                        .error_owner(self.owner, "E207", "duplicate event declaration");
                }
            }
        }

        self.check_output_dependencies(comp_body);
        self.check_block_stmts(comp_body, &mut env, false);
    }

    fn resolve_event_payload_types(
        &mut self,
        estmts: &[HirStmt],
        subst: &TypeSubst,
    ) -> Vec<(Option<String>, TypeId)> {
        let Some(pblock) = estmts.iter().find_map(|s| match *s {
            HirStmt::Declare(Declaration::Payload, b) => Some(b),
            _ => None,
        }) else {
            return Vec::new();
        };
        let pstmts = self.body.block(pblock).unwrap_or_default();
        if let Some(pos_ty) = pstmts.iter().find_map(|s| match *s {
            HirStmt::Type(t) => Some(t),
            _ => None,
        }) {
            let ty = self
                .resolver
                .resolve_hir_type_reported(self.owner, self.body, pos_ty, subst);
            return vec![(None, ty)];
        }
        let mut fields = Vec::new();
        for stmt in pstmts {
            if let HirStmt::Declare(Declaration::Field, fblock) = *stmt {
                let fstmts = self.body.block(fblock).unwrap_or_default();
                let fname = fstmts.iter().find_map(|s| match *s {
                    HirStmt::Label(sym) | HirStmt::Binder(sym) => {
                        self.body.text(sym).map(str::to_owned)
                    }
                    _ => None,
                });
                let ty = fstmts
                    .iter()
                    .find_map(|s| match *s {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    })
                    .map(|t| {
                        self.resolver
                            .resolve_hir_type_reported(self.owner, self.body, t, subst)
                    })
                    .unwrap_or_else(|| self.resolver.types.unknown());
                fields.push((fname, ty));
            }
        }
        fields
    }
}
