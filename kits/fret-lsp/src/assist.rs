use std::{borrow::Cow, collections::BTreeSet, fmt::Write as _};

use fret_data::{
    asset::AssetUri,
    schema::{
        DescriptorCatalog, Members, PayloadDescriptor, TagDescriptor, Type, TypeGraph, TypeId,
    },
};
use fret_syntax::{
    BuiltinDirective, SyntaxKind as K, SyntaxNode,
    ast::{self, AstNode, BindingMode, Expr, ParamMode},
};
use fret_tooling::{
    ByteSpan,
    catalog::{
        AuthoringSchema, TagScope, canonical_descriptor_property, descriptor_properties,
        general_descriptor_properties, source_property_key,
    },
    docs::builtin_property_docs,
    prelude_functions,
    semantic::{
        CompletionKind, DocumentIndex, ReferenceKind, SymbolKind, SymbolSite, deprecation,
        documentation, grouped_forwarding_at,
    },
};
use tower_lsp_server::ls_types::CompletionItemKind as Item;

use crate::{
    actions::{Emission, Payload, Signature, field_key, reference},
    files::Files,
    index::Index,
    project::{LinkedDocument, Project, RootProperties},
    syntax::{
        ancestors, argument_gap, argument_key_position, argument_span, bytes, child, contains,
        context, controller_nominal_name, controller_wire_roles, declaration_name, exported_parts,
        name, path, spelling, split_headless_path, token_before, tokens,
    },
};

const PSEUDO_STATES: &[(&str, &str)] = &[
    ("hover", "Pointer hovering over the node"),
    ("pressed", "Pointer or keyboard press active"),
    ("focused", "Node currently owns keyboard focus"),
    (
        "focus_visible",
        "Focus ring should be shown for keyboard navigation",
    ),
    (
        "focus_within",
        "Node or one of its descendants owns keyboard focus",
    ),
    (
        "focus_visible_within",
        "Node or one of its descendants shows a keyboard focus ring",
    ),
    ("disabled", "Control is disabled (Layer 3.2 precedence)"),
    ("readonly", "Control is read-only"),
    ("rtl", "Right-to-left layout direction"),
    ("selected", "Item or tab is selected"),
    ("checked", "Toggle, checkbox, or radio is checked"),
    ("indeterminate", "Mixed/indeterminate checked state"),
    ("open", "Disclosure, menu, or overlay is open"),
    (
        "exiting",
        "Node is running its exit transition before unmount",
    ),
    (
        "starting",
        "First mounted frame before entering resting styles",
    ),
    ("ending", "Node is finishing its exit transition"),
    ("empty", "Input or collection currently has no content"),
    (
        "placeholder_shown",
        "Text input is currently displaying its placeholder",
    ),
    ("active", "Active descendant or active trigger"),
    ("dragging", "Drag interaction in progress"),
    ("drop_target", "Valid drop target during drag"),
    ("resizing", "Node or split pane is actively being resized"),
    ("invalid", "Field validation error state"),
    (
        "high_contrast",
        "User prefers high contrast (Layer 3.3 precedence)",
    ),
    (
        "reduced_motion",
        "User prefers reduced motion (Layer 3.3 precedence)",
    ),
    ("first_item", "First visible child in an @item_group"),
    ("last_item", "Last visible child in an @item_group"),
];

const RADIUS_SENTINELS: &[(&str, &str)] = &[
    (
        "concentric",
        "Paint-domain concentric radius computed from enclosing radius minus border/padding inset",
    ),
    (
        "parent_radius",
        "Paint-domain radius copied directly from the enclosing painted surface",
    ),
];

const COLOR_SENTINELS: &[(&str, &str)] = &[
    (
        "inherit",
        "Inherit foreground color from the rendered slot host surface",
    ),
    (
        "transparent",
        "Fully transparent color sentinel (#00000000)",
    ),
];

const CAPABILITY_CHOICES: &[(&str, &str)] = &[
    (
        "Control",
        "Full interactive control capability alias (Layout | Paint | Composite | Typography | Transform | Motion | A11y | Hit)",
    ),
    (
        "Surface",
        "Visual surface capability alias (Layout | Paint | Composite | Typography | Transform | Motion)",
    ),
    (
        "Layout",
        "Box geometry, sizing, padding, margin, and alignment",
    ),
    (
        "Placement",
        "Size, margins, alignment and positioning within a parent",
    ),
    (
        "BoxLayout",
        "Padding, gaps, borders and arrangement of children",
    ),
    (
        "LayoutShared",
        "Overflow, direction, scroll behavior and shared layout settings",
    ),
    ("Paint", "Backgrounds, borders, radii, and surface paint"),
    (
        "Composite",
        "Opacity, shadows, blur, masks, and blend modes",
    ),
    (
        "Typography",
        "Font family, size, weight, color, and text layout",
    ),
    (
        "Transform",
        "Translation, rotation, scale, and RTL mirroring",
    ),
    ("Motion", "Transitions and animation directives"),
    ("A11y", "Accessibility labels, roles, and ARIA metadata"),
    ("Hit", "Pointer hit-testing, cursor, and focus policy"),
];

const SKIN_CAPABILITY_CHOICES: &[(&str, &str)] = &[
    ("Paint", "Backgrounds, borders, radii, and surface paint"),
    (
        "Composite",
        "Opacity, shadows, blur, masks, and blend modes",
    ),
    (
        "Typography",
        "Font family, size, weight, color, and text layout",
    ),
    (
        "Transform",
        "Translation, rotation, scale, and RTL mirroring",
    ),
    ("Motion", "Transitions and animation directives"),
];

const RADIUS_PROPS: &[&str] = &[
    "radius",
    "radius_start",
    "radius_end",
    "radius_top",
    "radius_bottom",
    "radius_top_start",
    "radius_top_end",
    "radius_bottom_start",
    "radius_bottom_end",
];

const COLOR_PROPS: &[&str] = &[
    "color",
    "bg",
    "border_color",
    "border_start_color",
    "border_end_color",
    "border_left_color",
    "border_right_color",
    "border_top_color",
    "border_bottom_color",
    "tint",
    "text_decoration_color",
    "fallback_color",
    "scrim_color",
    "caret_color",
    "selection_color",
    "placeholder_color",
    "fill",
    "stroke",
];

pub(crate) struct Candidate {
    pub(crate) label: String,
    pub(crate) detail: String,
    pub(crate) kind: Item,
    pub(crate) suffix: &'static str,
    pub(crate) documentation: Option<String>,
    pub(crate) deprecated: bool,
}

const MOD_OVERRIDE: &str = "@mod override";

impl Candidate {
    fn mod_override() -> Self {
        Self::new(MOD_OVERRIDE, Item::KEYWORD, "Mod component override")
    }

    pub(crate) fn new(label: impl Into<String>, kind: Item, detail: impl Into<String>) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
            kind,
            suffix: "",
            documentation: None,
            deprecated: false,
        }
    }

    fn symbol(
        label: String,
        site: SymbolSite<'_>,
        index: &Index,
        linked: Option<&LinkedDocument>,
    ) -> Option<Self> {
        let node = site.syntax()?;
        let kind = completion_kind(CompletionKind::Symbol(site.symbol().kind()));
        let mut item = Self::new(label, kind, signature(&node)).with_metadata(&node);
        if let Some(action) = Signature::read(site.index(), &node) {
            let docs = item.documentation.get_or_insert_with(String::new);
            if !docs.is_empty() {
                docs.push_str("\n\n");
            }
            docs.push_str(&action.wire_documentation(index, linked));
        }
        Some(item)
    }

    fn with_metadata(mut self, node: &SyntaxNode) -> Self {
        self.documentation = documentation(node);
        if let Some(deprecation) = deprecation(node) {
            self.deprecated = true;
            let note = deprecation.markdown();
            self.documentation = Some(
                self.documentation
                    .map_or_else(|| note.clone(), |docs| format!("{note}\n\n{docs}")),
            );
        }
        self
    }
}

struct Declaration<'a> {
    document: &'a DocumentIndex,
    node: SyntaxNode,
}

pub(crate) struct Assist<'a> {
    pub(crate) project: &'a Project,
    pub(crate) index: &'a Index,
    pub(crate) files: &'a Files,
    pub(crate) uri: &'a AssetUri,
    pub(crate) document: &'a DocumentIndex,
    pub(crate) catalog: &'a DescriptorCatalog,
    pub(crate) scope: &'a TagScope,
    pub(crate) linked: Option<&'a LinkedDocument>,
}

