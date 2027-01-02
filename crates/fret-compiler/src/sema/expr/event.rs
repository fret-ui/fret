//! Event handlers, emitted payloads, write intents and assignments.

use super::*;

impl<'a> StatementFrame<'_, '_, 'a> {
    pub(super) async fn check_on_stmt(&mut self, ob: Block, env: &LocalEnv) {
        let stmts = self.body.block(ob).unwrap_or_default();
        let event_name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Label(sym) => self.body.text(sym),
                _ => None,
            })
            .unwrap_or_default();

        let has_binders = stmts
            .iter()
            .any(|s| matches!(s, HirStmt::Control(Control::Bind(false), _)));
        let known_attached = env.attached.events.contains_key(event_name);
        let native = if has_binders && !known_attached {
            let named = stmts.iter().find_map(|s| match *s {
                HirStmt::Control(Control::Bind(false), args) => {
                    self.body.block(args)?.iter().find_map(|part| match *part {
                        HirStmt::Label(k) => self.body.text(k),
                        _ => None,
                    })
                }
                _ => None,
            });
            self.controller_event(env, event_name, named)
        } else {
            None
        };
        if !known_attached
            && native.is_none()
            && !event_name.is_empty()
            && env
                .property_target
                .as_ref()
                .is_some_and(|target| target.component_call)
            && (has_binders || !self.is_known_native_event(env, event_name))
        {
            let already_reported = env
                .native_node
                .and_then(|nid| self.body.nodes().get(nid))
                .and_then(|node| nominal_name(self.body, node.tag))
                .and_then(|tag| self.universe.resolve(self.owner.file, &tag))
                .filter(|sym| sym.kind == ItemKind::Component)
                .and_then(|sym| self.universe.component_contracts.get(&sym.owner))
                .is_some_and(|contract| !contract.events.is_empty() && contract.wraps.is_none());
            if !already_reported {
                let owner = self.owner;
                let message = format!("unknown component event {event_name}");
                if let Some(nid) = env.native_node {
                    self.resolver.error_at(owner, nid, "E408", message);
                } else {
                    self.resolver.error_owner(owner, "E408", message);
                }
            }
        }
        let fields = env
            .attached
            .events
            .get(event_name)
            .or(native.as_ref())
            .map(Vec::as_slice)
            .unwrap_or_default();
        let mut handler_env = env.clone();
        let mut pos_idx = 0usize;
        for s in stmts {
            if let HirStmt::Control(Control::Bind(is_rest), bb) = *s {
                if is_rest {
                    continue;
                }
                let bstmts = self.body.block(bb).unwrap_or_default();
                let key = bstmts.iter().find_map(|x| match *x {
                    HirStmt::Label(sym) => self.body.text(sym),
                    _ => None,
                });
                let binder = bstmts.iter().find_map(|x| match *x {
                    HirStmt::Binder(sym) => self.body.text(sym),
                    _ => None,
                });
                if (native.is_some() || env.attached.events.contains_key(event_name))
                    && key.map_or(pos_idx >= fields.len(), |k| {
                        !fields.iter().any(|(n, _)| n.as_deref() == Some(k))
                    })
                {
                    let owner = self.owner;
                    self.resolver
                        .error_owner(owner, "E205", "unknown event payload field");
                }
                let ty = if let Some(k) = key {
                    fields
                        .iter()
                        .find(|(fnm, _)| fnm.as_deref() == Some(k))
                        .map(|(_, t)| *t)
                } else {
                    fields.get(pos_idx).map(|(_, t)| *t)
                }
                .unwrap_or_else(|| self.resolver.types.unknown());
                pos_idx += 1;
                if let Some(bname) = binder {
                    handler_env.bind(bname.to_owned(), ty, false, false, false);
                    if matches!(event_name, "change" | "select")
                        && env
                            .wrapped
                            .as_ref()
                            .is_some_and(|(id, _)| Some(*id) == env.native_node)
                        && let Some(local) = handler_env.locals.get_mut(bname)
                    {
                        local.controller_payload = true;
                    }
                }
            }
        }
        for s in stmts {
            if !matches!(s, HirStmt::Label(_) | HirStmt::Control(Control::Bind(_), _)) {
                self.check_stmt(*s, &mut handler_env, false).await;
            }
        }
    }
}

