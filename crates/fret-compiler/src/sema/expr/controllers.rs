//! Controller ports whose types depend on instance configuration and item keys.
use super::*;
use crate::model::nodes::{Controller, NativeOutput};
use crate::sema::component::{ComponentContract, node_prop_expr};

type Fields = Vec<(Option<String>, TypeId)>;
fn flag(b: &BodyHir, e: ExprId, env: &LocalEnv) -> Option<bool> {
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
            self.push_error(
                self.expr_span(e),
                "E205",
                format!("invalid {name} variant .{member}"),
            );
        }
        let actual = self.check_expr(e, env, Some(ty));
        if self.resolver.types.strip_option(actual) != ty {
            self.push_error(self.expr_span(e), "E205", format!("{key} expects {name}"));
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
    pub(super) fn controller_output(
        &mut self,
        sym: crate::hir::Symbol,
        member: &str,
        env: &LocalEnv,
    ) -> TypeId {
        let b = self.body;
        for (id, node) in b.nodes().iter() {
            if node
                .handle
                .is_some_and(|h| matches!(b.exprs().get(h),Some(HirExpr::HandleRef(n)) if *n==sym))
            {
                let mut catalog = None;
                if let Some(control) = nominal_name(b, node.tag)
                    .and_then(|t| self.universe.control(self.owner.file, &t))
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
    pub(super) fn controller_event(&mut self, env: &LocalEnv, event: &str) -> Option<Fields> {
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
                        let ty = crate::model::types::builtin(&t.kind)
                            .map(|abi| self.type_from_abi_id(abi))
                            .unwrap_or_else(|| self.resolver.types.unknown());
                        (
                            name.map(str::to_owned),
                            if t.nullable {
                                self.resolver.types.option(ty)
                            } else {
                                ty
                            },
                        )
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
        let mut item = binding
            .or(val_ty)
            .map(|t| self.resolver.types.list_elem(t).unwrap_or(t))
            .map(|t| self.resolver.types.strip_option(t));
        let mut thumbs = 0;
        let mut dynamic = false;
        let mut container = None;
        if matches!(
            ctrl,
            Slider | Listbox | Accordion | Sortable | SlotTransfer | TreeView | ToggleGroup | Tabs
        ) {
            let mut queue = vec![(node_body_block(b, node)?, false)];
            while let Some((sc, nested)) = queue.pop() {
                for s in b.block(sc).unwrap_or_default() {
                    match *s {
                        HirStmt::Control(
                            Control::If | Control::For | Control::Scope | Control::Else,
                            x,
                        ) => queue.push((x, true)),
                        HirStmt::Node(id) => {
                            if let Some(child) = b.nodes().get(id) {
                                if let Some(x) = node_body_block(b, child) {
                                    queue.push((x, nested));
                                }
                                for part in b.block(child.children).unwrap_or_default() {
                                    if let HirStmt::Part(p) = *part
                                        && let Some(part) = b.parts().get(p)
                                    {
                                        let name = b.text(part.name)?;
                                        if name == "thumb" {
                                            thumbs += 1;
                                            dynamic |= nested;
                                        }
                                        let mut keys = Vec::new();
                                        let key_part = match ctrl {
                                            Listbox => name == "option",
                                            Accordion => matches!(name, "trigger" | "content"),
                                            TreeView | ToggleGroup => name == "item",
                                            Tabs => name == "tab",
                                            SlotTransfer => name == "slot",
                                            Sortable => {
                                                matches!(name, "sortable_item" | "sortable_list")
                                            }
                                            _ => false,
                                        };
                                        if !key_part {
                                            continue;
                                        }
                                        if let Some(k) = node_prop_expr(b, child, "item_key") {
                                            keys.push(k);
                                        } else if let Some(k) = node_prop_expr(b, child, "id")
                                            .or_else(|| node_prop_expr(b, child, "row_key"))
                                        {
                                            keys.push(k);
                                        }
                                        // A node key supplies a fallback only for a missing or nullable item key.
                                        if let Some(k) = node_prop_expr(b, child, "key")
                                            && keys.first().is_none_or(|&primary| {
                                                let ty = self.check_expr(primary, env, None);
                                                self.resolver.types.is_option(ty)
                                                    || self.resolver.types.is_unknown(ty)
                                            })
                                        {
                                            keys.push(k);
                                        }
                                        for k in keys {
                                            let t = self.check_expr(k, env, None);
                                            let t = self.resolver.types.strip_option(t);
                                            if self.resolver.types.is_unknown(t) {
                                                continue;
                                            }
                                            let slot = if name == "sortable_list" {
                                                &mut container
                                            } else {
                                                &mut item
                                            };
                                            if slot.is_some_and(|prev| prev != t) && ctrl != Slider
                                            {
                                                self.resolver.error_at(
                                                    self.owner,
                                                    id,
                                                    "E205",
                                                    "conflicting RowKey type",
                                                );
                                            }
                                            *slot = Some(t);
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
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
                if dynamic {
                    self.resolver
                        .error_owner(self.owner, "E205", "dynamic Slider value shape");
                }
                one(
                    "value",
                    if thumbs > 1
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
                        self.resolver.types.is_any_nullable(ty) || self.resolver.types.is_null(ty)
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