impl Assist<'_> {
    fn symbols(
        &self,
        byte: usize,
        kinds: impl Fn(SymbolKind) -> bool,
    ) -> Vec<(String, SymbolSite<'_>)> {
        let mut local = self
            .document
            .symbols()
            .iter()
            .enumerate()
            .filter(|(_, symbol)| {
                kinds(symbol.kind()) && symbol.scope().start <= byte && byte <= symbol.scope().end
            })
            .filter_map(|(id, symbol)| {
                Some((
                    symbol.name().to_owned(),
                    SymbolSite::new(self.document, id)?,
                ))
            })
            .collect::<Vec<_>>();
        local.sort_by_key(|(_, site)| site.symbol().scope().end - site.symbol().scope().start);
        local.extend(
            self.index
                .imported_symbols(self.uri, byte)
                .into_iter()
                .filter(|item| kinds(item.declaration.symbol().kind()))
                .map(|item| (item.spelling, item.declaration)),
        );
        local
    }

    fn choices(&self, byte: usize, kinds: impl Fn(SymbolKind) -> bool) -> Vec<Candidate> {
        self.symbols(byte, kinds)
            .into_iter()
            .filter_map(|(label, site)| Candidate::symbol(label, site, self.index, self.linked))
            .collect()
    }

    fn visible(&self, byte: usize, kinds: &[K]) -> Vec<(String, Declaration<'_>)> {
        self.symbols(byte, |kind| match kind {
            SymbolKind::Template => kinds.contains(&K::Component),
            SymbolKind::Enum => kinds.contains(&K::Enum),
            SymbolKind::Record => kinds.contains(&K::Struct),
            SymbolKind::Skin => kinds.contains(&K::Skin),
            _ => false,
        })
        .into_iter()
        .filter_map(|(name, site)| {
            Some((
                name,
                Declaration {
                    document: site.index(),
                    node: site.syntax()?,
                },
            ))
        })
        .collect()
    }

    fn find(&self, byte: usize, kinds: &[K], name: &str) -> Option<Declaration<'_>> {
        let mut matches = self
            .visible(byte, kinds)
            .into_iter()
            .filter(|(candidate, _)| candidate == name);
        let (_, first) = matches.next()?;
        if first.document.uri() == self.document.uri() {
            return Some(first);
        }
        matches.next().is_none().then_some(first)
    }

    fn tag(&self, owner: &str) -> Option<&TagDescriptor> {
        self.scope.resolve(self.catalog, owner).ok().flatten()
    }

    fn forwarded_roots(
        &self,
        declaration: &Declaration<'_>,
    ) -> Vec<(&TagDescriptor, RootProperties)> {
        let Ok(uri) = AssetUri::new(declaration.document.uri()) else {
            return Vec::new();
        };
        self.project
            .root_properties(self.uri, &uri, declaration.node.range().start)
            .into_iter()
            .filter_map(|root| {
                let scope = self.index.scope(&root.uri, self.catalog, self.files);
                let tag = scope
                    .resolve(self.catalog, &root.target.tag)
                    .ok()
                    .flatten()?;
                Some((tag, root))
            })
            .collect()
    }

    fn resolve_headless<'a>(
        &'a self,
        name: &'a str,
    ) -> Option<(
        &'a TagDescriptor,
        Option<(&'a str, &'a fret_data::schema::PartDescriptor)>,
    )> {
        let (controller, role) = split_headless_path(name)?;
        let tag = self.tag(&format!("headless::{controller}"))?;
        let Some(role) = role else {
            return Some((tag, None));
        };
        let (_, part) = controller_wire_roles(tag).find(|(nominal, _)| nominal == role)?;
        Some((tag, Some((role, part))))
    }

    fn controllers(&self) -> Vec<Candidate> {
        self.catalog
            .iter()
            .filter(|tag| tag.package != "fret-data")
            .filter_map(|tag| {
                let label = format!("headless::{}", controller_nominal_name(tag));
                (self.tag(&label) == Some(tag)).then(|| {
                    Candidate::new(
                        label,
                        Item::CLASS,
                        format!("{}::{} (contract {})", tag.package, tag.key, tag.contract),
                    )
                })
            })
            .collect()
    }

    fn controller_role_candidates(&self, controller: &str) -> Vec<Candidate> {
        let Some(tag) = self.tag(&format!("headless::{controller}")) else {
            return Vec::new();
        };
        let nominal_controller = controller_nominal_name(tag);
        controller_wire_roles(tag)
            .map(|(role_name, part)| {
                let mut item = Candidate::new(
                    format!("headless::{nominal_controller}::{role_name}"),
                    Item::ENUM_MEMBER,
                    format!(
                        "{nominal_controller} role `{}` ({:?}, min {}, max {:?})",
                        part.id(), part.placement(), part.min(), part.max()
                    ),
                );
                item.documentation = Some(format!(
                    "Headless controller wire role `headless::{nominal_controller}::{role_name}` (runtime part key `{}`).",
                    part.id()
                ));
                item
            })
            .collect()
    }

    fn headless_candidates(
        &self,
        prefix: &str,
        enclosing_controller: Option<&str>,
    ) -> Vec<Candidate> {
        if let Some(rest) = prefix.strip_prefix("headless::")
            && let Some((controller, _)) = rest.split_once("::")
            && !controller.is_empty()
        {
            return self.controller_role_candidates(controller);
        }
        let mut items = Vec::new();
        if let Some(controller) = enclosing_controller {
            items.extend(self.controller_role_candidates(controller));
        }
        items.extend(self.controllers());
        items
    }

    fn enclosing_wraps_controller(&self, node: &SyntaxNode) -> Option<String> {
        let controller = ancestors(node)
            .find_map(|n| ast::Component::cast(n.clone()))
            .and_then(|component| component.wraps()?.controller())?;
        let full = path(&controller);
        let (ctrl, _) = split_headless_path(&full)?;
        Some(ctrl.to_owned())
    }

    fn members(&self, owner: &str, byte: usize, kind: K) -> Vec<Candidate> {
        if let Some(declaration) = self.find(byte, &[K::Component], owner) {
            let mut members = component_members(declaration.node.clone(), kind);
            if kind == K::Event {
                let scope = bytes(declaration.node.range());
                for item in &mut members {
                    if let Some((id, _)) =
                        declaration
                            .document
                            .symbols()
                            .iter()
                            .enumerate()
                            .find(|(_, symbol)| {
                                symbol.kind() == SymbolKind::Event
                                    && symbol.scope() == scope
                                    && symbol.name() == item.label
                            })
                        && let Some(site) = SymbolSite::new(declaration.document, id)
                        && let Some(origin) = self.forwarded_event(site)
                    {
                        item.detail = format!("{} · {origin}", item.detail);
                    }
                }
            }
            return members;
        }
        let Some(tag) = self.tag(owner) else {
            return Vec::new();
        };
        match kind {
            K::Event => event_choices(tag, "root").collect(),
            K::Slot => tag
                .slots
                .iter()
                .map(|slot| {
                    Candidate::new(
                        slot.id(),
                        Item::REFERENCE,
                        format!("{:?} slot", slot.mode()),
                    )
                })
                .collect(),
            K::PartSpec => tag
                .public_parts
                .iter()
                .map(|part| {
                    Candidate::new(
                        part.key(),
                        Item::REFERENCE,
                        format!("{:?} public part", part.cardinality()),
                    )
                })
                .collect(),
            _ => Vec::new(),
        }
    }

    fn owner(&self, node: &SyntaxNode) -> Option<String> {
        name(ancestors(node).find(|node| node.kind() == K::Node)?)
    }

    fn events(&self, on: &SyntaxNode, byte: usize) -> Vec<Candidate> {
        let Some(owner) = ancestors(on).find_map(|node| ast::Node::cast(node.clone())) else {
            return Vec::new();
        };
        let mut choices = owner
            .name()
            .map_or_else(Vec::new, |name| self.members(&path(&name), byte, K::Event));
        let wraps_info = ancestors(owner.syntax())
            .find_map(|node| ast::Component::cast(node.clone()))
            .and_then(|component| component.wraps()?.controller())
            .and_then(|controller| {
                let full = path(&controller);
                let (ctrl, role) = split_headless_path(&full)?;
                let tag = self.tag(&format!("headless::{ctrl}"))?;
                let part_id = role.and_then(|role_name| {
                    controller_wire_roles(tag)
                        .find(|(nominal, _)| nominal == role_name)
                        .map(|(_, part)| part.id())
                });
                Some((tag, part_id))
            });
        if let Some((tag, wrapped_role)) = wraps_info {
            for part in owner.parts().filter_map(|part| part.name()?.identifier()) {
                choices.extend(event_choices(tag, part.text()));
            }
            if owner
                .syntax()
                .parent()
                .is_some_and(|node| node.kind() == K::ComponentBody)
            {
                choices.extend(event_choices(tag, "root"));
                if let Some(role_key) = wrapped_role {
                    choices.extend(event_choices(tag, role_key));
                }
            }
        }
        for wire_path in owner.directives().filter_map(|d| d.wire_path()) {
            let full = path(&wire_path);
            if let Some((tag, Some((_, part)))) = self.resolve_headless(&full) {
                choices.extend(event_choices(tag, part.id()));
            }
        }
        choices
    }

    fn part_owner(&self, site: &SyntaxNode) -> Option<String> {
        let owner = ancestors(site).find(|node| matches!(node.kind(), K::ModOverride | K::Node))?;
        name(owner)
    }

    pub(crate) fn general_completions(&self, byte: usize, replace: ByteSpan) -> Vec<Candidate> {
        let prefix = &self.document.source()[replace.start..byte];
        if prefix.starts_with('@') {
            let site = context(self.document, byte);
            if site.kind() == K::Module
                || ancestors(&site).any(|node| {
                    node.kind() == K::Directive
                        && node
                            .parent()
                            .is_some_and(|parent| parent.kind() == K::Module)
                })
            {
                return vec![Candidate::mod_override()];
            }
            return Vec::new();
        }
        self.symbols(byte, |kind| kind != SymbolKind::SelectiveAlias)
            .into_iter()
            .filter(|(label, _)| label.starts_with(prefix))
            .filter_map(|(label, site)| Candidate::symbol(label, site, self.index, self.linked))
            .collect()
    }

    pub(crate) fn recovered_property(&self, byte: usize, key: &str) -> HostProperty {
        let context = context(self.document, byte);
        let Some(tag) = self.owner(&context).and_then(|owner| self.tag(&owner)) else {
            return HostProperty::Unknown;
        };
        host_property(tag, key)
    }

    pub(crate) fn completions(
        &self,
        byte: usize,
        replace: ByteSpan,
    ) -> Option<(ByteSpan, Vec<Candidate>)> {
        let root = context(self.document, byte);
        let ctx = |kind| ancestors(&root).find(|node| node.kind() == kind);
        let text = self.document.source();
        if let Some(declaration) = ctx(K::ModOverride) {
            let start = ast::token(declaration, K::At)?.range().start as usize;
            if start <= byte && MOD_OVERRIDE.starts_with(&text[start..byte]) {
                let end = if text[start..].starts_with(MOD_OVERRIDE) {
                    start + MOD_OVERRIDE.len()
                } else {
                    replace.end
                };
                return Some((ByteSpan { start, end }, vec![Candidate::mod_override()]));
            }
        }
        if let Some(wraps) =
            ctx(K::WrapsClause).and_then(|node| ast::WrapsClause::cast(node.clone()))
            && wraps
                .controller()
                .is_none_or(|name| contains(name.syntax(), byte))
        {
            let prefix = text.get(replace.start..byte).unwrap_or_default();
            return Some((replace, self.headless_candidates(prefix, None)));
        }
        if let Some(attachment) = ctx(K::DirectiveAttachment)
            .and_then(|node| ast::DirectiveAttachment::cast(node.clone()))
            && attachment.builtin() == Some(BuiltinDirective::Wire)
            && let Some(payload) = attachment.payload()
            && let Some(arg_span) = argument_span(payload.syntax())
            && arg_span.start <= byte
            && byte <= arg_span.end
        {
            let prefix = text.get(replace.start..byte).unwrap_or_default();
            let enclosing = self.enclosing_wraps_controller(attachment.syntax());
            return Some((
                replace,
                self.headless_candidates(prefix, enclosing.as_deref()),
            ));
        }
        if let Some(patch_entry) = ctx(K::ThemePatchEntry) {
            if let Some(dollar) = ast::token(patch_entry, K::Dollar)
                && (dollar.range().end as usize) <= byte
                && !after_operator(patch_entry, byte, &[K::Colon, K::LBrace])
            {
                let start = dollar.range().end as usize;
                let end = token_path_end(patch_entry, text, start, replace.end.max(byte));
                return Some((ByteSpan { start, end }, self.static_user_tokens(byte)));
            }
            if after_operator(patch_entry, byte, &[K::Colon])
                && let Some(dot_span) = unary_dot_span(text, replace, byte)
            {
                return Some((
                    dot_span,
                    sentinel_candidates(COLOR_SENTINELS, "Color sentinel"),
                ));
            }
        }
        if let Some(patch) = ctx(K::ThemePatch)
            && text.get(..byte).is_some_and(|before| {
                let tail = before.trim_end_matches(|c: char| {
                    c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':')
                });
                tail.ends_with('$')
            })
            && let Some(dollar_pos) = text[..byte].rfind('$')
            && dollar_pos >= patch.range().start as usize
        {
            let start = dollar_pos + 1;
            let scope_node = ctx(K::Query).unwrap_or(patch);
            let end = token_path_end(scope_node, text, start, replace.end.max(byte));
            return Some((ByteSpan { start, end }, self.static_user_tokens(byte)));
        }
        if let Some(type_args) = ctx(K::TypeArgs)
            && let Some(parent) = type_args.parent()
        {
            if matches!(parent.kind(), K::Param | K::RootSpread) {
                if let Some(cap) = ctx(K::RootCapability)
                    && after_operator(cap, byte, &[K::Minus])
                {
                    let cap_name = ast::RootCapability::cast(cap.clone())
                        .and_then(|rc| rc.name())
                        .map(|n| path(&n));
                    return Some((replace, exclusion_candidates(cap_name.as_deref())));
                }
                let existing: BTreeSet<String> = ast::TypeArgs::cast(type_args.clone())
                    .into_iter()
                    .flat_map(|args| args.capabilities().map(|n| path(&n)).collect::<Vec<_>>())
                    .collect();
                let choices = CAPABILITY_CHOICES
                    .iter()
                    .filter(|(label, _)| {
                        !existing.contains(*label) || text.get(replace.start..byte) == Some(*label)
                    })
                    .map(|(label, doc)| {
                        let mut item = Candidate::new(*label, Item::TYPE_PARAMETER, *doc);
                        item.documentation = Some((*doc).to_owned());
                        item
                    })
                    .collect();
                return Some((replace, choices));
            }
            if matches!(parent.kind(), K::PartSpec | K::ExportPart) {
                let choices = SKIN_CAPABILITY_CHOICES
                    .iter()
                    .map(|(label, doc)| {
                        let mut item = Candidate::new(*label, Item::TYPE_PARAMETER, *doc);
                        item.documentation = Some((*doc).to_owned());
                        item
                    })
                    .collect();
                return Some((replace, choices));
            }
        }
        if let Some(when_node) =
            ancestors(&root).find(|node| matches!(node.kind(), K::WhenBlock | K::WhenElse))
            && in_when_condition(when_node, byte)
        {
            let is_postfix_state_receiver = ctx(K::PostfixField)
                .and_then(|n| ast::PostfixField::cast(n.clone()))
                .is_some_and(|field| {
                    after_operator(field.syntax(), byte, &[K::Dot]) && is_state_receiver(&field)
                });
            if is_postfix_state_receiver || after_state_receiver_dot(text, replace.start) {
                return Some((
                    replace,
                    PSEUDO_STATES
                        .iter()
                        .map(|(name, doc)| {
                            let mut item = Candidate::new(*name, Item::ENUM_MEMBER, *doc);
                            item.documentation = Some((*doc).to_owned());
                            item
                        })
                        .collect(),
                ));
            }
            if text
                .get(replace.start..byte)
                .is_some_and(|prefix| prefix.starts_with("scope::"))
            {
                return Some((replace, self.state_scope_candidates(&root, byte)));
            }
            if let Some(dot_span) = unary_dot_span(text, replace, byte) {
                return Some((dot_span, sentinel_candidates(PSEUDO_STATES, "Pseudo-state")));
            }
        }
        if let Some(site) = ctx(K::Actual).or_else(|| ctx(K::Property))
            && let Some(key) = ast::child::<ast::SurfaceKey>(site).and_then(|k| k.identifier())
            && after_property_colon(site, byte)
            && let Some(dot_span) = unary_dot_span(text, replace, byte)
        {
            let prop = key.text();
            if RADIUS_PROPS.contains(&prop) {
                return Some((
                    dot_span,
                    sentinel_candidates(RADIUS_SENTINELS, "Paint-domain radius sentinel"),
                ));
            }
            if COLOR_PROPS.contains(&prop) {
                return Some((
                    dot_span,
                    sentinel_candidates(COLOR_SENTINELS, "Color sentinel"),
                ));
            }
        }
        if let Some(list) = ctx(K::ImportList) {
            let choices = list
                .parent()
                .and_then(|import| {
                    tokens(import).find(|token| matches!(token.kind(), K::String | K::Raw))
                })
                .into_iter()
                .flat_map(|path| self.index.import_candidates(self.uri, bytes(path.range())))
                .filter_map(|item| {
                    Candidate::symbol(item.spelling, item.declaration, self.index, self.linked)
                })
                .collect();
            return Some((replace, choices));
        }
        if let Some(emit) = ctx(K::EmitOp)
            && let Some(call) = Emission::read(emit)
            && let Some(choices) = self.action_completions(emit, &call, byte, replace)
        {
            return Some((replace, choices));
        }
        if ctx(K::TypeExpr).is_some() {
            let mut choices = self.choices(byte, SymbolKind::is_type);
            choices.push(Candidate::new(
                "KeyedTable",
                Item::CLASS,
                "KeyedTable<K, V>",
            ));
            return Some((replace, choices));
        }
        if let Some(target) = ctx(K::ModOverride)
            && after_word_before_body(target, byte, "override")
        {
            return Some((
                replace,
                self.choices(byte, |kind| kind == SymbolKind::Template),
            ));
        }
        if let Some(theme) = ctx(K::Theme) {
            let candidates = if after_word_before_body(theme, byte, "extends") {
                Some(self.choices(byte, |kind| kind == SymbolKind::Theme))
            } else if after_word_before_body(theme, byte, "for") {
                Some(self.choices(byte, |kind| kind == SymbolKind::TokenSchema))
            } else {
                None
            };
            if let Some(candidates) = candidates {
                return Some((replace, candidates));
            }
        }
        if let Some(site) = ctx(K::Provide).or_else(|| ctx(K::Consume)) {
            let in_context_name = !tokens(site).any(|token| {
                token.range().end as usize <= replace.start
                    && (token.text() == "as"
                        || matches!(token.kind(), K::Colon | K::Bind | K::BindForward))
            });
            if in_context_name {
                return Some((
                    replace,
                    self.choices(byte, |kind| kind == SymbolKind::Context),
                ));
            }
        }
        if let Some(track) = ctx(K::Track).and_then(|node| ast::Track::cast(node.clone()))
            && track
                .frames()
                .is_some_and(|name| contains(name.syntax(), byte))
        {
            return Some((
                replace,
                self.choices(byte, |kind| kind == SymbolKind::Keyframes),
            ));
        }
        if let Some(arg) = ctx(K::Arg).and_then(|node| ast::Arg::cast(node.clone()))
            && let Some(directive) = arg
                .syntax()
                .parent()
                .and_then(SyntaxNode::parent)
                .and_then(|node| ast::DirectiveAttachment::cast(node.clone()))
            && let Some(key) = arg.key().and_then(|key| key.identifier())
            && after_operator(arg.syntax(), byte, &[K::Colon])
        {
            let kind = match (directive.builtin(), key.text()) {
                (Some(BuiltinDirective::Animation), "frames") => Some(SymbolKind::Keyframes),
                (Some(BuiltinDirective::Theme), "apply") if theme_value_position(&root, byte) => {
                    let choices = self.choices(byte, |kind| {
                        if ctx(K::ListSpread).is_some() {
                            kind == SymbolKind::Constant
                        } else {
                            matches!(kind, SymbolKind::Theme | SymbolKind::TokenSchema)
                        }
                    });
                    return Some((replace, choices));
                }
                _ => None,
            };
            if let Some(kind) = kind {
                return Some((replace, self.choices(byte, |symbol| symbol == kind)));
            }
        }
        if let Some((span, items, suffix)) =
            self.document
                .directive_completions(byte, self.catalog, self.scope)
        {
            let mut items: Vec<_> = items
                .into_iter()
                .map(|item| Candidate {
                    suffix,
                    ..Candidate::new(item.label(), completion_kind(item.kind()), item.detail())
                })
                .collect();
            if text[span.start..byte].starts_with('@') {
                if ctx(K::Node).is_some()
                    && !ancestors(&root)
                        .any(|n| matches!(n.kind(), K::SkinBody | K::SkinLeafBody | K::ModBody))
                {
                    let mut wire =
                        Candidate::new("@wire", Item::KEYWORD, "@wire(headless::Controller::Role)");
                    wire.documentation = Some(
                        "Attach a built-in headless controller structural role to this node."
                            .to_owned(),
                    );
                    let mut item_group =
                        Candidate::new("@item_group", Item::KEYWORD, "@item_group");
                    item_group.documentation = Some(
                        "Maintain `.first_item` and `.last_item` boundary states across visible children."
                            .to_owned(),
                    );
                    items.push(wire);
                    items.push(item_group);
                    items.push(Candidate::new(
                        "@state_scope",
                        Item::KEYWORD,
                        "@state_scope(name)",
                    ));
                }
                items.extend(self.general_completions(byte, span));
            } else if let Some(attachment) = ctx(K::DirectiveAttachment)
                .and_then(|node| ast::DirectiveAttachment::cast(node.clone()))
                && attachment.builtin() == Some(BuiltinDirective::Theme)
                && !attachment.payload().is_some_and(|p| {
                    p.arguments().any(|arg| {
                        arg.key()
                            .and_then(|k| k.identifier())
                            .is_some_and(|id| id.text() == "patch" && bytes(id.range()) != span)
                    })
                })
                && !items.iter().any(|item| item.label == "patch")
            {
                let mut patch = Candidate::new("patch", Item::PROPERTY, "patch: ThemePatch");
                patch.suffix = suffix;
                patch.documentation = Some(
                    "Pure-static inline token overrides baked at link time into deduplicated ThemeContextId tables."
                        .to_owned(),
                );
                items.push(patch);
            }
            return Some((span, items));
        }
        if ctx(K::ThemePatch).is_none()
            && let Some((span, fields)) = self
                .document
                .scroll_query_completions(byte)
                .or_else(|| self.document.container_query_completions(byte))
        {
            let items = fields
                .into_iter()
                .map(|field| {
                    let mut item = Candidate::new(
                        format!("{}.{}", field.root().prefix(), field.name()),
                        Item::FIELD,
                        field.type_name(),
                    );
                    item.documentation = Some(field.description().to_owned());
                    item
                })
                .collect();
            return Some((span, items));
        }
        if let Some(query) = ctx(K::Query) {
            let start = ast::token(query, K::Dollar)?.range().end as usize;
            let end = token_path_end(query, text, start, spelling(query).1.end.max(byte));
            if start <= byte {
                let candidates = if ctx(K::ThemePatch).is_some() {
                    self.static_user_tokens(byte)
                } else {
                    self.query_tokens(byte)
                };
                return Some((ByteSpan { start, end }, candidates));
            }
        }
        if let Some(export_slot) = ctx(K::ExportSlot).or_else(|| ctx(K::ExportSlotGroup))
            && let Some(owner) = self.owner(export_slot)
            && (export_slot.kind() == K::ExportSlotGroup
                || after_operator(export_slot, byte, &[K::Eq])
                || after_word_before_body(export_slot, byte, "slot"))
        {
            return Some((replace, self.members(&owner, byte, K::Slot)));
        }
        if let Some((kind, owner)) = grouped_forwarding_at(&root, byte) {
            let member = if kind == SymbolKind::Event {
                K::Event
            } else {
                K::PartSpec
            };
            return Some((replace, self.members(&owner, byte, member)));
        }
        if let Some(part) = [K::ModPart, K::OverridePart, K::PartSpec, K::ExportPart]
            .into_iter()
            .find_map(ctx)
            && part_reference_position(part, byte)
        {
            return Some((
                replace,
                self.part_owner(part)
                    .map_or_else(Vec::new, |owner| self.members(&owner, byte, K::PartSpec)),
            ));
        }
        if let Some(on) = ctx(K::On)
            && after_head(on, byte, "on")
        {
            return Some((replace, self.events(on, byte)));
        }
        if let Some(slot) = ctx(K::FillSlot) {
            if after_head(slot, byte, "fill")
                && child(slot, K::SlotDelegation)
                    .is_none_or(|delegation| byte <= delegation.range().start as usize)
            {
                let choices = self
                    .owner(slot)
                    .map_or_else(Vec::new, |owner| self.members(&owner, byte, K::Slot));
                return Some((replace, choices));
            }
            if let Some(delegation) = ctx(K::SlotDelegation)
                && after_operator(delegation, byte, &[K::Arrow])
            {
                if !tokens(delegation)
                    .any(|token| token.text() == "slot" && token.range().end as usize <= byte)
                {
                    return Some((
                        replace,
                        vec![Candidate::new("slot", Item::KEYWORD, "Delegate the fill")],
                    ));
                }
                if after_word_before_body(delegation, byte, "slot")
                    && child(delegation, K::Body)
                        .is_none_or(|body| byte < body.range().start as usize)
                {
                    let choices = declaration_name(slot)
                        .map(|(name, _)| {
                            Candidate::new(name, Item::REFERENCE, "Inherit the inner slot name")
                        })
                        .into_iter()
                        .collect();
                    return Some((replace, choices));
                }
            }
            if let Some(choices) = self.fill_arguments(slot, byte, replace) {
                return Some((replace, choices));
            }
        }
        if replace.start == byte
            && replace.end == byte
            && let Some(slot) = unclosed_fill_before(self.document, byte)
            && let Some(choices) = self.fill_arguments(&slot, byte, replace)
        {
            return Some((replace, choices));
        }
        if let Some(policy) = ctx(K::Policy)
            && after_head(policy, byte, "using")
        {
            let choices = ["change", "blur", "enter"]
                .into_iter()
                .map(|choice| {
                    let label = if text[..replace.start].ends_with('.') {
                        choice.to_owned()
                    } else {
                        format!(".{choice}")
                    };
                    Candidate::new(label, Item::ENUM_MEMBER, "Binding commit policy")
                })
                .collect();
            return Some((replace, choices));
        }
        if let Some(place) = ctx(K::Writable).and_then(|node| ast::Writable::cast(node.clone()))
            && place
                .root()
                .is_some_and(|name| contains(name.syntax(), byte))
        {
            return Some((replace, self.writable_choices(byte)));
        }
        if let Some(actual) = ctx(K::Actual).and_then(|node| ast::Actual::cast(node.clone()))
            && let Some(binding) = actual.binding()
            && binding.mode() == Some(BindingMode::Read)
            && actual
                .key()
                .and_then(|key| key.identifier())
                .is_some_and(|key| key.text() == "skin")
            && after_operator(binding.syntax(), byte, &[K::Colon])
        {
            let operand = ancestors(&root).find(|node| Expr::cast((*node).clone()).is_some());
            if let Some(call) = ctx(K::CallExpr)
                && fret_tooling::semantic::skin_expression(call)
                && let Some(choices) = self.skin_arguments(call, byte, replace)
            {
                return Some((replace, choices));
            }
            if operand.is_none_or(fret_tooling::semantic::skin_expression) {
                return Some((replace, self.choices(byte, |kind| kind == SymbolKind::Skin)));
            }
            // A condition or argument is an ordinary value expression.
            if ctx(K::Arg).is_none() && ctx(K::TernaryExpr).is_some() {
                return Some((replace, self.general_completions(byte, replace)));
            }
        }
        if let Some(spread) = ctx(K::SkinSpread) {
            if let Some(choices) = self.skin_arguments(spread, byte, replace) {
                return Some((replace, choices));
            }
            if let Some(name) = ast::child::<ast::Name>(spread)
                && contains(name.syntax(), byte)
            {
                return Some((replace, self.choices(byte, |kind| kind == SymbolKind::Skin)));
            }
        }
        if let Some(record) = ctx(K::RecordExpr)
            && !record
                .children()
                .filter(|node| node.kind() == K::RecordField && contains(node, byte))
                .any(|field| {
                    tokens(&field)
                        .any(|token| token.kind() == K::Colon && token.range().end as usize <= byte)
                })
        {
            let exists = |label: &str| {
                ast::children::<ast::RecordField>(record).any(|item| {
                    !contains(item.syntax(), byte)
                        && item
                            .key()
                            .and_then(|key| key.identifier())
                            .is_some_and(|token| token.text() == label)
                })
            };
            let suffix =
                if ctx(K::RecordField).is_some_and(|field| ast::token(field, K::Colon).is_some()) {
                    ""
                } else {
                    ": "
                };
            if let Some((key, fields)) = self.property_record_fields(record, byte) {
                let choices = fields
                    .into_iter()
                    .filter(|field| !exists(field))
                    .map(|field| {
                        let mut choice = Candidate::new(field, Item::FIELD, key.clone());
                        choice.suffix = suffix;
                        choice
                    })
                    .collect();
                return Some((replace, choices));
            }
            if let Some(declaration) = self.record_type(record, byte) {
                let choices = declaration
                    .node
                    .children()
                    .filter(|node| node.kind() == K::Field)
                    .filter_map(|field| {
                        let (label, _) = declaration_name(&field)?;
                        if exists(&label) {
                            return None;
                        }
                        let mut choice = Candidate::new(
                            label,
                            Item::FIELD,
                            self.detail(declaration.document, &field),
                        )
                        .with_metadata(&field);
                        choice.suffix = suffix;
                        Some(choice)
                    })
                    .collect();
                return Some((replace, choices));
            }
        }
        if let Some(actuals) = ctx(K::Actuals).and_then(|node| ast::Actuals::cast(node.clone()))
            && let Some(has_binding) = actual_key_position(&actuals, replace, byte)
            && let Some(owner) = self.owner(actuals.syntax())
        {
            let existing = actuals
                .arguments()
                .filter_map(|actual| actual.key()?.identifier())
                .collect::<Vec<_>>();
            let choices = if let Some(declaration) = self.find(byte, &[K::Component], &owner) {
                let mut choices = component_members(declaration.node.clone(), K::Param);
                let mut names: BTreeSet<_> =
                    choices.iter().map(|choice| choice.label.clone()).collect();
                for (tag, root) in self.forwarded_roots(&declaration) {
                    for property in descriptor_properties(tag) {
                        let key = source_property_key(property.key());
                        if !inapplicable(tag, &key)
                            && forwarded_property(tag, &key, &root)
                            && names.insert(key.clone())
                        {
                            let mut choice = intrinsic_candidate(&tag.key, &key, property.kind());
                            choice.suffix = ": ";
                            choices.push(choice);
                        }
                    }
                }
                choices
            } else {
                let tag = self.tag(&owner)?;
                let mut names = BTreeSet::new();
                descriptor_properties(tag)
                    .filter_map(|property| {
                        let key = source_property_key(property.key());
                        if inapplicable(tag, &key) || !names.insert(key.clone()) {
                            return None;
                        }
                        let mut choice = intrinsic_candidate(&tag.key, &key, property.kind());
                        choice.suffix = ": ";
                        if let Some(extra) = builtin_property_docs(tag, property.key()) {
                            let docs = choice.documentation.get_or_insert_with(String::new);
                            if !docs.is_empty() {
                                docs.push_str(
                                    "

",
                                );
                            }
                            docs.push_str(extra);
                        }
                        Some(choice)
                    })
                    .collect()
            };
            let candidates = choices
                .into_iter()
                .filter(|item| {
                    !existing
                        .iter()
                        .any(|token| token.text() == item.label && bytes(token.range()) != replace)
                })
                .map(|mut item| {
                    if has_binding {
                        item.suffix = "";
                    }
                    item
                })
                .collect::<Vec<_>>();
            return Some((replace, candidates));
        }
        let qualifier = text[replace.start..byte]
            .rsplit_once("::")
            .map(|(qualifier, _)| qualifier);
        let expected = qualifier.map(str::to_owned).or_else(|| {
            let value = ctx(K::DotEnum).or_else(|| ctx(K::NameExpr))?;
            let ty = ast::child::<ast::TypeExpr>(value.parent()?)?;
            Some(path(&ty.name()?))
        });
        if let Some(expected) = expected
            && let Some(declaration) = self.find(byte, &[K::Enum], &expected)
            && let Some(enumeration) = ast::Enum::cast(declaration.node.clone())
        {
            let after_dot = text[..replace.start].ends_with('.');
            let candidates = enumeration
                .cases()
                .filter_map(|case| {
                    let (label, _) = declaration_name(case.syntax())?;
                    let detail = self
                        .nominal_member(&declaration, &label)
                        .map_or_else(|| signature(case.syntax()), |ty| format!("{label}({ty})"));
                    let label = if let Some(qualifier) = qualifier {
                        format!("{qualifier}::{label}")
                    } else if after_dot {
                        label
                    } else {
                        format!(".{label}")
                    };
                    let mut choice = Candidate::new(label, Item::ENUM_MEMBER, detail)
                        .with_metadata(case.syntax());
                    if case.payload().is_some() && !text[replace.end..].starts_with('(') {
                        choice.suffix = "()";
                    }
                    Some(choice)
                })
                .collect();
            return Some((replace, candidates));
        }
        if ctx(K::NameExpr).is_some() || ctx(K::CallExpr).is_some() {
            let component = ctx(K::Skin).is_none() && ctx(K::ModOverride).is_none();
            let mut choices =
                self.choices(byte, |kind| kind.is_value() || kind == SymbolKind::Function);
            let bare_name = ctx(K::Name).is_some_and(|name| {
                name.parent()
                    .is_some_and(|p| matches!(p.kind(), K::NameExpr | K::CallExpr))
                    && !spelling(name).0.contains("::")
                    && !text[..replace.start].ends_with('.')
            });
            let empty_argument = replace.start == byte
                && replace.end == byte
                && ctx(K::CallExpr).is_some_and(|call| argument_gap(call, replace, byte));
            if bare_name || empty_argument {
                for (label, signature) in prelude_functions(&text[replace.start..byte]) {
                    if !component
                        && matches!(
                            label,
                            "t" | "is_provided" | "input_prompt" | "rich" | "span"
                        )
                    {
                        continue;
                    }
                    if !choices.iter().any(|item| item.label == label) {
                        choices.push(Candidate::new(label, Item::FUNCTION, signature));
                    }
                }
            }
            return Some((
                replace,
                choices
                    .into_iter()
                    .chain(
                        AuthoringSchema::LOOKUP_INTRINSICS
                            .iter()
                            .filter(|(name, _, _)| component || *name == "lookup")
                            .map(|&(name, signature, _)| {
                                Candidate::new(name, Item::FUNCTION, format!("{name}{signature}"))
                            }),
                    )
                    .collect(),
            ));
        }
        None
    }

    fn static_user_tokens(&self, byte: usize) -> Vec<Candidate> {
        let schemas = self.symbols(byte, |kind| {
            matches!(kind, SymbolKind::TokenSchema | SymbolKind::TokenAlias)
        });
        let mut result = Vec::new();
        for (root, site) in &schemas {
            let scope = site.symbol().declaration().bytes;
            if let Some(schema) = Candidate::symbol(root.clone(), *site, self.index, self.linked) {
                result.push(schema);
            }
            let namespace = root
                .rsplit_once("::")
                .map(|(namespace, _)| namespace)
                .filter(|namespace| {
                    schemas
                        .iter()
                        .filter(|(name, site)| {
                            site.symbol().kind() == SymbolKind::TokenSchema
                                && name
                                    .rsplit_once("::")
                                    .is_some_and(|(owner, _)| owner == *namespace)
                        })
                        .count()
                        == 1
                });
            for (id, token) in site.index().symbols().iter().enumerate() {
                if token.kind() != SymbolKind::Token || token.scope() != scope {
                    continue;
                }
                let Some(field) = SymbolSite::new(site.index(), id) else {
                    continue;
                };
                let separator = if token.name().starts_with('[') {
                    ""
                } else {
                    "."
                };
                for root in std::iter::once(root.as_str()).chain(namespace) {
                    let label = format!("{root}{separator}{}", token.name());
                    if let Some(choice) = Candidate::symbol(label, field, self.index, self.linked) {
                        result.push(choice);
                    }
                }
            }
        }
        result
    }

    fn query_tokens(&self, byte: usize) -> Vec<Candidate> {
        let mut result: Vec<_> = AuthoringSchema::QUERY_FIELDS
            .iter()
            .filter(|field| field.root().token_binding().is_some())
            .map(|field| {
                let label = format!(
                    "{}.{}",
                    field.root().prefix().trim_start_matches('$'),
                    field.name()
                );
                let mut item = Candidate::new(label, Item::FIELD, field.type_name());
                item.documentation = Some(field.description().to_owned());
                item
            })
            .collect();
        result.extend(self.static_user_tokens(byte));
        result
    }

    fn fill_arguments(
        &self,
        slot: &SyntaxNode,
        byte: usize,
        replace: ByteSpan,
    ) -> Option<Vec<Candidate>> {
        let mut arguments = argument_span(slot)?;
        if ast::token(slot, K::RParen).is_none() {
            arguments.end = arguments.end.max(byte);
        }
        if replace.start < arguments.start || replace.end > arguments.end {
            return None;
        }
        let fill = ast::FillSlot::cast(slot.clone())?;
        let arguments = || {
            fill.arguments().filter(|arg| {
                let node = arg.syntax();
                node.range().start < node.range().end
                    && node
                        .descendants()
                        .any(|node| tokens(&node).next().is_some())
            })
        };
        let editing = arguments().find(|arg| contains(arg.syntax(), byte));
        let has_colon = if let Some(arg) = &editing {
            if after_operator(arg.syntax(), byte, &[K::Colon]) {
                return Some(Vec::new());
            }
            let key = arg.key().and_then(|key| key.identifier());
            let token = key.clone().or_else(|| arg.binder()?.identifier())?;
            if bytes(token.range()) != replace {
                return None;
            }
            key.is_some()
        } else {
            if !argument_gap(slot, replace, byte) {
                return None;
            }
            false
        };
        let mut used = std::collections::BTreeSet::new();
        for arg in arguments().filter(|arg| !contains(arg.syntax(), byte)) {
            // A positional fill cannot mix in named binders.
            used.insert(arg.key()?.identifier()?.text().to_owned());
        }
        let mut candidates = Vec::new();
        let slot_name = fill.name().and_then(|key| key.identifier());
        if let Some(declaration) = self
            .owner(slot)
            .and_then(|owner| self.find(byte, &[K::Component], &owner))
        {
            let arguments = declaration
                .document
                .slot_sources(
                    &declaration.node,
                    slot_name.as_ref().map(|key| key.text()),
                    &|from, path| self.index.imported_document(from, path),
                )
                .into_iter()
                .filter_map(|(_, slot)| ast::child::<ast::SlotArgs>(&slot));
            for args in arguments {
                candidates.extend(args.arguments().filter_map(|arg| {
                    let label = path(&arg.parameter()?);
                    if !used.insert(label.clone()) {
                        return None;
                    }
                    let mut item = Candidate::new(label, Item::FIELD, "Slot payload field");
                    item.suffix = if has_colon { "" } else { ": " };
                    Some(item)
                }));
            }
        }
        Some(candidates)
    }

    fn skin_arguments(
        &self,
        call: &SyntaxNode,
        byte: usize,
        replace: ByteSpan,
    ) -> Option<Vec<Candidate>> {
        let has_colon = argument_key_position(call, replace, byte)?;
        let owner = name(call)?;
        let declaration = self.find(byte, &[K::Skin], &owner)?;
        let skin = ast::Skin::cast(declaration.node)?;
        let supplied = ast::children::<ast::Arg>(call)
            .filter_map(|arg| arg.key()?.identifier())
            .collect::<Vec<_>>();
        Some(
            skin.parameters()
                .filter_map(|param| {
                    let (label, _) = declaration_name(param.syntax())?;
                    if supplied
                        .iter()
                        .any(|key| key.text() == label && bytes(key.range()) != replace)
                    {
                        return None;
                    }
                    let mut choice = Candidate::new(label, Item::FIELD, signature(param.syntax()))
                        .with_metadata(param.syntax());
                    choice.suffix = if has_colon { "" } else { ": " };
                    Some(choice)
                })
                .collect(),
        )
    }

    fn writable_choices(&self, byte: usize) -> Vec<Candidate> {
        self.symbols(byte, |kind| {
            matches!(
                kind,
                SymbolKind::State | SymbolKind::Param | SymbolKind::Extern | SymbolKind::Local
            )
        })
        .into_iter()
        .filter_map(|(label, site)| {
            let decl = site.syntax()?;
            let writable = match site.symbol().kind() {
                SymbolKind::State => true,
                SymbolKind::Param => ast::Param::cast(decl).is_some_and(|param| {
                    param.mode() == ParamMode::Inout
                        && param.inout_kind() != Some(ast::InoutKind::Relay)
                }),
                SymbolKind::Extern => {
                    ast::Extern::cast(decl).is_some_and(|value| !value.is_readonly())
                }
                SymbolKind::Local => {
                    ast::Consume::cast(decl).is_some_and(|consume| consume.is_inout())
                }
                _ => false,
            };
            if !writable {
                return None;
            }
            Candidate::symbol(label, site, self.index, self.linked)
        })
        .collect()
    }

    fn action_completions(
        &self,
        emit: &SyntaxNode,
        call: &Emission<'_>,
        byte: usize,
        replace: ByteSpan,
    ) -> Option<Vec<Candidate>> {
        let prefix = &self.document.source()[replace.start..byte];
        if after_head(emit, byte, "emit") {
            if prefix.starts_with("self::") {
                let component = ancestors(emit).find(|node| node.kind() == K::Component)?;
                let mut events = self.members(&name(component)?, byte, K::Event);
                for event in &mut events {
                    event.label.insert_str(0, "self::");
                }
                return Some(events);
            }
            return Some(
                self.symbols(byte, |kind| kind == SymbolKind::Action)
                    .into_iter()
                    .filter(|(label, _)| label.starts_with(prefix))
                    .filter_map(|(label, site)| {
                        Candidate::symbol(label, site, self.index, self.linked)
                    })
                    .collect(),
            );
        }
        let has_colon = call.argument_key_position(replace, byte)?;
        let site = call.target_at(self.index, self.document)?;
        let declaration = site.syntax()?;
        let action = Signature::read(site.index(), &declaration)?;
        match &action.payload {
            Payload::Absent => Some(Vec::new()),
            Payload::Value(ty)
                if "null".starts_with(prefix)
                    && action.value_permits_null(self.index, self.linked, ty) =>
            {
                let mut candidates =
                    self.choices(byte, |kind| kind.is_value() || kind == SymbolKind::Function);
                let mut null = Candidate::new(
                    "null",
                    Item::VALUE,
                    format!("Explicit null · {}", spelling(ty.syntax()).0),
                );
                null.documentation = Some(action.wire_documentation(self.index, self.linked));
                candidates.push(null);
                Some(candidates)
            }
            Payload::Value(_) => None,
            Payload::Fields(fields) => {
                let supplied = call
                    .supplied_keys()
                    .filter(|key| bytes(key.range()) != replace)
                    .collect::<Vec<_>>();
                Some(
                    fields
                        .iter()
                        .filter(|field| {
                            field.name.starts_with(prefix)
                                && !supplied.iter().any(|key| key.text() == field.name)
                        })
                        .map(|field| {
                            let mut item = Candidate::new(
                                &field.name,
                                Item::FIELD,
                                spelling(field.ty.syntax()).0,
                            );
                            item.suffix = if has_colon { "" } else { ": " };
                            item.documentation =
                                Some(action.field_documentation(self.index, self.linked, field));
                            item
                        })
                        .collect(),
                )
            }
        }
    }

    fn property_record_fields(
        &self,
        record: &SyntaxNode,
        byte: usize,
    ) -> Option<(String, BTreeSet<&'static str>)> {
        let parent = record.parent()?;
        let layer = parent.kind() == K::ListExpr;
        let value = if layer { parent.parent()? } else { parent };
        let site = match value.kind() {
            K::Binding => value.parent()?,
            K::Property => value,
            _ => return None,
        };
        let key = ast::child::<ast::SurfaceKey>(site)?.identifier()?;
        let key = key.text();
        if layer && key != "box_shadow" {
            return None;
        }
        let mut fields = BTreeSet::new();
        let native = if site.kind() == K::Actual {
            let owner = self.owner(site)?;
            if let Some(declaration) = self.find(byte, &[K::Component], &owner) {
                if component_members(declaration.node.clone(), K::Param)
                    .iter()
                    .any(|param| param.label == key)
                {
                    return None;
                }
                let mut forwarded = false;
                for (tag, root) in self.forwarded_roots(&declaration) {
                    if !inapplicable(tag, key) {
                        fields.extend(root.target.allowed_record_fields(key));
                        forwarded |= root.target.allows_property(key);
                    }
                }
                forwarded
            } else {
                !inapplicable(self.tag(&owner)?, key)
            }
        } else {
            true
        };
        if native && matches!(key, "box_shadow" | "text_shadow") {
            fields.extend(["blur", "color", "offset_x", "offset_y"]);
            if key == "box_shadow" {
                fields.extend(["inset", "spread"]);
            }
        }
        (!fields.is_empty()).then(|| (key.to_owned(), fields))
    }

    fn record_type(&self, record: &SyntaxNode, byte: usize) -> Option<Declaration<'_>> {
        let parent = record.parent()?;
        if let Some(ty) = ast::child::<ast::TypeExpr>(parent) {
            return self.record_declaration(self.document, &ty);
        }
        let argument = ast::Arg::cast(parent.clone())?;
        let call = parent.parent()?;
        if let Some(emission) = Emission::read(call) {
            let site = emission.target_at(self.index, self.document)?;
            let declaration = site.syntax()?;
            let action = Signature::read(site.index(), &declaration)?;
            let ty = match &action.payload {
                Payload::Value(ty) => ty,
                Payload::Fields(fields) => {
                    let key = argument.key()?.identifier()?;
                    &fields.iter().find(|field| field.name == key.text())?.ty
                }
                Payload::Absent => return None,
            };
            return self.record_declaration(site.index(), ty);
        }
        let constructor = name(call)?;
        let (owner, case) = constructor.rsplit_once("::")?;
        let enumeration = self.find(byte, &[K::Enum], owner)?;
        let decl = ast::Enum::cast(enumeration.node)?;
        let member = decl
            .cases()
            .find(|member| member.name().is_some_and(|name| path(&name) == case))?;
        let payload = member.payload()?;
        let ty = if let Some(key) = argument.key().and_then(|key| key.identifier()) {
            payload
                .fields()
                .find(|field| {
                    field
                        .key()
                        .and_then(|name| name.identifier())
                        .is_some_and(|name| name.text() == key.text())
                })?
                .type_expr()?
        } else {
            payload.positional()?
        };
        self.record_declaration(enumeration.document, &ty)
    }

    fn record_declaration<'a>(
        &'a self,
        document: &'a DocumentIndex,
        ty: &ast::TypeExpr,
    ) -> Option<Declaration<'a>> {
        let (document, ty, _) = crate::actions::underlying_type(self.index, document, ty.clone());
        let reference = reference(
            document,
            &ty.name()?,
            fret_tooling::semantic::ReferenceKind::Type,
        )?;
        let (site, _) = self.index.resolve_reference(document, reference)?;
        (site.symbol().kind() == SymbolKind::Record).then_some(Declaration {
            document: site.index(),
            node: site.syntax()?,
        })
    }

    pub(crate) fn hover(&self, byte: usize) -> Option<(ByteSpan, String)> {
        let node = context(self.document, byte);
        for site in ancestors(&node) {
            if let Some(controller) =
                ast::WrapsClause::cast(site.clone()).and_then(|wraps| wraps.controller())
                && let span = spelling(controller.syntax()).1
                && hits(span, byte)
                && let name = path(&controller)
                && let Some((tag, role)) = self.resolve_headless(&name)
            {
                let detail = if let Some((role_name, part)) = role {
                    format!(
                        "Controller role `{name}`\n\nWire role `{role_name}` (runtime part key `{}`, placement `{:?}`, min {}, max {:?})\n\n{}",
                        part.id(),
                        part.placement(),
                        part.min(),
                        part.max(),
                        descriptor_detail(tag, site),
                    )
                } else {
                    format!("Controller `{name}`\n\n{}", descriptor_detail(tag, site))
                };
                return Some((span, detail));
            }
            if let Some(attachment) = ast::DirectiveAttachment::cast(site.clone())
                && let Some(builtin) = attachment.builtin()
            {
                if let Some(wire_name) = attachment.wire_path()
                    && let span = spelling(wire_name.syntax()).1
                    && hits(span, byte)
                    && let full = path(&wire_name)
                    && let Some((tag, Some((role_name, part)))) = self.resolve_headless(&full)
                {
                    return Some((
                        span,
                        format!(
                            "Wire endpoint `{full}`\n\nBinds this node to `{}` role `{role_name}` (runtime part key `{}`, placement `{:?}`, min {}, max {:?}).\n\n{}",
                            controller_nominal_name(tag),
                            part.id(),
                            part.placement(),
                            part.min(),
                            part.max(),
                            descriptor_detail(tag, site),
                        ),
                    ));
                }
                if let Some(at) = ast::token(site, K::At)
                    && let Some(key) = attachment.key()
                {
                    let head_span = ByteSpan {
                        start: at.range().start as usize,
                        end: spelling(key.syntax()).1.end,
                    };
                    if hits(head_span, byte) {
                        match builtin {
                            BuiltinDirective::Wire => {
                                return Some((
                                    head_span,
                                    "`@wire(headless::Controller::Role)`\n\nBinds this node to a canonical built-in headless controller role (ADR-0029), decoupled from visual `as export part` skinning.".to_owned(),
                                ));
                            }
                            BuiltinDirective::ItemGroup => {
                                return Some((
                                    head_span,
                                    "`@item_group`\n\nMaintains `.first_item` and `.last_item` boundary pseudo-states across visible children with zero implicit margin or z-index mutations (ADR-0029).".to_owned(),
                                ));
                            }
                            _ => {}
                        }
                    }
                }
                if builtin == BuiltinDirective::Theme
                    && let Some(payload) = attachment.payload()
                {
                    for arg in payload.arguments() {
                        if let Some(key) = arg.key().and_then(|k| k.identifier())
                            && key.text() == "patch"
                            && hits(bytes(key.range()), byte)
                        {
                            return Some((
                                bytes(key.range()),
                                "`@theme(patch: { ... })`\n\nPure-static inline token overrides (`ConstExpr` and static user `$Token` values only) baked at link time into deduplicated `ThemeContextId` tables (ADR-0029).".to_owned(),
                            ));
                        }
                    }
                }
            }
            if let Some(dot) = ast::DotEnum::cast(site.clone())
                && let span = spelling(dot.syntax()).1
                && hits(span, byte)
                && let Some(member) = dot.member()
                && let Some(doc) = adr0029_sentinel_hover(member.text())
            {
                return Some((span, doc));
            }
            if let Some(scope_decl) = ast::StateScope::cast(site.clone())
                && let Some(scope_name) = scope_decl.name()
                && let span = spelling(site).1
                && hits(span, byte)
            {
                let label = path(&scope_name);
                return Some((
                    span,
                    format!(
                        "`@state_scope({label})`\n\nPublishes this node's pseudo-states to non-portal descendants as `scope::{label}.<state>` (ADR-0029)."
                    ),
                ));
            }
            if site.kind() == K::Name
                && let Some(parent) = site.parent()
                && matches!(parent.kind(), K::TypeArgs | K::RootCapability)
                && let (text, span) = spelling(site)
                && hits(span, byte)
                && let Some((_, doc)) = CAPABILITY_CHOICES.iter().find(|(name, _)| *name == text)
            {
                return Some((span, format!("Capability `{text}`\n\n{doc}")));
            }
            if site.kind() == K::EmitOp
                && let Some(call) = Emission::read(site)
                && let span = spelling(call.target.syntax()).1
                && hits(span, byte)
                && let Some(target) = call.target_at(self.index, self.document)
                && let Some(declaration) = target.syntax()
            {
                return Some((span, self.detail(target.index(), &declaration)));
            }
            if let Some(field) = ast::RecordField::cast(site.clone())
                && let Some(key) = field.key().and_then(|key| key.identifier())
            {
                let span = bytes(key.range());
                if hits(span, byte)
                    && let Some(record) = site.parent().filter(|node| node.kind() == K::RecordExpr)
                    && let Some(declaration) = self.record_type(record, byte)
                    && let Some(field) = declaration
                        .node
                        .children()
                        .filter(|node| node.kind() == K::Field)
                        .find(|field| {
                            declaration_name(field).is_some_and(|(name, _)| name == key.text())
                        })
                {
                    return Some((span, self.detail(declaration.document, &field)));
                }
            }
            if let Some(key) = field_key(site)
                && let span = bytes(key.range())
                && hits(span, byte)
                && let Some(emit) = site.parent().filter(|node| node.kind() == K::EmitOp)
                && let Some(call) = Emission::read(emit)
                && let Some(target) = call.target_at(self.index, self.document)
                && let Some(declaration) = target.syntax()
                && let Some(action) = Signature::read(target.index(), &declaration)
                && let Payload::Fields(fields) = &action.payload
                && let Some(field) = fields.iter().find(|field| field.name == key.text())
            {
                let detail = format!(
                    "`{}: {}`\n\n{}",
                    field.name,
                    spelling(field.ty.syntax()).0,
                    action.wire_documentation(self.index, self.linked),
                );
                return Some((span, detail));
            }
            if site.kind() == K::Name
                && site.parent().is_some_and(|p| p.kind() == K::CallExpr)
                && let (name, span) = spelling(site)
                && hits(span, byte)
                && let Some((_, signature)) =
                    prelude_functions(name).find(|(label, _)| *label == name)
                && self.index.symbol_at(self.uri, byte).is_none()
            {
                return Some((span, signature.into_owned()));
            }
            if site.kind() == K::Name
                && let Some(owner) = site.parent().filter(|node| node.kind() == K::Node)
            {
                let (_, span) = spelling(site);
                if hits(span, byte)
                    && let Some(tag) = name(owner).as_deref().and_then(|name| self.tag(name))
                {
                    return Some((span, descriptor_detail(tag, owner)));
                }
            }
            if let Some((owner, member)) = enum_site(site, byte)
                && let Some(declaration) = self.find(byte, &[K::Enum], &owner)
                && let Some(case) = declaration
                    .node
                    .children()
                    .filter(|node| node.kind() == K::EnumCase)
                    .find(|node| {
                        declaration_name(node).is_some_and(|(name, _)| name == member.text())
                    })
            {
                let mut detail = self.detail(declaration.document, &case);
                if let Some(ty) = self.nominal_member(&declaration, member.text()) {
                    let _ = write!(detail, "\nPayload type: {ty}");
                }
                return Some((bytes(member.range()), detail));
            }
            if matches!(site.kind(), K::Property | K::Actual)
                && let Some(owner) = self.owner(site)
            {
                let Some(key) =
                    ast::child::<ast::SurfaceKey>(site).and_then(|key| key.identifier())
                else {
                    continue;
                };
                let range = bytes(key.range());
                if !hits(range, byte) {
                    continue;
                }
                if let Some(tag) = self.tag(&owner)
                    && !inapplicable(tag, key.text())
                    && let Some(property) = canonical_descriptor_property(tag, key.text())
                {
                    let candidate = intrinsic_candidate(&tag.key, key.text(), property.kind());
                    let mut detail = format!(
                        "{}: {}{}\nBindings: {:?}\nEffects: {:?}",
                        key.text(),
                        candidate.detail,
                        if candidate.documentation.is_none() && property.nullable() {
                            "?"
                        } else {
                            ""
                        },
                        property.modes(),
                        property.effects()
                    );
                    if let Some(default) = property.default()
                        && let Ok(value) = serde_json::to_string(default)
                    {
                        let _ = write!(detail, "\nDefault: {value}");
                    }
                    if let Some(port) = tag
                        .ports
                        .iter()
                        .find(|port| port.property() == property.key())
                    {
                        let _ = write!(
                            detail,
                            "\n{:?} port {} (commit: {:?})",
                            port.phase(),
                            port.id(),
                            port.commit()
                        );
                    }
                    if let Some(summary) = candidate.documentation {
                        let _ = write!(detail, "\n\n{summary}");
                    }
                    if let Some(docs) = builtin_property_docs(tag, property.key()) {
                        let _ = write!(detail, "\n\n{docs}");
                    }
                    return Some((range, detail));
                }
            }
        }
        let (_, span) = self.index.site(self.uri, byte)?;
        let location = self.index.symbol_at(self.uri, byte)?;
        let target = self.index.semantic(&location.uri)?;
        let (id, symbol) = target
            .symbols()
            .iter()
            .enumerate()
            .find(|(_, symbol)| symbol.span().bytes == location.span)?;
        let site = SymbolSite::new(target, id)?;
        let node = site.syntax()?;
        Some((
            span,
            if symbol.kind() == SymbolKind::TypeParameter {
                format!("Type parameter `{}`", symbol.name())
            } else {
                self.detail(target, &node)
            },
        ))
    }

    fn type_at(&self, document: &DocumentIndex, node: &SyntaxNode) -> Option<(&TypeGraph, TypeId)> {
        let linked = self.linked?;
        let ty = linked.declaration_type(document.uri(), bytes(node.range()))?;
        Some((linked.module.type_graph(), ty))
    }

    fn detail(&self, document: &DocumentIndex, node: &SyntaxNode) -> String {
        let mut detail = declaration_detail(node);
        if node.kind() == K::ExportOn
            && let Some((_, span)) = declaration_name(node)
            && let Some(site) = document.declaration_at(span.start)
            && let Some(origin) = self.forwarded_event(site)
        {
            let _ = write!(detail, "\n\nForwards {origin}");
        }
        let inner =
            ast::ExportPart::cast(node.clone()).and_then(|part| part.inner_part()?.identifier());
        if let Some(inner) = inner
            && let Some(reference) = document.references().iter().find(|reference| {
                reference.kind == ReferenceKind::PartExport
                    && reference.span.bytes == bytes(inner.range())
            })
            && let Some((site, _)) = self.index.resolve_reference(document, reference)
            && let Some(origin) = site.syntax()
        {
            let _ = write!(detail, "\n\nForwards {}", signature(&origin));
        }
        if let Some(delegation) = ast::SlotDelegation::cast(node.clone())
            && let Some(component) = ancestors(node).find(|node| node.kind() == K::Component)
        {
            let name = delegation.outer_name().and_then(|key| key.identifier());
            let origins: BTreeSet<_> = document
                .slot_sources(
                    component,
                    name.as_ref().map(|key| key.text()),
                    &|from, path| self.index.imported_document(from, path),
                )
                .into_iter()
                .map(|(_, slot)| signature(&slot))
                .collect();
            for origin in origins {
                let _ = write!(detail, "\n\nDelegates to {origin}");
            }
        }
        if let Some((graph, id)) = self.type_at(document, node)
            && let Some(ty) = type_label(graph, id)
        {
            let _ = write!(detail, "\nResolved type: {ty}");
        } else if let Some(ty) = ast::child::<ast::TypeExpr>(node) {
            let _ = write!(detail, "\nDeclared type: {}", ty.syntax().text().trim());
        }
        if let Some(action) = Signature::read(document, node) {
            let _ = write!(
                detail,
                "\n\n{}",
                action.wire_documentation(self.index, self.linked)
            );
        }
        if let Some(deprecation) = deprecation(node) {
            let _ = write!(detail, "\n\n{}", deprecation.markdown());
        }
        if let Some(docs) = documentation(node) {
            let _ = write!(detail, "\n\n{docs}");
        }
        detail
    }

    fn forwarded_event(&self, site: SymbolSite<'_>) -> Option<String> {
        let (origin, event) =
            site.event_source(&|from, path| self.index.imported_document(from, path))?;
        (origin.index().uri() != site.index().uri() || origin.id() != site.id())
            .then(|| signature(event.syntax()))
    }

    fn nominal_member(&self, declaration: &Declaration<'_>, member: &str) -> Option<String> {
        let (graph, ty) = self.type_at(declaration.document, &declaration.node)?;
        let (_, members) = graph.nominal_type(ty)?;
        let ty = match members {
            Members::Enum(cases) => cases.iter().find(|(label, _)| label == member)?.1?,
            Members::Struct(fields) => fields.iter().find(|(label, _, _)| label == member)?.1,
            Members::Tagged(_, cases) => cases.iter().find(|(label, _)| label == member)?.1,
        };
        type_label(graph, ty)
    }

    fn state_scope_candidates(&self, site: &SyntaxNode, byte: usize) -> Vec<Candidate> {
        let mut seen = BTreeSet::new();
        let mut candidates = Vec::new();
        for ancestor in ancestors(site) {
            if ancestor.kind() == K::Component {
                break;
            }
            let Some(node) = ast::Node::cast(ancestor.clone()) else {
                continue;
            };
            let owner_tag = node.name().map(|n| path(&n));
            let scopes = node.state_scopes().chain(
                node.body()
                    .into_iter()
                    .flat_map(|body| body.state_scopes().collect::<Vec<_>>()),
            );
            for scope in scopes {
                if contains(scope.syntax(), byte) {
                    continue;
                }
                let Some(scope_name) = scope.name() else {
                    continue;
                };
                let name = path(&scope_name);
                if !seen.insert(name.clone()) {
                    continue;
                }
                let detail = match &owner_tag {
                    Some(tag) => format!("@state_scope({name}) on `{tag}`"),
                    None => format!("@state_scope({name})"),
                };
                candidates.push(Candidate::new(
                    format!("scope::{name}"),
                    Item::VARIABLE,
                    detail,
                ));
            }
            if node_has_portal(&node) {
                break;
            }
        }
        candidates
    }
}

