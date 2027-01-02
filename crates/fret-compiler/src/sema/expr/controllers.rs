//! Controller ports whose types depend on instance configuration and item keys.
use super::*;
use crate::model::nodes::{Controller, NativeOutput};
use crate::sema::component::{ComponentContract, node_prop_expr};

// Decode external controller descriptor syntax at the semantic boundary.
// The list and its elements have separate nullability in the catalog.
impl NativeOutput {
    pub(crate) fn catalog(kind: &str) -> Option<Self> {
        let scalar = |name: &str| {
            crate::model::types::builtin(name.trim_end_matches('?')).map(|ty| {
                if name.ends_with('?') {
                    crate::model::types::nullable(ty)
                } else {
                    ty
                }
            })
        };
        if let Some(inner) = kind
            .strip_prefix("List<")
            .and_then(|s| s.strip_suffix(">?"))
        {
            scalar(inner).map(Self::NullableList)
        } else {
            scalar(kind).map(Self::Scalar)
        }
    }
}

type Fields = Vec<(Option<String>, TypeId)>;
pub(super) fn flag(b: &BodyHir, e: ExprId, env: &LocalEnv) -> Option<bool> {
    let e = body_path_string(b, e)
        .and_then(|name| env.immutable.get(&name).copied())
        .unwrap_or(e);
    match b.exprs().get(unwrap_group(b, e))? {
        HirExpr::Literal(Literal::Bool(v)) => Some(*v),
        _ => None,
    }
}
fn property(b: &BodyHir, stmt: HirStmt) -> Option<&str> {
    let HirStmt::Attr(a) = stmt else { return None };
    let HirAttr::Property(Some(n), _) = b.attrs().get(a)? else {
        return None;
    };
    b.text(*n)
}