impl<'a> ExprChecker<'a> {
    pub(super) fn is_known_native_event(&self, env: &LocalEnv, event: &str) -> bool {
        use crate::model::nodes::Controller;
        if matches!(
            event,
            "click"
                | "double_click"
                | "pointer_down"
                | "pointer_up"
                | "pointer_move"
                | "pointer_enter"
                | "pointer_leave"
                | "wheel"
                | "context_menu"
                | "pinch"
                | "rotate"
                | "double_tap"
                | "key_down"
                | "key_up"
                | "cancel"
                | "dismiss"
                | "expand"
                | "collapse"
                | "animation_start"
                | "animation_cancel"
                | "animation_end"
                | "transition_end"
                | "drag_start"
                | "drag_end"
                | "drag_cancel"
                | "drop"
                | "submit"
                | "blur"
                | "focus"
                | "hover"
                | "input"
        ) {
            return true;
        }
        let Some(tag) = env.property_target.as_ref().map(|t| t.tag.as_str()) else {
            return false;
        };
        if self
            .universe
            .control(self.owner.file, tag)
            .is_some_and(|control| control.events.iter().any(|e| e.key == event))
        {
            return true;
        }
        let Some(ctrl) = Controller::for_tag(tag) else {
            return false;
        };
        use Controller::*;
        matches!(
            (ctrl, event),
            (Overlay | HoverOverlay | EdgeOverlay, "dismiss")
                | (Button | HoldButton, "press")
                | (Typewriter, "advance" | "complete")
                | (Form, "submit")
                | (TextEdit | Rating | Slider | DragNumber, "change")
                | (ToastViewport, "expanded_change")
                | (
                    ToggleGroup | Accordion | Listbox | Tabs | TreeView,
                    "change" | "select"
                )
                | (Tabs, "close")
                | (TreeView, "activate" | "rename" | "drop")
                | (
                    SlotTransfer,
                    "pickup"
                        | "cancel"
                        | "transfer"
                        | "preview"
                        | "quick_transfer"
                        | "split_transfer",
                )
                | (Sortable, "drag_over" | "reorder")
        )
    }

    fn resolve_foreign_event_fields(
        &mut self,
        c_owner: OwnerId,
        c_body: &BodyHir,
        estmts: &[HirStmt],
        c_subst: &TypeSubst,
    ) -> Vec<(Option<String>, TypeId)> {
        let Some(pblock) = estmts.iter().find_map(|s| match *s {
            HirStmt::Declare(Declaration::Payload, b) => Some(b),
            _ => None,
        }) else {
            return Vec::new();
        };
        let pstmts = c_body.block(pblock).unwrap_or_default();
        if let Some(pos_ty) = pstmts.iter().find_map(|s| match *s {
            HirStmt::Type(t) => Some(t),
            _ => None,
        }) {
            let ty = self
                .resolver
                .resolve_hir_type(c_owner, c_body, pos_ty, c_subst)
                .unwrap_or_else(|_| self.resolver.types.unknown());
            return vec![(None, ty)];
        }
        let mut out = Vec::new();
        for s in pstmts {
            if let HirStmt::Declare(Declaration::Field, fb) = *s {
                let fstmts = c_body.block(fb).unwrap_or_default();
                let fname = fstmts.iter().find_map(|x| match *x {
                    HirStmt::Label(sym) | HirStmt::Binder(sym) => {
                        c_body.text(sym).map(str::to_owned)
                    }
                    _ => None,
                });
                let ty = fstmts
                    .iter()
                    .find_map(|x| match *x {
                        HirStmt::Type(t) => Some(t),
                        _ => None,
                    })
                    .and_then(|t| {
                        self.resolver
                            .resolve_hir_type(c_owner, c_body, t, c_subst)
                            .ok()
                    })
                    .unwrap_or_else(|| self.resolver.types.unknown());
                out.push((fname, ty));
            }
        }
        out
    }