fn node_has_portal(node: &ast::Node) -> bool {
    node.directives()
        .any(|d| d.builtin() == Some(BuiltinDirective::Portal))
        || node.body().is_some_and(|body| {
            body.syntax()
                .children()
                .filter(|child| child.kind() == K::Directive)
                .filter_map(|dir| ast::child::<ast::DirectiveAttachment>(&dir))
                .any(|d| d.builtin() == Some(BuiltinDirective::Portal))
        })
}

fn is_state_receiver(field: &ast::PostfixField) -> bool {
    if field.is_optional() {
        return false;
    }
    if ast::child::<ast::Ref>(field.syntax()).is_some() {
        return true;
    }
    let Some(ast::Expr::Name(receiver)) = field.receiver() else {
        return false;
    };
    let Some(path) = receiver.name() else {
        return false;
    };
    let mut names = path.segments();
    names.next().is_some_and(|first| first.text() == "scope")
        && path.turbofishes().next().is_none()
        && names.next().is_some()
        && names.next().is_none()
}

fn after_state_receiver_dot(text: &str, ident_start: usize) -> bool {
    let Some(before_dot) = text.get(..ident_start).and_then(|s| s.strip_suffix('.')) else {
        return false;
    };
    if before_dot.ends_with('.') || before_dot.ends_with('?') {
        return false;
    }
    let trimmed = before_dot.trim_end_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
    if trimmed.len() == before_dot.len() {
        return false;
    }
    if let Some(before_amp) = trimmed.strip_suffix('&') {
        return !before_amp.ends_with('&');
    }
    if let Some(before_scope) = trimmed.strip_suffix("scope::") {
        return before_scope
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && !matches!(c, '_' | ':' | '.'));
    }
    false
}

