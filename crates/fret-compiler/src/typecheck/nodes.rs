//! Legacy source checking for node properties and controller payloads.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::catalog::{Control, Property};
use fret_loader::schema::*;

use super::{
    expr,
    structure::{Cardinality, branches},
    types::{base, nullable, optional},
    *,
};

pub(crate) use crate::model::nodes::{
    Controller, NativeOutput, NativeProperty, NodeProperties, RootController,
    builtin_property_keywords, controller_stale_config_alias, element_properties, native_keyword,
};

impl RootController {
    pub(crate) fn declared(component: &ast::Component) -> Option<Self> {
        let controller = name(&component.wraps()?.controller()?);
        Some(Controller::for_tag(&controller).map_or(Self::Host(None), Self::Native))
    }
}

impl NodeProperties {
    pub(super) fn accepts(self, catalogs: &PackageCatalogs, name: &str) -> bool {
        self.accepts_with(name, || {
            self.custom
                .and_then(|id| catalogs.get(id))
                .is_some_and(|control| control.property(name).is_some())
        })
    }

    pub(super) fn catalog_property<'a>(
        self,
        catalogs: &'a PackageCatalogs,
        name: &str,
    ) -> Option<(&'a Control, &'a Property)> {
        let control = catalogs.get(self.custom?)?;
        let property = control.property(name)?;
        // The standard catalog mirrors native properties. Keep the native bidirectional
        // checker for Prelude enums and transitional numeric length inputs.
        if control.package == "fret-base"
            && matches!(
                self.controller.and_then(|c| c.property(name)),
                Some(NativeProperty::Keyword(_) | NativeProperty::ScalarOr(TY_LENGTH_ID))
            )
        {
            return None;
        }
        // Shared style fields use the richer built-in type and record rules.
        if BuiltinProp::from_name(name).is_some_and(|prop| prop.mod_caps() != 0) {
            return None;
        }
        Some((control, property))
    }
}

// A dot in a condition or match pattern does not constrain the result type.
fn needs_keyword_hint(expr: &ast::Expr) -> bool {
    match expr {
        ast::Expr::DotEnum(_) => true,
        ast::Expr::Group(group) => group.expression().as_ref().is_some_and(needs_keyword_hint),
        ast::Expr::Ternary(choice) => choice.operands().skip(1).any(|v| needs_keyword_hint(&v)),
        ast::Expr::Match(choice) => choice
            .arms()
            .filter_map(|arm| arm.value())
            .any(|v| needs_keyword_hint(&v)),
        _ => false,
    }
}