impl ExprChecker<'_> {
    pub(super) fn controller_enum_type(
        &mut self,
        key: &str,
        e: ExprId,
        env: &LocalEnv,
    ) -> Option<TypeId> {
        let name = crate::model::nodes::controller_enum(key)?;
        let ty = self.resolver.types.prelude_enum(name)?;
        let diagnostic = |checker: &Self, message: String| {
            let mut d = CompilerDiagnostic::error(
                "E205",
                checker.universe.path(checker.owner.file),
                checker.expr_span(e),
                message,
            );
            if let TypeKind::Nominal(def) = checker.resolver.types.get(ty) {
                let variants = def
                    .members
                    .iter()
                    .map(|(variant, _)| format!("`.{variant}`"))
                    .collect::<Vec<_>>()
                    .join(", ");
                d.suggestion = Some(format!(
                    "Use an unquoted {name} variant for `{key}`. Choose from {variants}."
                ));
            }
            d
        };
        if let Some(member) = dot_member_name(self.body, e)
            && (self.resolver.types.variant(ty, member).is_none()
                || matches!(
                    self.body.exprs().get(unwrap_group(self.body, e)),
                    Some(HirExpr::DotMember {
                        has_argument_list: true,
                        ..
                    })
                ))
        {
            self.resolver.diagnostics.push(diagnostic(
                self,
                format!("invalid {name} variant .{member}"),
            ));
        }
        let actual = self.check_expr(e, env, Some(ty));
        if self.resolver.types.strip_option(actual) != ty {
            self.resolver
                .diagnostics
                .push(diagnostic(self, format!("{key} expects {name}")));
        }
        Some(actual)
    }
    pub(super) fn catalog_property(
        &mut self,
        control: &crate::catalog::Control,
        aid: Handle<HirAttr>,
        key: &str,
        e: ExprId,
        env: &LocalEnv,
    ) -> TypeId {
        let Some(p) = control.property(key) else {
            if !crate::model::nodes::NodeProperties::STYLES.accepts(key) {
                self.resolver.error_at(
                    self.owner,
                    aid,
                    "E205",
                    format!("unknown property `{key}`"),
                );
            }
            return self.check_property(key, e, env);
        };
        if matches!(
            Controller::for_tag(&control.key).and_then(|c| c.property(key)),
            Some(crate::model::nodes::NativeProperty::Keyword(_))
        ) && let Some(ty) = self.controller_enum_type(key, e, env)
        {
            return ty;
        }
        let kind = &p.ty.kind;
        if !p.modes.contains(&crate::catalog::Mode::Read)
            && self
                .resolver
                .eval_const_expr(self.owner, self.body, e, &BTreeMap::new(), None)
                .is_none()
        {
            self.resolver.error_at(
                self.owner,
                aid,
                "E205",
                format!("`{key}` requires a fixed value"),
            );
        }
        if let Some(variant) = control.variants.iter().find(|v| v.id == *kind)
            && let Some(member) = crate::sema::dot_member_name(self.body, e)
            && !variant.cases.iter().any(|case| case.name == member)
        {
            self.resolver
                .error_at(self.owner, aid, "E205", format!("unknown `{kind}` case"));
        }
        if kind == "Duration" && domains::number(self.body, e).is_some_and(|(v, _)| v < 0.) {
            self.resolver
                .error_at(self.owner, aid, "E205", format!("`{key}` expects Duration"));
        }
        if kind == "Length"
            && domains::number(self.body, e).is_some_and(|(_, u)| u.is_empty())
            && Controller::for_tag(&control.key)
                .and_then(|c| c.property(key))
                .is_some_and(|prop| {
                    matches!(
                        prop,
                        crate::model::nodes::NativeProperty::Scalar
                            | crate::model::nodes::NativeProperty::ScalarOr(_)
                    )
                })
        {
            return self.check_expr(e, env, None);
        }
        if let Some(abi) = crate::model::types::builtin(kind) {
            let expected = self.type_from_abi_id(
                abi | if p.ty.nullable {
                    fret_loader::NULLABLE_TYPE_BIT
                } else {
                    0
                },
            );
            return self.check_expr_assigned(e, env, expected);
        }
        self.check_expr(e, env, None)
    }
    pub(super) fn is_catalog_control_handle(&self, sym: crate::hir::Symbol) -> bool {
        self.handle_nodes
            .get(&sym)
            .and_then(|id| self.body.nodes().get(*id))
            .and_then(|node| nominal_name(self.body, node.tag))
            .is_some_and(|tag| self.universe.control(self.owner.file, &tag).is_some())
    }
    pub(super) fn handle_has_data_output(
        &self,
        sym: crate::hir::Symbol,
        member: &str,
        env: &LocalEnv,
    ) -> bool {
        let Some(&id) = self.handle_nodes.get(&sym) else {
            return false;
        };
        let Some(node) = self.body.nodes().get(id) else {
            return false;
        };
        let Some(tag) = nominal_name(self.body, node.tag) else {
            return false;
        };
        if self
            .universe
            .resolve(self.owner.file, &tag)
            .filter(|s| s.kind == ItemKind::Component)
            .and_then(|s| self.universe.component_contract(s.owner))
            .is_some_and(|c| c.outputs.contains_key(member))
        {
            return true;
        }
        if self
            .universe
            .control(self.owner.file, &tag)
            .is_some_and(|c| {
                c.outputs
                    .iter()
                    .any(|o| o.key == member && o.usage == "value" && o.visibility == "public")
            })
        {
            return true;
        }
        let controller = env
            .wrapped
            .as_ref()
            .filter(|(root, _)| *root == id)
            .and_then(|(_, t)| Controller::for_tag(t))
            .or_else(|| Controller::for_tag(&tag));
        controller.is_some_and(|c| c.output_type(member).is_some())
    }
    pub(super) fn controller_output(
        &mut self,
        sym: crate::hir::Symbol,
        member: &str,
        env: &LocalEnv,
    ) -> TypeId {
        let b = self.body;
        if let Some(&id) = self.handle_nodes.get(&sym)
            && let Some(node) = b.nodes().get(id)
        {
            let mut catalog = None;
            if let Some(control) =
                nominal_name(b, node.tag).and_then(|t| self.universe.control(self.owner.file, &t))
            {
                if let Some(out) = control
                    .outputs
                    .iter()
                    .find(|o| o.key == member && o.usage == "value" && o.visibility == "public")
                {
                    catalog = NativeOutput::catalog(&out.kind);
                } else {
                    self.resolver.error_at(
                        self.owner,
                        id,
                        "E205",
                        format!("unknown output `{member}`"),
                    );
                    return TypeId::ERROR;
                }
            }
            let controller = env
                .wrapped
                .as_ref()
                .filter(|(root, _)| *root == id)
                .and_then(|(_, t)| Controller::for_tag(t))
                .or_else(|| Controller::for_tag(&nominal_name(b, node.tag)?));
            match catalog.or_else(|| controller.and_then(|c| c.output_type(member))) {
                Some(NativeOutput::Scalar(abi)) => return self.type_from_abi_id(abi),
                Some(NativeOutput::NullableList(abi)) => {
                    let ty = self.type_from_abi_id(abi);
                    let list = self.resolver.types.list(ty);
                    return self.resolver.types.option(list);
                }
                None => {}
            }
        }
        self.resolver.types.unknown()
    }
    pub(super) fn forwarded_modes(
        &mut self,
        id: NodeId,
        node: &HirNode,
        contract: Option<&std::sync::Arc<ComponentContract>>,
        env: &LocalEnv,
    ) {
        let b = self.body;
        let Some(contract) = contract else {
            return;
        };
        let Some((path, events)) = contract
            .forwarded_root
            .as_ref()
            .and_then(|r| r.controller.as_ref())
        else {
            return;
        };
        let Some((_, _, cb)) = self.universe.body(contract.owner) else {
            return;
        };
        let Some(root) = component_body_block(cb)
            .and_then(|sc| cb.block(sc))
            .and_then(|ss| {
                ss.iter().find_map(|s| {
                    if let HirStmt::Node(n) = *s {
                        cb.nodes().get(n)
                    } else {
                        None
                    }
                })
            })
        else {
            return;
        };
        let Some(c) = Controller::for_tag(path) else {
            return;
        };
        let args = node_actuals_block(cb, root)
            .and_then(|a| cb.block(a))
            .unwrap_or_default();
        let Some(spread) = args.iter().rposition(|s| {
            let HirStmt::Attr(a) = *s else {
                return false;
            };
            matches!(cb.attrs().get(a), Some(HirAttr::Spread(_)))
        }) else {
            return;
        };
        let mode = match c {
            Controller::DragNumber => "integer",
            Controller::Listbox | Controller::Accordion => "multiple",
            Controller::Slider => "default_value",
            _ => return,
        };
        // Declared parameters are consumed before spreading the remaining props.
        if contract.parameters.contains_key(mode) || events.is_empty() {
            return;
        }
        let Some(actual) = node_prop_expr(b, node, mode) else {
            return;
        };
        let fixed = args[spread + 1..]
            .iter()
            .any(|stmt| property(cb, *stmt) == Some(mode));
        let value = if c == Controller::Slider {
            Some(matches!(b.exprs().get(actual), Some(HirExpr::List(_))))
        } else if fixed {
            node_prop_expr(cb, root, mode).and_then(|x| flag(cb, x, &LocalEnv::default()))
        } else {
            flag(b, actual, env)
        };
        let Some(value) = value else {
            self.resolver.error_at(
                self.owner,
                id,
                "E205",
                format!("dynamic `{mode}` changes the event payload"),
            );
            return;
        };
        for label in events {
            let invalid = match c {
                Controller::DragNumber => {
                    value
                        && (!label.starts_with("Int")
                            || (!label.ends_with('?')
                                && node_prop_expr(b, node, "allow_empty")
                                    .is_some_and(|e| flag(b, e, env) != Some(false))))
                }
                Controller::Slider | Controller::Listbox | Controller::Accordion => {
                    label.starts_with("List<") != value
                }
                _ => false,
            };
            if invalid {
                self.resolver.error_at(
                    self.owner,
                    id,
                    "E205",
                    "expression type differs from forwarded event payload",
                );
            }
        }
    }
    pub(super) fn controller_event(
        &mut self,
        env: &LocalEnv,
        event: &str,
        named: Option<&str>,
    ) -> Option<Fields> {
        use Controller::*;
        use PrimitiveType as P;
        let b = self.body;
        let node = b.nodes().get(env.native_node?)?;
        let tag = &env.property_target.as_ref()?.tag;
        if let Some(control) = self.universe.control(self.owner.file, tag) {
            let event = control.events.iter().find(|e| e.key == event)?;
            return Some(
                event
                    .payload
                    .fields()
                    .into_iter()
                    .map(|(name, t)| {
                        let ty = t
                            .abi()
                            .map(|abi| self.type_from_abi_id(abi))
                            .unwrap_or_else(|| self.resolver.types.unknown());
                        (name.map(str::to_owned), ty)
                    })
                    .collect(),
            );
        }
        let ctrl = Controller::for_tag(tag)?;
        let prop = |k| node_prop_expr(b, node, k);
        let mode = |k| prop(k).and_then(|v| flag(b, v, env));
        let value = prop("value").or_else(|| prop("default_value"));
        let val_ty = value.and_then(|e| self.expr_types.get(e.index()).copied().flatten());
        let one = |n: &str, ty| Some(vec![(Some(n.into()), ty)]);
        let forwarded = crate::sema::component::node_has_root_spread(b, node);
        let key = match (ctrl, event) {
            (DragNumber, "change") => "integer",
            (Listbox | Accordion, "change" | "select") => "multiple",
            (TreeView, "change" | "select") => "selection_mode",
            _ => "",
        };
        let conditional = |key| {
            crate::sema::component::structure::node_items(b, node).any(|stmt| {
                let HirStmt::Rule(id) = stmt else {
                    return false;
                };
                b.rules()
                    .get(id)
                    .and_then(|r| b.block(r.effects))
                    .unwrap_or_default()
                    .iter()
                    .any(|s| property(b, *s) == Some(key))
            })
        };
        if !key.is_empty()
            && env
                .wrapped
                .as_ref()
                .is_none_or(|(id, _)| Some(*id) != env.native_node)
            && (prop(key).is_some_and(|v| mode(key).is_none() && dot_member_name(b, v).is_none())
                || conditional(key))
        {
            self.resolver.error_owner(
                self.owner,
                "E205",
                format!("dynamic `{key}` changes the event payload"),
            );
            return None;
        }
        let binding = node_actuals_block(b, node)
            .and_then(|sc| b.block(sc))
            .unwrap_or_default()
            .iter()
            .find_map(|s| match *s {
                HirStmt::Attr(a) => match b.attrs().get(a)? {
                    HirAttr::Binding(k, _, sc) if b.text(*k) == Some("value") => {
                        b.block(*sc)?.iter().find_map(|s| match *s {
                            HirStmt::Expr(e) => body_path_string(b, e)
                                .and_then(|n| env.locals.get(&n))
                                .map(|l| l.ty),
                            HirStmt::Control(Control::Place, path) => {
                                Some(self.check_place_block(path, env))
                            }
                            _ => None,
                        })
                    }
                    _ => None,
                },
                _ => None,
            });
        if ctrl == ToggleGroup && matches!(event, "change" | "select") {
            let dynamic = prop("multiple").is_some() && mode("multiple").is_none();
            let actual = prop("multiple")
                .and_then(|id| body_path_string(b, id))
                .and_then(|n| self.boolean_actuals.get(&n).copied());
            let ty = binding.or(val_ty);
            if conditional("multiple") || dynamic && ty.is_none() {
                self.resolver.error_owner(
                    self.owner,
                    "E205",
                    "dynamic multiple requires a typed selection value",
                );
                return None;
            }
            if let Some(ty) = ty
                && !matches!(self.resolver.types.get(ty), TypeKind::TypeParam { .. })
            {
                let payload =
                    crate::sema::toggle_payload(Some(ty), mode("multiple").or(actual), |v| {
                        self.resolver.types.list_elem(v).is_some()
                    });
                let key = self
                    .resolver
                    .types
                    .list_elem(ty)
                    .unwrap_or_else(|| self.resolver.types.strip_option(ty));
                if payload.is_none()
                    || dynamic
                        && !(self.resolver.types.is_discrete_key(key)
                            || matches!(self.resolver.types.get(key), TypeKind::TypeParam { .. }))
                {
                    self.resolver.error_owner(self.owner,"E205","multiple and selection disagree, expected a key for single selection or List<Key> for multiple selection");
                    return None;
                }
            }
        }
        let mut item = binding
            .or(val_ty)
            .map(|t| self.resolver.types.list_elem(t).unwrap_or(t))
            .map(|t| self.resolver.types.strip_option(t));
        let wires = crate::sema::component::structure::event_wires(
            self.universe,
            self.owner.file,
            b,
            node_body_block(b, node),
            ctrl,
        );
        let mut container = None;
        for (nodes, slot) in [
            (&wires.items, &mut item),
            (&wires.containers, &mut container),
        ] {
            for &id in nodes {
                let child = b.nodes().get(id)?;
                // A presentation key is a fallback only for absent or nullable item keys.
                for k in crate::sema::component::structure::event_keys(b, child)
                    .into_iter()
                    .flatten()
                {
                    let ty = self
                        .expr_types
                        .get(k.index())
                        .copied()
                        .flatten()
                        .unwrap_or_else(|| self.resolver.types.unknown());
                    let t = self.resolver.types.strip_option(ty);
                    if self.resolver.types.is_indeterminate(t) {
                        continue;
                    }
                    if slot.is_some_and(|prev| {
                        prev != t
                            && !matches!(self.resolver.types.get(prev), TypeKind::TypeParam { .. })
                    }) {
                        self.resolver
                            .error_at(self.owner, id, "E205", "conflicting RowKey type");
                    }
                    *slot = Some(t);
                    if !self.resolver.types.is_option(ty) {
                        break;
                    }
                }
            }
        }
        if forwarded && matches!(ctrl, Slider | DragNumber | Listbox | Accordion) {
            return None;
        }
        let number = self.prim(P::Number);
        let text = self.prim(P::String);
        let boolean = self.prim(P::Bool);
        let int = self.prim(P::Int);
        let u64_ty = self.prim(P::U64);
        match (ctrl, event) {
            (Overlay | EdgeOverlay, "dismiss")
            | (Button | HoldButton, "press")
            | (Typewriter, "advance" | "complete")
            | (Form, "submit") => Some(vec![]),
            (TextEdit, "change") => one("value", text),
            (ToastViewport, "expanded_change") => one("expanded", boolean),
            (Rating, "change") => one("value", number),
            (Slider, "change") => {
                if wires.dynamic_thumbs {
                    self.resolver
                        .error_owner(self.owner, "E205", "dynamic Slider value shape");
                }
                one(
                    "value",
                    if wires.thumbs > 1
                        || val_ty.is_some_and(|ty| self.resolver.types.list_elem(ty).is_some())
                    {
                        self.resolver.types.list(number)
                    } else {
                        number
                    },
                )
            }
            (DragNumber, "change") => {
                let ty = if mode("integer") == Some(true) {
                    int
                } else {
                    number
                };
                let nullable = prop("allow_empty").is_some() && mode("allow_empty") != Some(false)
                    || val_ty.is_some_and(|ty| {
                        self.resolver.types.is_option(ty) || self.resolver.types.is_null(ty)
                    });
                one(
                    "value",
                    if nullable {
                        self.resolver.types.option(ty)
                    } else {
                        ty
                    },
                )
            }
            (ToggleGroup | Accordion | Listbox | Tabs | TreeView, "change" | "select") => {
                let Some(t) = item else {
                    if ctrl == Listbox {
                        self.resolver
                            .error_owner(self.owner, "E205", "cannot infer RowKey type");
                    }
                    return None;
                };
                if ctrl == ToggleGroup
                    && prop("multiple").is_some()
                    && mode("multiple").is_none()
                    && let Some(ty) = binding.or(val_ty)
                {
                    if matches!(self.resolver.types.get(ty), TypeKind::TypeParam { .. }) {
                        // The specialization selects the field. Preserve T for either named spelling.
                        return one(if named == Some("keys") { "keys" } else { "key" }, ty);
                    }
                    if self.resolver.types.list_elem(ty).is_some() {
                        return one("keys", ty);
                    }
                }
                if mode("multiple") == Some(true)
                    || prop("selection_mode").and_then(|e| dot_member_name(b, e))
                        == Some("multiple")
                {
                    one("keys", self.resolver.types.list(t))
                } else {
                    one(
                        "key",
                        if ctrl != Accordion
                            && binding.or(val_ty) == Some(t)
                            && (ctrl != ToggleGroup || mode("allow_empty") == Some(false))
                        {
                            t
                        } else {
                            self.resolver.types.option(t)
                        },
                    )
                }
            }
            (Tabs, "close") | (TreeView, "activate") | (SlotTransfer, "pickup" | "cancel") => {
                one("key", item?)
            }
            (TreeView, "rename") => Some(vec![
                (Some("key".into()), item?),
                (Some("label".into()), text),
            ]),
            (SlotTransfer, "transfer") => Some(vec![
                (Some("from".into()), item?),
                (Some("to".into()), item?),
            ]),
            (TreeView, "drop") => Some(
                vec![
                    ("sources", self.resolver.types.list(item?)),
                    ("target", item?),
                    ("zone", text),
                    ("external", boolean),
                    ("kind", u64_ty),
                    ("handles", self.resolver.types.list(u64_ty)),
                    ("text", self.resolver.types.option(text)),
                ]
                .into_iter()
                .map(|(k, t)| (Some(k.into()), t))
                .collect(),
            ),
            (Sortable, _) => {
                let c = self.resolver.types.option(container?);
                Some(
                    vec![
                        ("key", item?),
                        ("container", c),
                        ("index", int),
                        ("from_container", c),
                        ("to_container", c),
                        ("from_index", int),
                        ("to_index", int),
                        ("edge", text),
                    ]
                    .into_iter()
                    .map(|(k, t)| (Some(k.into()), t))
                    .collect(),
                )
            }
            _ => None,
        }
    }
}