fn token_path_end(node: &SyntaxNode, text: &str, start: usize, min_end: usize) -> usize {
    let mut end = min_end;
    if node.kind() == K::ThemePatchEntry
        && let Some(tp) = child(node, K::TokenPath)
        && tp.range().start as usize >= start
    {
        end = end.max(spelling(&tp).1.end);
    } else if node.kind() == K::Query {
        end = end.max(spelling(node).1.end);
    }
    // Also scan forward over contiguous `.ident` / `::ident` / `[...]` continuations
    // so incomplete token paths like `$Ui|.bg` replace the entire token path.
    let bytes = text.as_bytes();
    while end < bytes.len() {
        if bytes[end] == b'.' && bytes.get(end + 1) != Some(&b'.') {
            let mut next = end + 1;
            while next < bytes.len() && (bytes[next].is_ascii_alphanumeric() || bytes[next] == b'_')
            {
                next += 1;
            }
            end = next;
            continue;
        }
        if bytes.get(end..end + 2) == Some(b"::") {
            let mut next = end + 2;
            while next < bytes.len() && (bytes[next].is_ascii_alphanumeric() || bytes[next] == b'_')
            {
                next += 1;
            }
            if next > end + 2 {
                end = next;
                continue;
            }
        }
        if bytes[end] == b'[' {
            let mut next = end + 1;
            let mut quote: Option<u8> = None;
            let mut closed = false;
            while next < bytes.len() && !matches!(bytes[next], b'\n' | b'\r') {
                let b = bytes[next];
                if let Some(q) = quote {
                    if b == b'\\' && next + 1 < bytes.len() {
                        next += 2;
                        continue;
                    }
                    if b == q {
                        quote = None;
                    }
                } else if matches!(b, b'"' | b'\'') {
                    quote = Some(b);
                } else if b == b']' {
                    next += 1;
                    closed = true;
                    break;
                }
                next += 1;
            }
            if closed {
                end = next;
                continue;
            }
        }
        break;
    }
    end
}