impl Checker<'_> {
    // Relative lengths retain their units across the controller boundary. Subscribe
    // to their reference dimensions even when a parameter supplies the length.
    pub(super) fn emit_controller_metrics(&mut self, site: Site, node: &SyntaxNode, value: &Expr) {
        if base(value.ty) != TY_LENGTH_ID {
            return;
        }
        let unit = expr::scalar(value).map(|bits| expr::length_parts(bits).0);
        let both = matches!(unit, None | Some(LEN_TAG_VMIN | LEN_TAG_VMAX));
        for (needed, name, token) in [
            (
                unit.is_none_or(|u| u == LEN_TAG_REM),
                "__controller_font_scale",
                ".text_a11y_scale",
            ),
            (both || unit == Some(LEN_TAG_VW), "__controller_width", ".w"),
            (
                both || unit == Some(LEN_TAG_VH),
                "__controller_height",
                ".h",
            ),
        ] {
            if needed && let Some(metric) = tokens::builtin_token(QueryRoot::View, token) {
                self.emit_value(site, node, name, metric, None);
            }
        }
    }

    pub(super) fn native_expr(
        &mut self,
        site: Site,
        env: &Env,
        name: &str,
        property: NativeProperty,
        ast: ast::Expr,
    ) -> Option<Expr> {
        let NativeProperty::Keyword(cases) = property else {
            return self.expr(site, env, ast, property.hint());
        };
        let enum_name = match name {
            "side" => "AnchorSide",
            "align" | "snap_align" => "AnchorAlign",
            "placement" => "Placement",
            "orientation" => "Orientation",
            _ => return self.expr(site, env, ast, None),
        };
        // Keep legacy String parameters and literals inferable during migration.
        let hint = if needs_keyword_hint(&ast) {
            let ty = self.checked.types.prelude_enum(enum_name);
            Some(nullable(self.type_result(ty, site, ast.syntax())?))
        } else {
            None
        };
        let value = self.expr(site, env, ast, hint)?;
        if !self
            .checked
            .types
            .get(value.ty)
            .is_some_and(|nominal| nominal.origin.is_none() && nominal.name == enum_name)
        {
            return Some(value);
        }
        native_keyword(value, cases)
    }

    pub(super) fn validate_native_property(
        &mut self,
        site: Site,
        node: &SyntaxNode,
        name: &str,
        property: NativeProperty,
        value: &Expr,
    ) -> bool {
        let ty = base(value.ty);
        let scalar = matches!(ty, TY_INT_ID | TY_NUMBER_ID | TY_RATIO_ID);
        let valid = value.ty == TY_NULL_LITERAL
            || match property {
                NativeProperty::Any | NativeProperty::Style => true,
                NativeProperty::Exact(expected) => ty == expected,
                NativeProperty::NumberList => self
                    .checked
                    .types
                    .list_elem(ty)
                    .is_some_and(|elem| matches!(elem, TY_NUMBER_ID | TY_INT_ID)),
                NativeProperty::Scalar => scalar,
                NativeProperty::ScalarOr(unit) => scalar || ty == unit,
                NativeProperty::Keyword(names) => {
                    let analysis = self.static_values();
                    matches!(ty, TY_STRING_ID | TY_U64_ID)
                        && !analysis.origins(value).flatten().any(|origin| {
                            expr::text(origin).is_some_and(|text| !names.contains(&text))
                                || base(origin.ty) == TY_U64_ID
                                    && analysis.scalar_origin(origin).is_some_and(|bits| {
                                        !names.iter().any(|name| bits == blake3_64(name.as_bytes()))
                                    })
                        })
                }
            };
        if !valid {
            let domain = match property {
                NativeProperty::Keyword(names) => names.join(", "),
                NativeProperty::NumberList => "a List<Number>".to_owned(),
                NativeProperty::Exact(ty) => match ty {
                    TY_INT_ID => "Int",
                    TY_BOOL_ID => "Bool",
                    TY_STRING_ID => "String",
                    TY_COLOR_ID => "Color",
                    TY_DURATION_ID => "Duration",
                    TY_LENGTH_ID => "Length",
                    _ => "the declared type",
                }
                .to_owned(),
                _ => "a scalar of the declared type".to_owned(),
            };
            self.error(site, node, "E205", format!("`{name}` expects {domain}"));
        }
        valid
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct NativeInputs(BTreeMap<String, Option<NativeInput>>);

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct NativeInput {
    ty: Ty,
    mode: Option<bool>,
}

impl NativeInputs {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn apply(&mut self, checker: &Checker<'_>, name: &str, value: Option<&Expr>) {
        let mode_props = matches!(
            name,
            "multiple" | "integer" | "allow_empty" | "selection_mode"
        );
        if mode_props
            || matches!(
                name,
                "value" | "default_value" | "key" | "item_key" | "preview_target"
            )
        {
            let input = value.map(|value| NativeInput {
                ty: value.ty,
                mode: if name == "selection_mode" {
                    let analysis = checker.static_values();
                    analysis.known(value, |origin| {
                        expr::text(origin)
                            .map(|mode| mode == "multiple")
                            .or_else(|| {
                                analysis
                                    .scalar_origin(origin)
                                    .map(|bits| bits == blake3_64(b"multiple"))
                            })
                    })
                } else if mode_props {
                    checker.static_values().scalar(value).map(|bits| bits != 0)
                } else {
                    None
                },
            });
            self.0.insert(name.to_owned(), input);
        }
    }

    pub(super) fn spread(&mut self, inputs: &Self) {
        self.0
            .extend(inputs.0.iter().map(|(name, input)| (name.clone(), *input)));
    }

    fn mode(&self, key: &str, default: bool) -> Option<bool> {
        match self.0.get(key) {
            None
            | Some(Some(NativeInput {
                ty: TY_NULL_LITERAL,
                ..
            })) => Some(default),
            Some(input) => input.and_then(|input| input.mode),
        }
    }

    fn key_domain(&self) -> KeyDomain {
        let fallback = match self.0.get("key") {
            Some(Some(input)) if base(input.ty) == TY_STRING_ID => KeyDomain::Exact(TY_STRING_ID),
            Some(None) => KeyDomain::Unknown,
            _ => KeyDomain::Unspecified,
        };
        match self.0.get("item_key") {
            Some(Some(input)) if input.ty != TY_NULL_LITERAL => {
                let key = KeyDomain::of(input.ty);
                if optional(input.ty) {
                    key.merge(fallback)
                } else {
                    key
                }
            }
            Some(None) => KeyDomain::Unknown,
            _ => fallback,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
enum KeyDomain {
    #[default]
    Unspecified,
    Exact(Ty),
    Unknown,
}

impl KeyDomain {
    fn of(ty: Ty) -> Self {
        match base(ty) {
            ty @ (TY_STRING_ID | TY_INT_ID | TY_U64_ID) => Self::Exact(ty),
            _ => Self::Unknown,
        }
    }

    fn merge(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unspecified, other) | (other, Self::Unspecified) => other,
            (Self::Exact(left), Self::Exact(right)) if left == right => self,
            _ => Self::Unknown,
        }
    }

    fn ty(self) -> Option<Ty> {
        if let Self::Exact(ty) = self {
            Some(ty)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct Parts {
    count: Cardinality,
    key: KeyDomain,
}

impl Parts {
    const NONE: Self = Self {
        count: Cardinality::ZERO,
        key: KeyDomain::Unspecified,
    };

    fn add(self, other: Self) -> Self {
        Self {
            count: self.count.add(other.count),
            key: self.key.merge(other.key),
        }
    }

    fn either(self, other: Self) -> Self {
        Self {
            count: self.count.either(other.count),
            key: self.key.merge(other.key),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct NativeEvents {
    controller: Option<Controller>,
    value: Option<Ty>,
    row_key: Option<Ty>,
    sortable_container_key: Option<Ty>,
    slider_list: Option<bool>,
    multiple: Option<bool>,
    integer: Option<bool>,
    allow_empty: bool,
}

impl Checker<'_> {
    fn native_part_key(&self, mut site: (u16, u32)) -> KeyDomain {
        // A part attached to a component lands on its resolved native root.
        while let Some(&callee) = self.checked.component_calls.get(&site) {
            let Some(root) = self
                .checked
                .owners
                .get(usize::from(callee))
                .and_then(|owner| {
                    self.checked
                        .structure
                        .verified_roots
                        .get(&(owner.module, owner.node.range().start))
                })
            else {
                return KeyDomain::Unknown;
            };
            site = (callee, root.syntax().range().start);
        }
        self.native_node_inputs
            .get(&site)
            .map_or(KeyDomain::Unspecified, NativeInputs::key_domain)
    }

    fn part_shapes(
        &self,
        owner: u16,
        syntax: &SyntaxNode,
        names: &[&str],
        exported: bool,
    ) -> Parts {
        match syntax.kind() {
            K::IfNode | K::MatchNode => branches(syntax)
                .map(|body| {
                    body.map_or(Parts::NONE, |body| {
                        self.part_shapes(owner, &body, names, exported)
                    })
                })
                .reduce(Parts::either)
                .unwrap_or(Parts::NONE),
            K::ForNode => {
                let mut parts = ast::ForNode::cast(syntax.clone())
                    .and_then(|node| node.body())
                    .map_or(Parts::NONE, |body| {
                        self.part_shapes(owner, body.syntax(), names, exported)
                    });
                if parts.count != Cardinality::ZERO {
                    parts.count = Cardinality::ANY;
                }
                parts
            }
            K::Slot if !exported && names.contains(&"thumb") => Parts {
                count: Cardinality::ANY,
                key: KeyDomain::Unspecified,
            },
            K::Node => {
                let Some(node) = ast::Node::cast(syntax.clone()) else {
                    return Parts::NONE;
                };
                let id = (owner, syntax.range().start);
                let call = self.checked.component_calls.get(&id).copied();
                let template = call.and_then(|id| self.checked.owners.get(usize::from(id)));
                let forward = |inner: &str| {
                    template.zip(call).map_or(Parts::NONE, |(template, owner)| {
                        self.part_shapes(owner, &template.node, &[inner], true)
                    })
                };
                let mut parts = Parts::NONE;
                for part in node.parts().filter(|part| !exported || part.is_exported()) {
                    if part
                        .name()
                        .is_some_and(|label| names.contains(&key(&label).as_str()))
                    {
                        let shape = if let Some(inner) = part.inner_part() {
                            forward(&key(&inner))
                        } else {
                            Parts {
                                count: Cardinality::ONE,
                                key: self.native_part_key(id),
                            }
                        };
                        parts = parts.add(shape);
                    }
                }
                for part in node.body().iter().flat_map(ast::NodeBody::exported_parts) {
                    if part
                        .name()
                        .is_some_and(|label| names.contains(&key(&label).as_str()))
                        && let Some(inner) = part.inner_part()
                    {
                        parts = parts.add(forward(&key(&inner)));
                    }
                }
                if !exported
                    && template.is_some_and(|template| {
                        ast::Component::cast(template.node.clone())
                            .is_some_and(|component| component.wraps().is_some())
                    })
                {
                    return parts;
                }
                node.body().map_or(parts, |body| {
                    parts.add(self.part_shapes(owner, body.syntax(), names, exported))
                })
            }
            K::Component | K::ComponentBody | K::Body | K::NodeBody | K::FillSlot | K::Slot => {
                syntax.children().fold(Parts::NONE, |parts, child| {
                    parts.add(self.part_shapes(owner, &child, names, exported))
                })
            }
            _ => Parts::NONE,
        }
    }

    pub(super) fn native_events(
        &self,
        owner: u16,
        controller: Controller,
        properties: &NativeInputs,
        body: &SyntaxNode,
    ) -> NativeEvents {
        use Controller::*;
        let values = ["value", "default_value"].map(|name| properties.0.get(name).copied());
        let value = values
            .into_iter()
            .flatten()
            .flatten()
            .map(|input| input.ty)
            .find(|&ty| ty != TY_NULL_LITERAL);
        let parts = match controller {
            Slider => &["thumb"][..],
            Tabs => &["tab"],
            Accordion => &["trigger", "content"],
            TreeView | CheckboxGroup | ToggleGroup | RadioGroup | Menu | MenuItem | MenuBar => {
                &["item"]
            }
            Listbox | Select | Combobox | CommandPalette => &["option"],
            SlotTransfer => &["slot"],
            Sortable => &["sortable_item"],
            _ => &[],
        };
        let parts = if parts.is_empty() {
            Parts::NONE
        } else {
            self.part_shapes(owner, body, parts, false)
        };
        // A compound command palette can receive all its options via a slot.
        // With no local key evidence, use the v1 RowKey representation for its
        // select relay. Keep rejecting ambiguous or mixed concrete key domains.
        let part_key = if controller == CommandPalette
            && matches!(parts.key, KeyDomain::Unspecified)
            && parts.count == Cardinality::ZERO
            && ast::Component::cast(self.checked.owners[usize::from(owner)].node.clone())
                .is_some_and(|component| component.wraps().is_some())
            && body.descendants().any(|child| child.kind() == K::Slot)
        {
            KeyDomain::Exact(TY_U64_ID)
        } else {
            parts.key
        };
        let item_key_domain = values.into_iter().flatten().fold(part_key, |keys, input| {
            keys.merge(match input {
                Some(input) if input.ty == TY_NULL_LITERAL => KeyDomain::Unspecified,
                Some(input) => {
                    KeyDomain::of(self.checked.types.list_elem(input.ty).unwrap_or(input.ty))
                }
                None => KeyDomain::Unknown,
            })
        });
        let row_key = if controller == Sortable
            && matches!(item_key_domain, KeyDomain::Unspecified)
            && let Some(preview) = properties.0.get("preview_target").copied()
        {
            match preview {
                Some(input) if input.ty == TY_NULL_LITERAL => None,
                Some(input) => {
                    KeyDomain::of(self.checked.types.list_elem(input.ty).unwrap_or(input.ty)).ty()
                }
                None => None,
            }
        } else {
            item_key_domain.ty()
        };
        let sortable_container_key = if controller == Sortable {
            let list_key = self
                .part_shapes(owner, body, &["sortable_list"], false)
                .key
                .ty();
            list_key.or(row_key)
        } else {
            None
        };
        NativeEvents {
            controller: Some(controller),
            value,
            row_key,
            sortable_container_key,
            slider_list: (controller == Slider)
                .then(|| self.slider_list(parts.count, values.into_iter().flatten()))
                .flatten(),
            multiple: if controller == TreeView {
                properties.mode("selection_mode", false)
            } else {
                properties.mode("multiple", false)
            },
            integer: properties.mode("integer", false),
            allow_empty: properties.mode("allow_empty", controller == ToggleGroup) != Some(false)
                || values
                    .into_iter()
                    .flatten()
                    .any(|input| input.is_none_or(|input| optional(input.ty))),
        }
    }

    fn slider_list(
        &self,
        thumbs: Cardinality,
        values: impl Iterator<Item = Option<NativeInput>>,
    ) -> Option<bool> {
        if thumbs.min >= 2 {
            return Some(true);
        }
        let mut list = false;
        let mut scalar = false;
        let mut may_be_absent = true;
        for input in values {
            let ty = input?.ty;
            if ty == TY_NULL_LITERAL {
                continue;
            }
            if self.checked.types.list_elem(ty).is_some() {
                list = true;
            } else if matches!(base(ty), TY_INT_ID | TY_NUMBER_ID | TY_RATIO_ID) {
                scalar = true;
            } else {
                return None;
            }
            if !optional(ty) {
                may_be_absent = false;
                break;
            }
        }
        scalar |= may_be_absent;
        list |= scalar && thumbs.max >= 2;
        match (scalar, list) {
            (true, false) => Some(false),
            (false, true) => Some(true),
            _ => None,
        }
    }

    pub(super) fn native_event_arguments(
        &mut self,
        site: Site,
        handler: &ast::On,
        context: NativeEvents,
        event: &str,
    ) -> Result<Option<PortArguments>, ()> {
        use Controller::*;
        let Some(controller) = context.controller else {
            return Ok(None);
        };
        let fields = || {
            handler
                .binding_fields()
                .take_while(|field| !field.is_rest())
        };
        let value = |default| context.value.unwrap_or(default);
        let node = handler.syntax();
        let list = |this: &mut Self, element| {
            let ty = this.checked.types.list(element);
            this.type_result(ty, site, node).ok_or(())
        };
        let dynamic = |this: &mut Self, mode| {
            if fields().any(|field| {
                field
                    .binder()
                    .is_some_and(|binder| binder.identifier().is_some())
            }) {
                this.error(
                    site,
                    node,
                    "E205",
                    format!("cannot bind `{event}` payload with dynamic `{mode}`"),
                );
                Err(())
            } else {
                Ok(None)
            }
        };
        let needs_key = matches!(
            (controller, event),
            (Tabs, "change" | "close")
                | (
                    TreeView,
                    "rename"
                        | "activate"
                        | "expand"
                        | "toggle"
                        | "delete"
                        | "drop"
                        | "change"
                        | "select"
                )
                | (
                    Listbox | Select | Combobox | ToggleGroup,
                    "change" | "select"
                )
                | (Accordion, "change")
                | (CheckboxGroup | RadioGroup, "change")
                | (Menu | MenuItem | MenuBar | CommandPalette, "select")
                | (SlotTransfer, "pickup" | "cancel" | "transfer" | "preview")
                | (Sortable, "drag_start" | "drag_over" | "reorder" | "cancel")
        );
        if matches!(
            (controller, event),
            (
                TreeView | Listbox | Select | Combobox | ToggleGroup,
                "change" | "select"
            )
        ) && context.multiple.is_none()
        {
            return dynamic(
                self,
                if controller == TreeView {
                    "selection_mode"
                } else {
                    "multiple"
                },
            );
        }
        let row_key = match context.row_key {
            Some(ty) => ty,
            None if needs_key && !(controller == Accordion && context.value.is_some()) => {
                return dynamic(self, "RowKey type");
            }
            None => TY_NULL_LITERAL,
        };
        let optional_key = nullable(row_key);
        let container_key = nullable(context.sortable_container_key.unwrap_or(row_key));
        let selected_key = if context.value == Some(row_key) {
            row_key
        } else {
            optional_key
        };
        let arguments: &[(&str, Ty)] = match (controller, event) {
            (Tabs, "close") => &[("key", row_key)],
            (TreeView, "rename") => &[("key", row_key), ("label", TY_STRING_ID)],
            (TreeView, "activate") => &[("key", row_key)],
            (TreeView, "expand") => &[("key", row_key), ("expanded", TY_BOOL_ID)],
            (TreeView, "toggle") => &[("key", row_key), ("checked", TY_BOOL_ID)],
            (TreeView, "delete") => &[("keys", list(self, row_key)?)],
            // Native dispatch reads object fields by name. Shared fields work
            // for either shape, and each variant has its own positional order.
            (TreeView, "drop")
                if fields().count() > 3
                    || fields().any(|field| {
                        field.key().is_some_and(|field| {
                            matches!(
                                key(&field).as_str(),
                                "external" | "kind" | "handles" | "text"
                            )
                        })
                    }) =>
            {
                &[
                    ("external", TY_BOOL_ID),
                    ("kind", TY_U64_ID),
                    ("handles", list(self, TY_U64_ID)?),
                    ("text", nullable(TY_STRING_ID)),
                    ("target", row_key),
                    ("zone", TY_STRING_ID),
                ]
            }
            (TreeView, "drop") => &[
                ("sources", list(self, row_key)?),
                ("target", row_key),
                ("zone", TY_STRING_ID),
            ],
            (TreeView | Listbox | Select | Combobox | ToggleGroup, "change" | "select") => {
                match context.multiple {
                    Some(true) => &[("keys", list(self, row_key)?)],
                    Some(false) if controller == ToggleGroup && context.allow_empty => {
                        &[("key", optional_key)]
                    }
                    Some(false) => &[("key", selected_key)],
                    None => {
                        return dynamic(
                            self,
                            if controller == TreeView {
                                "selection_mode"
                            } else {
                                "multiple"
                            },
                        );
                    }
                }
            }
            (Accordion, "change") if context.multiple.is_none() && context.value.is_some() => {
                &[("value", value(TY_NULL_LITERAL))]
            }
            (Accordion, "change") => match context.multiple {
                Some(true) => &[("keys", list(self, row_key)?)],
                Some(false) => &[("key", optional_key)],
                None => return dynamic(self, "multiple"),
            },
            (CheckboxGroup, "change") => &[("keys", list(self, row_key)?)],
            (Tabs | RadioGroup, "change") => &[("key", selected_key)],
            (Menu | MenuItem | MenuBar | CommandPalette, "select") => &[("key", optional_key)],
            (SlotTransfer, "pickup" | "cancel") => &[("key", row_key)],
            (SlotTransfer, "transfer" | "preview") => &[("from", row_key), ("to", row_key)],
            (Sortable, "drag_start" | "cancel") => &[
                ("key", row_key),
                ("container", container_key),
                ("index", TY_INT_ID),
            ],
            (Sortable, "drag_over" | "reorder") => &[
                ("key", row_key),
                ("from_container", container_key),
                ("to_container", container_key),
                ("from_index", TY_INT_ID),
                ("to_index", TY_INT_ID),
                ("edge", TY_STRING_ID),
            ],
            (Overlay | EdgeOverlay | Menu | CommandPalette, "dismiss")
            | (CommandPalette, "back")
            | (InputCapture, "cancel")
            | (Button | HoldButton, "press")
            | (Typewriter, "complete" | "advance")
            | (Form, "submit" | "reset") => &[],
            (
                Overlay | EdgeOverlay | Menu | Collapsible | Select | Combobox | Autocomplete
                | CommandPalette,
                "open_change",
            ) => &[("open", TY_BOOL_ID)],
            (EdgeOverlay, "active_snap_point_change") => &[("active_snap_point", TY_NUMBER_ID)],
            (Toggle | Checkbox | MenuItemCheckbox | MenuItemRadio, "change") => {
                &[("value", value(nullable(TY_BOOL_ID)))]
            }
            (Rating, "change") => &[("value", TY_NUMBER_ID)],
            (Switch, "change") => &[("value", TY_BOOL_ID)],
            (TextEdit | PinInput | RadialMenu | InputCapture, "change") => {
                &[("value", TY_STRING_ID)]
            }
            (Autocomplete | Field, "change") => &[("value", value(TY_STRING_ID))],
            (PinInput, "complete") | (Combobox, "create") => &[("value", TY_STRING_ID)],
            (Slider, "change") => &[(
                "value",
                match context.slider_list {
                    Some(true) => list(self, TY_NUMBER_ID)?,
                    Some(false) => TY_NUMBER_ID,
                    None => return dynamic(self, "Slider value shape"),
                },
            )],
            (DragNumber, "change") => {
                let ty = match context.integer {
                    Some(true) => TY_INT_ID,
                    Some(false) => TY_NUMBER_ID,
                    None => return dynamic(self, "integer"),
                };
                let ty = if context.allow_empty {
                    nullable(ty)
                } else {
                    ty
                };
                &[("value", ty)]
            }
            (ScrollBar | SplitPane, "change") => &[("value", TY_NUMBER_ID)],
            (ResizablePanelGroup, "change") => &[("value", value(TY_NULL_LITERAL))],
            (Carousel, "change") => &[("page", TY_INT_ID)],
            (ToastViewport, "expanded_change") => &[("expanded", TY_BOOL_ID)],
            _ => return Ok(None),
        };
        Ok(Some(
            arguments
                .iter()
                .map(|&(key, ty)| (Some(key.to_owned()), ty))
                .collect(),
        ))
    }
}