    pub(super) fn check_emit_stmt(&mut self, eb: Block, env: &LocalEnv) {
        let stmts = self.body.block(eb).unwrap_or_default();
        let target_name = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Expr(e) => body_path_string(self.body, e),
                _ => None,
            })
            .unwrap_or_default();

        // Resolve host action or component event payload fields.
        let action = self
            .universe
            .resolve(self.owner.file, &target_name)
            .filter(|s| s.kind == ItemKind::Action);
        let event = target_name.strip_prefix("self::");
        let fields = if let Some(sym) = &action {
            self.resolve_action_payload_fields(sym)
        } else {
            env.component_events
                .get(event.unwrap_or(&target_name))
                .cloned()
        };
        if self.body.root().kind == ItemKind::Keyframes
            && (action.is_none() || fields.as_ref().is_none_or(|fields| !fields.is_empty()))
        {
            self.resolver.error_owner(
                self.owner,
                "E504",
                "keyframe emit requires a top-level action with no payload fields",
            );
            return;
        }
        if let Some(args) = self.body.block_arguments(eb) {
            self.check_payload_arguments(args, env, fields.as_deref(), event, action.is_some());
        }
    }

    pub(super) fn check_payload_arguments(
        &mut self,
        args: crate::hir::Slice<HirArg>,
        env: &LocalEnv,
        fields: Option<&[(Option<String>, TypeId)]>,
        event: Option<&str>,
        host_action: bool,
    ) {
        let actuals = args.get(self.body.args()).unwrap_or_default();
        let bound = BoundArguments::bind_by(actuals, fields.map_or(0, <[_]>::len), |k| {
            fields?
                .iter()
                .position(|(name, _)| name.as_deref() == self.body.text(k))
        });
        for (i, &arg) in actuals.iter().enumerate() {
            let Some(eid) = actual(arg) else { continue };
            let site = self.argument_span(args.start() + i);
            let Some((idx, expected)) =
                bound.actual_to_formal[i].and_then(|idx| Some((idx, fields?.get(idx)?.1)))
            else {
                if bound.positional_after_named(i, arg) {
                    self.push_error(site, "E205", "positional argument after a named argument");
                } else if fields.is_some() {
                    self.expr_error(eid, "E205", "unknown action or event payload argument");
                }
                self.check_expr(eid, env, None);
                continue;
            };
            if let Some(first) = bound.supplied[idx]
                && first != i
                && let (Some(site), Some(first)) = (site, self.argument_span(args.start() + first))
            {
                self.resolver.duplicate(
                    self.owner,
                    "E207",
                    "action or event payload argument",
                    site,
                    first,
                );
            }
            // Retain only direct payload relays. A wrapper may declare
            // unrelated single-field events with independent types.
            if let Some(event) = event
                && body_path_string(self.body, eid)
                    .and_then(|n| env.locals.get(&n))
                    .is_some_and(|local| local.controller_payload)
            {
                self.controller_relays.insert(event.to_owned());
            }
            self.check_expr_assigned(eid, env, expected);
            if host_action {
                self.host_size(eid, env);
            }
        }
    }

    pub(super) fn resolve_action_payload_fields(
        &mut self,
        sym: &ResolvedSymbol,
    ) -> Option<Vec<(Option<String>, TypeId)>> {
        let (_, _, body) = self.universe.body(sym.owner)?;
        let stmts = if let Some(member) = &sym.bus_member {
            // Find `Declare(Action, b)` inside the bus whose binder matches `member`.
            body.block(body.root().fields)?
                .iter()
                .find_map(|s| match *s {
                    HirStmt::Declare(Declaration::Action, b) => {
                        let bstmts = body.block(b)?;
                        let bname = bstmts.iter().find_map(|x| match *x {
                            HirStmt::Binder(n) => body.text(n),
                            _ => None,
                        })?;
                        (bname == member).then_some(bstmts)
                    }
                    _ => None,
                })?
        } else {
            body.block(body.root().fields)?
        };
        Some(self.resolve_foreign_event_fields(sym.owner, body, stmts, &TypeSubst::new()))
    }

    pub(super) fn check_write_intent_stmt(&mut self, wb: Block, env: &LocalEnv) {
        let stmts = self.body.block(wb).unwrap_or_default();
        let mut first_ty = None;
        let mut unconditional = false;
        for s in stmts {
            if let HirStmt::Control(Control::Targets, tb) = *s {
                for ts in self.body.block(tb).unwrap_or_default() {
                    if let HirStmt::Control(Control::Place, pb) = *ts {
                        if unconditional {
                            self.resolver.error_owner(
                                self.owner,
                                "E407",
                                "an unconditional place must end the write_intent chain",
                            );
                        }
                        unconditional = !self.place_may_be_omitted(pb, env);
                        let ty = self.check_place_block(pb, env);
                        if let Some(expected) = first_ty {
                            self.check_channel_type(
                                ty,
                                expected,
                                owner_span(self.snapshot, self.owner),
                            );
                        } else {
                            first_ty = Some(ty);
                        }
                    }
                }
            }
        }
        for s in stmts {
            if let HirStmt::Expr(eid) = *s {
                if let Some(exp) = first_ty {
                    self.check_expr_assigned(eid, env, exp);
                } else {
                    self.check_expr(eid, env, None);
                }
            }
        }
    }

    pub(super) fn check_set_stmt(&mut self, sb: Block, env: &LocalEnv) {
        let stmts = self.body.block(sb).unwrap_or_default();
        let place_ty = stmts
            .iter()
            .find_map(|s| match *s {
                HirStmt::Control(Control::Place, pb) => Some(pb),
                _ => None,
            })
            .map(|pb| self.check_place_block(pb, env));
        if let Some(eid) = stmts.iter().find_map(|s| match *s {
            HirStmt::Expr(e) => Some(e),
            _ => None,
        }) {
            if let Some(exp) = place_ty {
                self.check_expr_assigned(eid, env, exp);
            } else {
                self.check_expr(eid, env, None);
            }
        }
    }
}