fn unary_dot_span(text: &str, replace: ByteSpan, byte: usize) -> Option<ByteSpan> {
    if replace.start > 0 && text.as_bytes().get(replace.start - 1) == Some(&b'.') {
        let before_dot = replace.start.saturating_sub(2);
        let prev = if replace.start >= 2 {
            text.as_bytes().get(before_dot).copied()
        } else {
            None
        };
        if prev.is_none_or(|b| {
            !b.is_ascii_alphanumeric() && !matches!(b, b'_' | b')' | b']' | b'}' | b'"')
        }) {
            return Some(ByteSpan {
                start: replace.start - 1,
                end: replace.end.max(byte),
            });
        }
    }
    None
}

fn sentinel_candidates(entries: &[(&str, &str)], kind_detail: &str) -> Vec<Candidate> {
    entries
        .iter()
        .map(|(name, doc)| {
            let mut item = Candidate::new(format!(".{name}"), Item::ENUM_MEMBER, kind_detail);
            item.documentation = Some((*doc).to_owned());
            item
        })
        .collect()
}

fn in_when_condition(when_node: &SyntaxNode, byte: usize) -> bool {
    let cond_range = ast::WhenBlock::cast(when_node.clone())
        .and_then(|w| w.condition())
        .or_else(|| ast::WhenElse::cast(when_node.clone()).and_then(|w| w.condition()))
        .map(|c| bytes(c.syntax().range()));
    if let Some(span) = cond_range
        && span.start <= byte
        && byte <= span.end
    {
        return true;
    }
    // Also support incomplete `when .|` before `{` is typed.
    after_word_before_body(when_node, byte, "when")
        && ast::token(when_node, K::LBrace).is_none_or(|b| byte <= b.range().start as usize)
}

