//! Node actuals, controller inputs, and root property forwarding.

use crate::typecheck::structure::lints::events::{edited_input, is_value_event};

use super::*;
use tags::TagResolution;

pub(in crate::typecheck) mod tags;

struct CheckedNode {
    name: String,
    properties: NodeProperties,
    inputs: NativeInputs,
    seen: BTreeMap<String, Expr>,
    mask_blend: (bool, bool),
    attached_component: Option<u16>,
    secret_sink_node: Option<&'static str>,
    check_secret: bool,
    one_line: bool,
    axes: Axes,
}

impl Checker<'_> {
    pub(super) fn node(&mut self, site: Site, env: &Env, node: &ast::Node) {
        let Some(CheckedNode {
            name: n,
            properties: node_properties,
            mut inputs,
            seen,
            mask_blend,
            attached_component,
            secret_sink_node,
            check_secret,
            one_line,
            axes: (width, height),
        }) = self.check_node_inputs(site, env, node)
        else {
            return;
        };
        let start = node.syntax().range().start;
        let controller = node_properties.controller;
        let custom = node_properties.custom.and_then(|id| self.catalogs.get(id));
        if let Some(body) = node.body() {
            let mut events = BTreeSet::new();
            for handler in body.syntax().children().filter_map(ast::On::cast) {
                if let Some(event) = handler.event().and_then(|event| event.identifier())
                    && !events.insert(event.text().to_owned())
                {
                    self.error(
                        site,
                        handler.syntax(),
                        "E207",
                        format!("duplicate event handler `{}`", event.text()),
                    );
                }
            }
            self.forward_events(site, &body, attached_component, &mut events);
            let mut env = env.clone();
            env.node_properties = Some(node_properties);
            env.mask_blend = mask_blend;
            env.secret_sink_node = secret_sink_node;
            env.native_events = NativeEvents::default();
            env.catalog_control = node_properties.custom;
            env.attached_component = attached_component.map(|owner| (owner, env.parent_axes));
            env.edited_input = if events.iter().any(|event| is_value_event(event)) {
                edited_input(&seen)
            } else {
                None
            };
            env.parent_axes = if let Some((owner, parent)) = env.attached_component {
                self.slot_parent_axes(owner, String::new(), parent)
            } else if seen.get("display").and_then(scalar) == Some(blake3_64(b"contents")) {
                env.parent_axes
            } else {
                child_axes(&n, &seen, (width, height))
            };
            let native = controller.filter(|_| attached_component.is_none() && !events.is_empty());
            let mut handlers = Vec::new();
            let first = self.checked.bindings.len();
            self.body_with_handlers(site, &mut env, body.syntax(), native.map(|_| &mut handlers));
            if check_secret
                && secret_sink_node.is_some()
                && self.checked.bindings[first..].iter().any(|binding| {
                    binding.owner == site.owner
                        && matches!(
                            binding.name.as_str(),
                            "text" | "rich_text" | "value" | "content"
                        )
                        && self
                            .checked
                            .dags
                            .get(binding.dag as usize)
                            .is_some_and(|dag| {
                                self.checked.types.taint(dag.root.ty) == Taint::OuterSecret
                            })
                })
            {
                let height = if one_line { Axis::Extrinsic } else { height };
                if self.require_secret_axes(site, node.syntax(), (width, height)) {
                    self.checked.secret_hosts.insert((site.owner, start));
                }
            }
            self.body_native_inputs(&mut inputs, body.syntax(), &self.checked.bindings[first..]);
            if let Some(controller) = native {
                let events = self.native_events(site.owner, controller, &inputs, body.syntax());
                for (handler, mut env) in handlers {
                    env.native_events = events;
                    self.on(site, &env, &handler);
                }
            }
        } else {
            self.check_mask_blend(site, node.syntax(), mask_blend);
        }
        if attached_component.is_none()
            && let Some(control) = custom
        {
            self.check_catalog_parts(site, node, control);
            self.check_catalog_required_properties(site, node, control, &seen);
        }
        if !inputs.is_empty() {
            self.native_node_inputs.insert((site.owner, start), inputs);
        }
    }

    // Finish argument inference before recursing into the child scope.
    fn check_node_inputs(
        &mut self,
        site: Site,
        env: &Env,
        node: &ast::Node,
    ) -> Option<CheckedNode> {
        let path = node.name()?;
        let n = name(&path);
        let start = node.syntax().range().start;
        let delegated = env
            .wrapped_root
            .filter(|&(root, _)| root == start)
            .map(|(_, controller)| controller);
        let (callee, catalog) = match self.resolve_node_tag(site.module, &n, delegated) {
            TagResolution::Component(module, component) => (Some((module, component)), None),
            TagResolution::Catalog(control) => (None, Some(control)),
            TagResolution::Unresolved => {
                self.unknown_node_tag(site, &path, &n);
                return None;
            }
            TagResolution::Builtin | TagResolution::Native | TagResolution::DeferredHost => {
                (None, None)
            }
        };
        let node_properties = if let Some((module, callee)) = &callee {
            self.forwarded_properties(*module, callee, delegated)
        } else {
            let host_part = catalog.is_none()
                && matches!(env.wrapped_root, Some((_, RootController::Host(_))))
                && node.parts().next().is_some();
            NodeProperties::for_node(
                &n,
                delegated.or(host_part.then_some(RootController::Host(None))),
                catalog,
            )
        };
        let controller = node_properties.controller;
        let custom = node_properties.custom.and_then(|id| self.catalogs.get(id));
        let mut generics = if let Some((_, comp)) = &callee {
            comp.type_params()
                .map(|p| p.names().map(|t| t.text().to_owned()).collect::<Vec<_>>())
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut callee_env = Env::default();
        if callee.is_some() {
            callee_env.subst = self.explicit_type_arguments(site, env, &path, &generics)?;
        }
        let params: BTreeMap<_, _> = callee
            .as_ref()
            .and_then(|(_, comp)| comp.parameters())
            .into_iter()
            .flat_map(|params| {
                params
                    .parameters()
                    .filter(|p| p.mode() != ast::ParamMode::RootProps)
                    .map(|p| (decl_name(p.syntax()), p))
                    .collect::<Vec<_>>()
            })
            .collect();
        let has_root = callee
            .as_ref()
            .is_some_and(|(_, component)| has_root_props(component));
        let mut seen: BTreeMap<String, Expr> = BTreeMap::new();
        let mut mask_blend = (false, false);
        if let Some(actuals) = node.actuals() {
            for actual in actuals.arguments() {
                let authored = actual.key().map(|k| key(&k)).unwrap_or_else(|| {
                    if let Some(positional) =
                        custom.and_then(|control| control.positional.as_deref())
                    {
                        return crate::catalog::source_key(positional);
                    }
                    match n.as_str() {
                        "text" => "text",
                        "rich_text" => "rich_text",
                        "icon" => "icon",
                        "image" => "src",
                        "spacer" => "len",
                        _ => "",
                    }
                    .to_owned()
                });
                let catalog_property = node_properties
                    .catalog_property(self.catalogs, &authored)
                    .filter(|_| !params.contains_key(&authored));
                let k = catalog_property.map_or_else(
                    || authored.clone(),
                    |(_, property)| crate::catalog::source_key(&property.key),
                );
                let k = if params.contains_key(&k) || catalog_property.is_some() {
                    k
                } else {
                    match k.as_str() {
                        "translate_x" => "x".into(),
                        "translate_y" => "y".into(),
                        _ => k,
                    }
                };
                if (callee.is_some() && !has_root && !params.contains_key(&k))
                    || (n == "button" && k.starts_with("on_"))
                {
                    self.error(
                        site,
                        actual.syntax(),
                        "E408",
                        format!("unknown argument `{k}`"),
                    );
                    continue;
                }
                if seen.contains_key(&k) {
                    let code = if params.contains_key(&k) {
                        "E207"
                    } else {
                        "E_DUPLICATE_PROP"
                    };
                    self.error(
                        site,
                        actual.syntax(),
                        code,
                        format!("duplicate argument `{k}`"),
                    );
                    continue;
                }
                if matches!(
                    n.as_str(),
                    "row" | "col" | "flow" | "grid" | "grid_lanes" | "stack" | "frame"
                ) && k == "src"
                {
                    self.error(
                        site,
                        actual.syntax(),
                        "E205",
                        "use `bg_image` to paint an image on a layout container",
                    );
                    continue;
                }
                let bound_value_port = k == "value" && actual.binding().is_some();
                if (actual.key().is_some() || custom.is_some())
                    && !params.contains_key(&k)
                    && (!bound_value_port || custom.is_some())
                    && !self.validate_property(site, actual.syntax(), node_properties, &k)
                {
                    continue;
                }
                let native = controller
                    .and_then(|control| control.property(&k))
                    .filter(|_| !params.contains_key(&k));
                let expected_asset = (k == "icon").then_some(TY_ASSET_ICON_ID);
                let secret_sink = match (n.as_str(), k.as_str()) {
                    ("text", "text" | "value" | "content") => Some(TY_STRING_ID),
                    ("rich_text", "rich_text" | "text" | "value" | "content") => {
                        Some(TY_RICH_TEXT_ID)
                    }
                    ("TextInput" | "text_input" | "TextArea" | "text_area", "value" | "text") => {
                        Some(TY_STRING_ID)
                    }
                    _ => None,
                };
                let ast_value = actual
                    .expression()
                    .or_else(|| actual.binding().and_then(|b| b.expression()));
                let render_slot_id = n == "render_slot" && k == "id";
                let media_texture = matches!(k.as_str(), "texture" | "fallback_texture")
                    && !params.contains_key(&k)
                    && catalog_property.is_none();
                if (render_slot_id || media_texture)
                    && actual
                        .binding()
                        .is_some_and(|binding| binding.mode() != Some(ast::BindingMode::Read))
                {
                    let property = if render_slot_id { "render_slot id" } else { &k };
                    self.error(
                        site,
                        actual.syntax(),
                        "E407",
                        format!("{property} is a read-only property"),
                    );
                    continue;
                }
                if render_slot_id {
                    if let Some(value) =
                        ast_value.and_then(|value| self.expr(site, env, value, Some(TY_INT_ID)))
                    {
                        if scalar(&value).is_some_and(|bits| u32::try_from(bits as i64).is_err()) {
                            self.error(
                                site,
                                actual.syntax(),
                                "E205",
                                "render_slot id must fit in u32",
                            );
                        }
                        self.emit_value(site, actual.syntax(), &k, value.clone(), None);
                        seen.insert(k, value);
                    }
                    continue;
                }
                let value = if let Some(param) = params.get(&k)
                    && let Some(decl_ty) = param.type_expr()
                    && let Some((module, _)) = &callee
                {
                    let inner = Site {
                        module: *module,
                        ..site
                    };
                    let value = if let Some(pattern) = InferencePattern::new(
                        self.program,
                        *module,
                        &decl_ty,
                        &generics,
                        &callee_env.subst,
                    ) {
                        self.actual_value(site, env, &actual, ast_value, None)
                            .and_then(|value| {
                                pattern.infer(&self.checked.types, value.ty, &mut callee_env.subst);
                                let expected = self.ty(inner, &decl_ty, &callee_env)?;
                                self.assign_actual(site, &actual, value, expected)
                            })
                    } else {
                        self.ty(inner, &decl_ty, &callee_env).and_then(|expected| {
                            self.actual_value(site, env, &actual, ast_value, Some(expected))
                        })
                    };
                    value.and_then(|value| {
                        self.constrain_value(site, actual.syntax(), *module, Some(decl_ty), value)
                    })
                } else if let Some(property) = catalog_property {
                    self.catalog_property(
                        site,
                        env,
                        property,
                        catalog::PropertyInput::Actual(&actual, ast_value),
                    )
                } else if actual
                    .binding()
                    .and_then(|binding| binding.mode())
                    .is_some_and(|mode| mode != ast::BindingMode::Read)
                {
                    self.actual_value(site, env, &actual, ast_value, None)
                } else if let Some(e) = ast_value.clone()
                    && let Some(native) = native.filter(|p| !matches!(p, NativeProperty::Style))
                    && secret_sink.is_none()
                {
                    self.native_expr(site, env, &k, native, e)
                } else if let Some(e) = ast_value {
                    let expected = if (matches!(
                        n.as_str(),
                        "grid" | "grid_lanes" | "scroll" | "scroll_view" | "scroll-view"
                    ) || callee.is_some())
                        && matches!(k.as_str(), "cols" | "rows")
                    {
                        self.track_list_ty(site, actual.syntax())
                    } else if matches!(&e, ast::Expr::Literal(_)) {
                        secret_sink.or(expected_asset)
                    } else {
                        expected_asset
                    };
                    if actual.key().is_none()
                        || bound_value_port
                        || node_properties.accepts(self.catalogs, &k)
                    {
                        let site = if !bound_value_port && scroll_style_property(&k) {
                            site.with_scroll()
                        } else {
                            site
                        };
                        self.property(site, env, &k, e, expected, secret_sink.is_none())
                    } else {
                        self.expr(site, env, e, None)
                    }
                } else {
                    self.actual_value(site, env, &actual, None, None)
                };
                let Some(value) = value else {
                    continue;
                };
                if matches!(k.as_str(), "cols" | "rows") && !params.contains_key(&k) {
                    self.validate_auto_repeats(site, actual.syntax(), node_properties, &value);
                }
                if let Some(native) = native
                    && secret_sink.is_none()
                    && !self.validate_native_property(site, actual.syntax(), &k, native, &value)
                {
                    continue;
                }
                if let Some(ty) = secret_sink {
                    let inner = self
                        .checked
                        .types
                        .secret_inner(value.ty)
                        .unwrap_or(value.ty);
                    if self.is_any_nullable(value.ty)
                        || inner != ty && !(ty == TY_RICH_TEXT_ID && inner == TY_STRING_ID)
                    {
                        self.error(
                            site,
                            actual.syntax(),
                            "E205",
                            "text content has an incompatible or nullable type",
                        );
                    }
                } else if !params.contains_key(&k) {
                    self.public(site, actual.syntax(), &value, &k, true);
                }
                if params.contains_key(&k) {
                    self.emit_value(site, actual.syntax(), &k, value.clone(), None);
                } else {
                    if catalog_property.is_none()
                        && native.is_none_or(|property| matches!(property, NativeProperty::Style))
                    {
                        match k.as_str() {
                            "mask" => mask_blend.0 = scalar(&value) != Some(blake3_64(b"none")),
                            "blend_mode" => mask_blend.1 = true,
                            _ => {}
                        }
                    }
                    if matches!(
                        native,
                        Some(
                            NativeProperty::ScalarOr(TY_LENGTH_ID)
                                | NativeProperty::Exact(TY_LENGTH_ID)
                        )
                    ) {
                        self.emit_controller_metrics(site, actual.syntax(), &value);
                    }
                    self.emit_style_value(site, actual.syntax(), &k, value.clone());
                }
                seen.insert(k, value);
            }
        }
        if n == "host_slot" && callee.is_none() {
            if let Some(key) = seen
                .get("key")
                .and_then(super::expr::text)
                .filter(|key| !key.is_empty() && !seen.contains_key("id"))
            {
                self.checked
                    .host_slot_nodes
                    .insert((site.owner, node.syntax().range().start), key.to_owned());
            } else {
                self.error(
                    site,
                    node.syntax(),
                    "E205",
                    "host_slot requires a non-empty literal key",
                );
            }
        }
        for (name, param) in &params {
            if param.mode() == ast::ParamMode::Input
                && param.default_value().is_none()
                && !seen.contains_key(name)
            {
                self.error(
                    site,
                    node.syntax(),
                    "E408",
                    format!("missing required parameter `{name}`"),
                );
            }
        }
        let mut inputs = NativeInputs::default();
        for item in node.actuals().iter().flat_map(ast::Actuals::items) {
            match item {
                ast::PropertyArgument::Spread(_) => inputs.spread(&env.root_native_inputs),
                ast::PropertyArgument::Argument(actual) => {
                    if let Some(name) = actual.key().map(|name| key(&name))
                        && !params.contains_key(&name)
                        && let Some(value) = seen.get(&name)
                    {
                        inputs.apply(self, &name, Some(value));
                    }
                }
            }
        }
        let mut attached_component = None;
        if let Some((module, callee)) = callee {
            if let Some(body) = node.body() {
                self.body_native_inputs(&mut inputs, body.syntax(), &[]);
            }
            generics.retain(|t| !callee_env.subst.contains_key(t));
            if generics.is_empty() {
                if let Some(owner) = self.component(
                    Site { module, ..site },
                    &callee,
                    callee_env.subst,
                    delegated,
                    if has_root {
                        inputs.clone()
                    } else {
                        NativeInputs::default()
                    },
                ) {
                    attached_component = Some(owner);
                    if let Some(&(width, height)) = self.secret_layout_requirements.get(&owner) {
                        let (parent_w, parent_h) = env.parent_axes;
                        self.require_secret_axes(
                            site,
                            node.syntax(),
                            (
                                if width { parent_w } else { Axis::Extrinsic },
                                if height { parent_h } else { Axis::Extrinsic },
                            ),
                        );
                    }
                    self.checked
                        .component_calls
                        .insert((site.owner, start), owner);
                }
            } else {
                self.error(
                    site,
                    node.syntax(),
                    "E201",
                    format!(
                        "cannot infer component type arguments {}",
                        generics.join(", ")
                    ),
                );
            }
        }
        let single_line_input = matches!(n.as_str(), "TextInput" | "text_input");
        let input = single_line_input || matches!(n.as_str(), "TextArea" | "text_area");
        let secret_sink_node = match n.as_str() {
            "text" => Some("text"),
            "rich_text" => Some("rich_text"),
            "TextInput" | "text_input" => Some("text_input"),
            "TextArea" | "text_area" => Some("text_area"),
            _ => None,
        };
        let text_secret = (input || matches!(n.as_str(), "text" | "rich_text"))
            && seen.iter().any(|(n, v)| {
                matches!(n.as_str(), "text" | "rich_text" | "value" | "content")
                    && self.checked.types.taint(v.ty) == Taint::OuterSecret
            });
        let (parent_w, parent_h) = env.parent_axes;
        let axis = |key, parent| {
            seen.get(key)
                .or_else(|| seen.get("size"))
                .map_or(Axis::Intrinsic, |value| extrinsic(value, parent))
        };
        let (width, height) = (axis("w", parent_w), axis("h", parent_h));
        let wrapped = env.secret_host_root.filter(|(root, _)| *root == start);
        let one_line = match seen.get("max_lines") {
            Some(max_lines) if max_lines.ty != TY_NULL_LITERAL => scalar(max_lines) == Some(1),
            _ => {
                single_line_input
                    || wrapped.is_some_and(|(_, single_line)| single_line)
                    || seen.get("truncate").and_then(scalar) == Some(1)
            }
        };
        if text_secret || wrapped.is_some() {
            let height = if one_line { Axis::Extrinsic } else { height };
            if self.require_secret_axes(site, node.syntax(), (width, height)) {
                self.checked.secret_hosts.insert((site.owner, start));
            }
        }
        let directives = super::structure::node_directives(node);
        self.check_flip_conflicts(site, node);
        if let Some(anchor) = directives
            .iter()
            .find(|directive| directive.builtin() == Some(fret_syntax::BuiltinDirective::AnchorTo))
            && !directives
                .iter()
                .any(|directive| directive.builtin() == Some(fret_syntax::BuiltinDirective::Portal))
        {
            self.error(
                site,
                anchor.syntax(),
                "E310",
                "@anchor_to requires @portal on the same node",
            );
        }
        for directive in node.directives() {
            self.directive(site, env, &directive);
        }
        Some(CheckedNode {
            name: n,
            properties: node_properties,
            inputs,
            seen,
            mask_blend,
            attached_component,
            secret_sink_node,
            check_secret: !text_secret && wrapped.is_none(),
            one_line,
            axes: (width, height),
        })
    }

    fn body_native_inputs(
        &self,
        inputs: &mut NativeInputs,
        body: &SyntaxNode,
        bindings: &[ValueBinding],
    ) {
        for property in body.children().filter_map(ast::Property::cast) {
            if let Some(name) = property.key() {
                let start = property.syntax().range().start;
                let value = bindings
                    .iter()
                    .find(|binding| binding.span == start)
                    .and_then(|binding| self.checked.dags.get(binding.dag as usize))
                    .map(|dag| &dag.root);
                inputs.apply(self, &key(&name), value);
            }
        }
        for block in body.children().filter_map(ast::WhenBlock::cast) {
            self.body_native_inputs(inputs, block.syntax(), &[]);
        }
    }

    fn forwarded_properties(
        &self,
        module: usize,
        component: &ast::Component,
        controller: Option<RootController>,
    ) -> NodeProperties {
        let Some(root) = self
            .checked
            .structure
            .resolved_roots
            .get(&(module, component.syntax().range().start))
        else {
            return NodeProperties::STYLES;
        };
        let controller = root.controller.or(controller);
        let catalog = match self.resolve_node_tag(root.module, &root.tag, controller) {
            TagResolution::Catalog(control) => Some(control),
            TagResolution::Builtin | TagResolution::Native | TagResolution::DeferredHost => None,
            TagResolution::Component(..) | TagResolution::Unresolved => {
                return NodeProperties::STYLES;
            }
        };
        NodeProperties::for_node(&root.tag, controller, catalog)
    }

    pub(super) fn validate_property(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        properties: NodeProperties,
        name: &str,
    ) -> bool {
        if properties.closed && !properties.accepts(self.catalogs, name) {
            let diagnostic = CompilerDiagnostic::error(
                "E205",
                self.path(site.module),
                span(node),
                if let Some(control) = properties.custom.and_then(|id| self.catalogs.get(id)) {
                    format!("unknown property `{name}` on `{}`", control.key)
                } else {
                    format!("unknown built-in property `{name}`")
                },
            );
            let mut diagnostic = diagnostic;
            if properties.custom.is_none()
                && let Some(hint) = fret_loader::schema::AuthoringSchema::css_migration_hint(name)
            {
                diagnostic = diagnostic.with_suggestion(hint);
            }
            self.diagnostics.push(diagnostic);
            return false;
        }
        true
    }
}