fn after_property_colon(site: &SyntaxNode, byte: usize) -> bool {
    if let Some(binding) = child(site, K::Binding) {
        after_operator(&binding, byte, &[K::Colon])
    } else {
        after_operator(site, byte, &[K::Colon])
    }
}

pub(crate) enum HostProperty {
    Applicable(Candidate),
    Inapplicable,
    Unknown,
}
fn inapplicable(tag: &TagDescriptor, key: &str) -> bool {
    AuthoringSchema::intrinsic(key).is_some_and(|prop| !prop.accepts_host(&tag.key))
}

fn host_property(tag: &TagDescriptor, key: &str) -> HostProperty {
    let Some(prop) = AuthoringSchema::intrinsic(key) else {
        return HostProperty::Unknown;
    };
    if !prop.accepts_host(&tag.key) {
        return HostProperty::Inapplicable;
    }
    match canonical_descriptor_property(tag, key) {
        Some(descriptor) => {
            HostProperty::Applicable(intrinsic_candidate(&tag.key, key, descriptor.kind()))
        }
        None => HostProperty::Unknown,
    }
}
fn intrinsic_candidate(host: &str, key: &str, fallback: &str) -> Candidate {
    let Some(prop) = AuthoringSchema::intrinsic(key) else {
        return Candidate::new(key, Item::PROPERTY, fallback);
    };
    let prop = prop.for_host(host);
    let mut choice = Candidate::new(
        key,
        Item::PROPERTY,
        format!(
            "{}{}",
            prop.domain_name(),
            if prop.source_nullable() { "?" } else { "" }
        ),
    );
    // Structural properties also expose the descriptor's host value kind.
    if prop.abi_type().is_none() && !fallback.is_empty() && fallback != prop.domain_name() {
        let _ = write!(choice.detail, " ({fallback})");
    }
    choice.documentation = Some(prop.summary().to_owned());
    choice
}

fn exclusion_candidates(capability: Option<&str>) -> Vec<Candidate> {
    AuthoringSchema::INTRINSICS
        .iter()
        .filter(|prop| {
            prop.root_caps() != 0 && capability.is_none_or(|cap| prop.in_capability(cap))
        })
        .map(|prop| intrinsic_candidate("", prop.as_str(), ""))
        .collect()
}

fn adr0029_sentinel_hover(name: &str) -> Option<String> {
    if let Some((_, doc)) = RADIUS_SENTINELS.iter().find(|(k, _)| *k == name) {
        return Some(format!("`.{name}` — Paint-domain radius sentinel\n\n{doc}"));
    }
    if let Some((_, doc)) = COLOR_SENTINELS.iter().find(|(k, _)| *k == name) {
        return Some(format!("`.{name}` — Color sentinel\n\n{doc}"));
    }
    if matches!(name, "first_item" | "last_item")
        && let Some((_, doc)) = PSEUDO_STATES.iter().find(|(k, _)| *k == name)
    {
        return Some(format!(
            "`.{name}` — `@item_group` boundary pseudo-state\n\n{doc}"
        ));
    }
    None
}

// Descriptor keys use runtime spellings while completions use the v1 surface.
fn forwarded_property(tag: &TagDescriptor, key: &str, root: &RootProperties) -> bool {
    if root.target.allows_property(key) || root.target.allowed_record_fields(key).next().is_some() {
        return true;
    }
    if tag.package == "fret-data"
        || root.target.exclusions.contains_key(key)
        || general_descriptor_properties()
            .iter()
            .any(|prop| source_property_key(prop.key()) == key)
    {
        return false;
    }
    let runtime = match key {
        "w" => "width".to_owned(),
        "h" => "height".to_owned(),
        "pad" => "padding".to_owned(),
        "cols" => "grid-template-columns".to_owned(),
        "rows" => "grid-template-rows".to_owned(),
        _ => key.replace('_', "-"),
    };
    let runtime = fret_data::schema::canonical_property(&tag.key, &runtime);
    root.style_groups()
        .into_iter()
        .any(|group| tag.allows_forward(runtime, group, fret_data::schema::BindingMode::Fixed))
}

fn component_members(node: SyntaxNode, kind: K) -> Vec<Candidate> {
    let Some(component) = ast::Component::cast(node) else {
        return Vec::new();
    };
    let members: Vec<_> = match kind {
        K::PartSpec => exported_parts(&component).collect(),
        K::Param => component
            .parameters()
            .iter()
            .flat_map(ast::CompParams::parameters)
            .map(|param| param.syntax().clone())
            .collect(),
        K::Slot => component
            .syntax()
            .descendants()
            .filter(|node| matches!(node.kind(), K::Slot | K::SlotDelegation | K::ExportSlot))
            .collect(),
        K::Event => component
            .items()
            .filter(|item| item.syntax().kind() == K::Event)
            .map(|item| item.syntax().clone())
            .chain(
                component
                    .syntax()
                    .descendants()
                    .filter(|node| node.kind() == K::ExportOn),
            )
            .collect(),
        _ => component
            .items()
            .filter(|item| item.syntax().kind() == kind)
            .map(|item| item.syntax().clone())
            .collect(),
    };
    let mut seen = BTreeSet::new();
    members
        .iter()
        .filter_map(|node| {
            let (label, _) = declaration_name(node)?;
            if !seen.insert(label.clone()) {
                return None;
            }
            let kind = match kind {
                K::Event => Item::EVENT,
                K::Param => Item::FIELD,
                _ => Item::REFERENCE,
            };
            let mut choice = Candidate::new(label, kind, signature(node)).with_metadata(node);
            if let Some(param) = ast::Param::cast(node.clone()) {
                choice.suffix = match param.mode() {
                    ParamMode::Inout if param.inout_kind() == Some(ast::InoutKind::Controlled) => {
                        " <=> "
                    }
                    ParamMode::Inout => " <=>? ",
                    ParamMode::Input => ": ",
                    ParamMode::RootProps => return None,
                };
            }
            Some(choice)
        })
        .collect()
}

fn actual_key_position(actuals: &ast::Actuals, replace: ByteSpan, byte: usize) -> Option<bool> {
    let delimiter = argument_span(actuals.syntax())?;
    if replace.start < delimiter.start || replace.end > delimiter.end {
        return None;
    }
    if let Some(actual) = actuals
        .arguments()
        .find(|actual| contains(actual.syntax(), byte))
    {
        if let Some(key) = actual.key().and_then(|key| key.identifier()) {
            return (bytes(key.range()) == replace).then_some(true);
        }
        if let Some(Expr::Name(name)) = actual.expression() {
            return (spelling(name.syntax()).1 == replace).then_some(false);
        }
        // A partial identifier such as offset_ can be a recovered positional
        // argument. Only replace a complete error node, never a value fragment.
        return actual
            .syntax()
            .children()
            .any(|node| {
                node.kind() == K::ErrorNode
                    && bytes(node.range()) == replace
                    && replace.start < byte
            })
            .then_some(false);
    }
    argument_gap(actuals.syntax(), replace, byte).then_some(false)
}

fn event_choices<'a>(
    tag: &'a TagDescriptor,
    owner: &'a str,
) -> impl Iterator<Item = Candidate> + 'a {
    tag.events
        .iter()
        .filter(move |event| event.owner() == owner)
        .map(|event| {
            let ty = match event.payload() {
                PayloadDescriptor::None {} => String::new(),
                PayloadDescriptor::Value { kind, nullable, .. } => {
                    format!("{kind}{}", if *nullable { "?" } else { "" })
                }
                PayloadDescriptor::Fields { fields } => fields
                    .iter()
                    .map(|field| {
                        let nullable = if field.nullable() { "?" } else { "" };
                        format!("{}: {}{nullable}", field.name(), field.kind())
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            Candidate::new(event.key(), Item::EVENT, format!("{}({ty})", event.key()))
        })
}

fn descriptor_detail(tag: &TagDescriptor, node: &SyntaxNode) -> String {
    let mut detail = format!(
        "{}::{} (contract {})\nFocus: {}",
        tag.package,
        tag.key,
        tag.contract,
        tag.focus.owner(),
    );
    match tag.try_digest() {
        Ok(digest) => {
            let _ = write!(detail, "\nDigest: {digest}");
        }
        Err(error) => {
            let _ = write!(detail, "\nDigest unavailable ({error})");
        }
    }
    let topology = match tag.key.as_str() {
        "row" => Some("Horizontal row"),
        "col" => Some("Vertical column"),
        "flow" => Some("Wrapping flow"),
        "grid" => Some("Explicit track grid"),
        "grid_lanes" => Some("Masonry layout with column or row tracks"),
        "stack" => Some("Overlaid children"),
        "frame" => Some("Single-child frame"),
        _ => None,
    };
    if let Some(topology) = topology {
        let _ = write!(detail, "\nLayout: {topology}");
    }
    if let Some(positional) = &tag.positional
        && child(node, K::Actuals).is_some()
    {
        let _ = write!(detail, "\nPositional property: {positional}");
    }
    detail
}

fn type_label(graph: &TypeGraph, ty: TypeId) -> Option<String> {
    Some(match graph.get_type(ty)? {
        Type::Scalar(name, _) => name.to_string(),
        Type::Value => "Value".into(),
        Type::RowKey => "RowKey".into(),
        Type::NodeRef => "NodeRef".into(),
        Type::Auto => "auto".into(),
        Type::Size => "Size".into(),
        Type::TrackSize => "TrackSize".into(),
        Type::List(inner) => format!("List<{}>", type_label(graph, *inner)?),
        Type::Tuple(items) => format!(
            "({})",
            items
                .iter()
                .map(|&item| type_label(graph, item))
                .collect::<Option<Vec<_>>>()?
                .join(", ")
        ),
        Type::Map(inner) => format!("Map<{}>", type_label(graph, *inner)?),
        Type::Record(fields) | Type::PayloadFields(fields) => fields
            .iter()
            .map(|(name, ty)| Some(format!("{name}: {}", type_label(graph, *ty)?)))
            .collect::<Option<Vec<_>>>()?
            .join(", "),
        Type::Nullable(inner) => format!("{}?", type_label(graph, *inner)?),
        Type::Action(Some(inner)) => format!("Action<{}>", type_label(graph, *inner)?),
        Type::Action(None) => "Action".into(),
        Type::Union(values) => values
            .iter()
            .map(|value| format!("{value:?}"))
            .collect::<Vec<_>>()
            .join(" | "),
        Type::Nominal(_) => graph.nominal_type(ty)?.0.to_owned(),
        Type::Consensus(inner) => format!("Consensus<{}>", type_label(graph, *inner)?),
    })
}

fn signature(node: &SyntaxNode) -> String {
    let body = match node.kind() {
        K::Component => child(node, K::ComponentBody),
        K::Skin => child(node, K::SkinBody),
        K::ModOverride => child(node, K::ModBody),
        K::Slot | K::FillSlot | K::SlotDelegation => child(node, K::Body),
        K::OverridePart => child(node, K::SkinLeafBody),
        K::ModPart => child(node, K::ModPartBody),
        _ => None,
    };
    let start = node.range().start;
    let cutoff = body.map(|body| body.range().start).or_else(|| {
        matches!(
            node.kind(),
            K::Enum | K::Struct | K::Tokens | K::Theme | K::Keyframes
        )
        .then(|| ast::token(node, K::LBrace).map(|brace| brace.range().start))
        .flatten()
    });
    if let Some(cutoff) = cutoff {
        return node.text()[..(cutoff - start) as usize].trim().to_owned();
    }
    spelling(node)
        .0
        .trim_end_matches([';', ','])
        .trim_end()
        .to_owned()
}

fn declaration_detail(node: &SyntaxNode) -> String {
    let kind = match node.kind() {
        K::ContextDecl => "Context".into(),
        K::FnDecl => "Function".into(),
        K::ConstDecl => "Constant".into(),
        K::TypeAlias => "Type alias".into(),
        kind => format!("{kind:?}"),
    };
    let name = declaration_name(node).map_or_else(String::new, |(name, _)| name);
    format!("{kind} {name}\n\n```fret\n{}\n```", signature(node))
}

fn after_operator(node: &SyntaxNode, byte: usize, kinds: &[K]) -> bool {
    tokens(node).any(|token| kinds.contains(&token.kind()) && token.range().end as usize <= byte)
}

fn unclosed_fill_before(document: &DocumentIndex, cursor: usize) -> Option<SyntaxNode> {
    let root = document.parse().root();
    let mut before = cursor;
    loop {
        let token = token_before(root.clone(), before)?;
        let span = bytes(token.range());
        match token.kind() {
            K::LParen | K::Comma => {
                let slot = token.parent();
                return (slot.kind() == K::FillSlot
                    && (slot.range().end as usize) < cursor
                    && ast::token(slot, K::RParen).is_none())
                .then(|| slot.clone());
            }
            K::LineComment | K::DocComment if span.end >= cursor => return None,
            K::BlockComment if span.end > cursor || !token.text().ends_with("*/") => return None,
            kind if kind.is_trivia() => before = span.start,
            _ => return None,
        }
    }
}

fn theme_value_position(context: &SyntaxNode, byte: usize) -> bool {
    ancestors(context)
        .take_while(|node| node.kind() != K::Arg)
        .all(|node| match node.kind() {
            K::TernaryExpr => after_operator(node, byte, &[K::Question]),
            K::MatchExpr => node.children().any(|arm| {
                arm.kind() == K::ValueArm
                    && contains(&arm, byte)
                    && after_operator(&arm, byte, &[K::Arrow])
            }),
            _ => true,
        })
}

fn after_word_before_body(node: &SyntaxNode, byte: usize, word: &str) -> bool {
    tokens(node).any(|token| token.text() == word && token.range().end as usize <= byte)
        && !after_operator(node, byte, &[K::LBrace])
        && !node.children().any(|body| {
            matches!(body.kind(), K::ModBody | K::ModPartBody | K::SkinLeafBody)
                && ast::token(&body, K::LBrace)
                    .is_some_and(|brace| brace.range().end as usize <= byte)
        })
}

fn part_reference_position(part: &SyntaxNode, byte: usize) -> bool {
    match part.kind() {
        K::ModPart | K::OverridePart => after_word_before_body(part, byte, "part"),
        K::PartSpec | K::ExportPart => {
            after_operator(part, byte, &[K::Eq]) && !after_operator(part, byte, &[K::Colon])
        }
        _ => false,
    }
}

fn enum_site(node: &SyntaxNode, byte: usize) -> Option<(String, fret_syntax::SyntaxToken)> {
    let (owner, member) = if let Some(value) = ast::DotEnum::cast(node.clone()) {
        let ty = ast::child::<ast::TypeExpr>(node.parent()?)?;
        (path(&ty.name()?), value.member()?)
    } else {
        let name = ast::Name::cast(node.clone())?;
        let text = path(&name);
        let (owner, _) = text.rsplit_once("::")?;
        (owner.to_owned(), name.segments().last()?)
    };
    hits(bytes(member.range()), byte).then_some((owner, member))
}

fn after_head(node: &SyntaxNode, byte: usize, head: &str) -> bool {
    let mut tokens = tokens(node);
    let Some(first) = tokens.next() else {
        return false;
    };
    first.text() == head
        && (first.range().end as usize) < byte
        && tokens
            .find(|token| matches!(token.kind(), K::LParen | K::LBrace | K::Arrow))
            .is_none_or(|token| byte <= token.range().start as usize)
}

fn hits(span: ByteSpan, byte: usize) -> bool {
    span.start <= byte && byte < span.end
}

pub(crate) fn completion_kind(kind: CompletionKind) -> Item {
    match kind {
        CompletionKind::Tag | CompletionKind::Directive => Item::KEYWORD,
        CompletionKind::Property => Item::PROPERTY,
        CompletionKind::Value => Item::ENUM_MEMBER,
        CompletionKind::Port | CompletionKind::Part | CompletionKind::Output => Item::FIELD,
        CompletionKind::Event => Item::EVENT,
        CompletionKind::Symbol(kind) => match kind {
            SymbolKind::Template => Item::CLASS,
            SymbolKind::Function | SymbolKind::Action => Item::FUNCTION,
            SymbolKind::Enum => Item::ENUM,
            SymbolKind::EnumCase => Item::ENUM_MEMBER,
            SymbolKind::Record => Item::STRUCT,
            SymbolKind::TypeParameter => Item::TYPE_PARAMETER,
            SymbolKind::TypeAlias => Item::CLASS,
            SymbolKind::Constant | SymbolKind::Token => Item::CONSTANT,
            SymbolKind::Skin | SymbolKind::Theme | SymbolKind::Keyframes => Item::REFERENCE,
            SymbolKind::TokenSchema | SymbolKind::TokenAlias => Item::MODULE,
            _ => Item::VARIABLE,
        },
    }
}

pub(crate) fn import_path_at(
    document: &DocumentIndex,
    byte: usize,
) -> Option<(ByteSpan, Cow<'_, str>)> {
    let context = context(document, byte);
    let import = ancestors(&context).find(|node| matches!(node.kind(), K::Import | K::Reexport))?;
    let path = tokens(import)
        .find(|token| matches!(token.kind(), K::String | K::Raw))
        .or_else(|| {
            // An unclosed string belongs to the import's line recovery node.
            let recovery = child(import, K::ErrorNode)?;
            tokens(&recovery)
                .next()
                .filter(|token| token.kind() == K::ErrorToken)
        })?;
    let span = bytes(fret_syntax::string_literal_body_range(&path)?);
    let source = document.source();
    if byte > span.end || source.get(span.start..span.end)?.contains(['\r', '\n']) {
        return None;
    }
    let prefix = source.get(span.start..byte)?;
    let prefix = if path.text().starts_with('r') {
        Cow::Borrowed(prefix)
    } else {
        Cow::Owned(fret_syntax::decode_cooked_string_body(prefix)?)
    };
    Some((span, prefix))
}

#[test]
fn intrinsic_completion_metadata_round_trips_the_entire_authoring_schema() {
    for &prop in AuthoringSchema::INTRINSICS {
        let item = intrinsic_candidate("", prop.as_str(), "");
        assert_eq!(item.label, prop.as_str());
        assert_eq!(item.documentation.as_deref(), Some(prop.summary()));
        assert_eq!(item.detail.trim_end_matches('?'), prop.domain_name());
        assert_eq!(item.detail.ends_with('?'), prop.source_nullable());
    }
}

#[test]
fn intrinsic_details_resolve_source_domains_by_host() {
    for (host, key, expected) in [
        ("slider", "min", "Number?"),
        ("slider", "max", "Number?"),
        ("rich_text", "text", "RichText"),
        ("row", "pad", "Insets"),
        ("row", "color", "Color?"),
    ] {
        let item = intrinsic_candidate(host, key, "");
        assert_eq!(item.label, key);
        assert_eq!(item.detail, expected);
    }
}

#[test]
fn pseudo_states_and_color_props_match_canonical_schema() {
    let actual_states: BTreeSet<&str> = PSEUDO_STATES.iter().map(|&(name, _)| name).collect();
    assert_eq!(
        actual_states.len(),
        PSEUDO_STATES.len(),
        "duplicate pseudo-state entry in PSEUDO_STATES"
    );
    let mut expected_states: BTreeSet<&str> = fret_data::schema::VISUAL_PROJECTION_STATES
        .iter()
        .map(|&(name, _)| name)
        .collect();
    expected_states.extend(["rtl", "high_contrast", "reduced_motion"]);
    assert_eq!(actual_states, expected_states);

    let actual_colors: BTreeSet<&str> = COLOR_PROPS.iter().copied().collect();
    assert_eq!(
        actual_colors.len(),
        COLOR_PROPS.len(),
        "duplicate property entry in COLOR_PROPS"
    );
    assert!(!actual_colors.contains("selection_bg"));
    let mut expected_colors: BTreeSet<&str> = AuthoringSchema::INTRINSICS
        .iter()
        .filter(|prop| matches!(prop.domain_name(), "Color" | "Paint"))
        .map(|prop| prop.as_str())
        .collect();
    expected_colors.extend(["scrim_color", "stroke"]);
    assert_eq!(actual_colors, expected_colors);
}
