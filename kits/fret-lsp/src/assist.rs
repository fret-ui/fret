use std::{borrow::Cow, collections::BTreeSet, fmt::Write as _};

use fret_data::{
    asset::AssetUri,
    schema::{
        DescriptorCatalog, Members, PayloadDescriptor, StyleGroup, TagDescriptor, Type, TypeGraph,
        TypeId,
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
        source_property_key,
    },
    docs::builtin_property_docs,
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
    project::{LinkedDocument, Project},
    syntax::{
        ancestors, argument_gap, argument_key_position, argument_span, bytes, child, contains,
        context, declaration_name, exported_parts, name, path, spelling, token_before, tokens,
    },
};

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
        let kind = completion_kind(CompletionKind::Symbol(site.symbol().kind));
        let mut item = Self::new(label, kind, signature(&node)).with_metadata(&node);
        if let Some(action) = Signature::read(site.index, &node) {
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
                kinds(symbol.kind) && symbol.scope.start <= byte && byte <= symbol.scope.end
            })
            .map(|(id, symbol)| {
                (
                    symbol.name.clone(),
                    SymbolSite {
                        index: self.document,
                        id,
                    },
                )
            })
            .collect::<Vec<_>>();
        local.sort_by_key(|(_, site)| site.symbol().scope.end - site.symbol().scope.start);
        local.extend(
            self.index
                .imported_symbols(self.uri, byte)
                .into_iter()
                .filter(|item| kinds(item.declaration.symbol().kind))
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
                    document: site.index,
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

    fn forwarded_root(
        &self,
        declaration: &Declaration<'_>,
    ) -> Option<(&TagDescriptor, Vec<StyleGroup>)> {
        let uri = AssetUri::new(declaration.document.uri()).ok()?;
        let root = self
            .project
            .root_properties(self.uri, &uri, declaration.node.range().start)?;
        let scope = self.index.scope(&root.uri, self.catalog, self.files);
        let tag = scope.resolve(self.catalog, &root.tag).ok().flatten()?;
        Some((tag, root.grants))
    }

    fn controllers(&self) -> Vec<Candidate> {
        self.catalog
            .iter()
            .filter(|tag| tag.package != "fret-data")
            .filter_map(|tag| {
                let mut label = "headless::".to_owned();
                let key = if tag.key == "base_button" {
                    "button"
                } else {
                    &tag.key
                };
                for word in key.split('_') {
                    if let Some((first, tail)) = word.split_at_checked(1) {
                        label.push_str(&first.to_ascii_uppercase());
                        label.push_str(tail);
                    }
                }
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
                                symbol.kind == SymbolKind::Event
                                    && symbol.scope == scope
                                    && symbol.name == item.label
                            })
                        && let Some(origin) = self.forwarded_event(SymbolSite {
                            index: declaration.document,
                            id,
                        })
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
                    Candidate::new(&slot.id, Item::REFERENCE, format!("{:?} slot", slot.mode))
                })
                .collect(),
            K::PartSpec => tag
                .public_parts
                .iter()
                .map(|part| {
                    Candidate::new(
                        &part.key,
                        Item::REFERENCE,
                        format!("{:?} public part", part.cardinality),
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
        let controller = ancestors(owner.syntax())
            .find_map(|node| ast::Component::cast(node.clone()))
            .and_then(|component| component.wraps()?.controller())
            .and_then(|controller| self.tag(&path(&controller)));
        if let Some(tag) = controller {
            for part in owner.parts().filter_map(|part| part.name()?.identifier()) {
                choices.extend(event_choices(tag, part.text()));
            }
            if owner
                .syntax()
                .parent()
                .is_some_and(|node| node.kind() == K::ComponentBody)
            {
                choices.extend(event_choices(tag, "root"));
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
            return Some((replace, self.controllers()));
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
            return Some((replace, self.choices(byte, SymbolKind::is_type)));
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
                    ..Candidate::new(item.label, completion_kind(item.kind), item.detail)
                })
                .collect();
            if text[span.start..byte].starts_with('@') {
                items.extend(self.general_completions(byte, span));
            }
            return Some((span, items));
        }
        if let Some((span, fields)) = self
            .document
            .scroll_query_completions(byte)
            .or_else(|| self.document.container_query_completions(byte))
        {
            let items = fields
                .into_iter()
                .map(|field| {
                    let mut item = Candidate::new(
                        format!("{}.{}", field.root.prefix(), field.name),
                        Item::FIELD,
                        field.type_name(),
                    );
                    item.documentation = Some(field.description.to_owned());
                    item
                })
                .collect();
            return Some((span, items));
        }
        if let Some(query) = ctx(K::Query) {
            let start = ast::token(query, K::Dollar)?.range().end as usize;
            let end = spelling(query).1.end.max(byte);
            if start <= byte {
                return Some((ByteSpan { start, end }, self.query_tokens(byte)));
            }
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
            match binding.expression() {
                Some(Expr::Call(call)) => {
                    if let Some(choices) = self.skin_arguments(call.syntax(), byte, replace) {
                        return Some((replace, choices));
                    }
                    if call
                        .name()
                        .is_some_and(|name| contains(name.syntax(), byte))
                    {
                        return Some((
                            replace,
                            self.choices(byte, |kind| kind == SymbolKind::Skin),
                        ));
                    }
                }
                Some(Expr::Name(_)) | None => {
                    return Some((replace, self.choices(byte, |kind| kind == SymbolKind::Skin)));
                }
                _ => {}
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
                if let Some((tag, grants)) = self.forwarded_root(&declaration) {
                    let mut names: BTreeSet<_> =
                        choices.iter().map(|choice| choice.label.clone()).collect();
                    for property in descriptor_properties(tag) {
                        let key = source_property_key(&property.key);
                        if forwarded_property(tag, &key, &grants) && names.insert(key.clone()) {
                            let mut choice = Candidate::new(key, Item::PROPERTY, &property.kind);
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
                        let key = source_property_key(&property.key);
                        if !names.insert(key.clone()) {
                            return None;
                        }
                        let mut choice = Candidate::new(key, Item::PROPERTY, &property.kind);
                        choice.suffix = ": ";
                        choice.documentation =
                            builtin_property_docs(tag, &property.key).map(str::to_owned);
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
        if let Some(record) = ctx(K::RecordExpr)
            && !record
                .children()
                .filter(|node| node.kind() == K::RecordField && contains(node, byte))
                .any(|field| {
                    tokens(&field)
                        .any(|token| token.kind() == K::Colon && token.range().end as usize <= byte)
                })
            && let Some(declaration) = self.record_type(record, byte)
        {
            let choices = declaration
                .node
                .children()
                .filter(|node| node.kind() == K::Field)
                .filter_map(|field| {
                    let (label, _) = declaration_name(&field)?;
                    let exists = ast::children::<ast::RecordField>(record).any(|item| {
                        !contains(item.syntax(), byte)
                            && item
                                .key()
                                .and_then(|key| key.identifier())
                                .is_some_and(|token| token.text() == label)
                    });
                    if exists {
                        return None;
                    }
                    let mut choice = Candidate::new(
                        label,
                        Item::FIELD,
                        self.detail(declaration.document, &field),
                    )
                    .with_metadata(&field);
                    choice.suffix = if ctx(K::RecordField)
                        .is_some_and(|field| ast::token(field, K::Colon).is_some())
                    {
                        ""
                    } else {
                        ": "
                    };
                    Some(choice)
                })
                .collect();
            return Some((replace, choices));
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
            return Some((
                replace,
                self.choices(byte, |kind| kind.is_value() || kind == SymbolKind::Function),
            ));
        }
        None
    }

    fn query_tokens(&self, byte: usize) -> Vec<Candidate> {
        let schemas = self.symbols(byte, |kind| {
            matches!(kind, SymbolKind::TokenSchema | SymbolKind::TokenAlias)
        });
        let mut result: Vec<_> = AuthoringSchema::QUERY_FIELDS
            .iter()
            .filter(|field| field.root.token_binding().is_some())
            .map(|field| {
                let label = format!(
                    "{}.{}",
                    field.root.prefix().trim_start_matches('$'),
                    field.name
                );
                let mut item = Candidate::new(label, Item::FIELD, field.type_name());
                item.documentation = Some(field.description.to_owned());
                item
            })
            .collect();
        for (root, site) in &schemas {
            let scope = site.symbol().declaration.bytes;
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
                            site.symbol().kind == SymbolKind::TokenSchema
                                && name
                                    .rsplit_once("::")
                                    .is_some_and(|(owner, _)| owner == *namespace)
                        })
                        .count()
                        == 1
                });
            for (id, token) in site.index.symbols().iter().enumerate() {
                if token.kind != SymbolKind::Token || token.scope != scope {
                    continue;
                }
                let field = SymbolSite {
                    index: site.index,
                    id,
                };
                let separator = if token.name.starts_with('[') { "" } else { "." };
                for root in std::iter::once(root.as_str()).chain(namespace) {
                    let label = format!("{root}{separator}{}", token.name);
                    if let Some(choice) = Candidate::symbol(label, field, self.index, self.linked) {
                        result.push(choice);
                    }
                }
            }
        }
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
                let relay = arg
                    .key()
                    .and_then(|key| key.identifier())
                    .is_some_and(|key| key.text() == "relay");
                return Some(
                    relay
                        .then(|| Candidate::new("true", Item::VALUE, "Relay the slot payload"))
                        .into_iter()
                        .collect(),
                );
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
            // A positional fill cannot mix in named binders or relay.
            used.insert(arg.key()?.identifier()?.text().to_owned());
        }
        let mut candidates = Vec::new();
        if !used.contains("relay") {
            let mut relay = Candidate::new("relay", Item::FIELD, "Relay the slot payload");
            relay.suffix = if has_colon { "" } else { ": true" };
            candidates.push(relay);
        }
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
                .filter_map(|(_, slot)| slot.arguments());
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
            let writable = match site.symbol().kind {
                SymbolKind::State => true,
                SymbolKind::Param => ast::Param::cast(decl).is_some_and(|param| {
                    matches!(param.mode(), ParamMode::Inout | ParamMode::RequiredInout)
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
        let action = Signature::read(site.index, &declaration)?;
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
            let action = Signature::read(site.index, &declaration)?;
            let ty = match &action.payload {
                Payload::Value(ty) => ty,
                Payload::Fields(fields) => {
                    let key = argument.key()?.identifier()?;
                    &fields.iter().find(|field| field.name == key.text())?.ty
                }
                Payload::Absent => return None,
            };
            return self.record_declaration(site.index, ty);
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
        (site.symbol().kind == SymbolKind::Record).then_some(Declaration {
            document: site.index,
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
                && let Some(tag) = self.tag(&name)
            {
                return Some((
                    span,
                    format!("Controller `{name}`\n\n{}", descriptor_detail(tag, site)),
                ));
            }
            if site.kind() == K::EmitOp
                && let Some(call) = Emission::read(site)
                && let span = spelling(call.target.syntax()).1
                && hits(span, byte)
                && let Some(target) = call.target_at(self.index, self.document)
                && let Some(declaration) = target.syntax()
            {
                return Some((span, self.detail(target.index, &declaration)));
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
                && let Some(action) = Signature::read(target.index, &declaration)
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
                    && let Some(property) = canonical_descriptor_property(tag, key.text())
                {
                    let mut detail = format!(
                        "{}: {}{}\nBindings: {:?}\nEffects: {:?}",
                        key.text(),
                        property.kind,
                        if property.nullable { "?" } else { "" },
                        property.modes,
                        property.effects
                    );
                    if let Some(default) = &property.default
                        && let Ok(value) = serde_json::to_string(default)
                    {
                        let _ = write!(detail, "\nDefault: {value}");
                    }
                    if let Some(port) = tag.ports.iter().find(|port| port.property == property.key)
                    {
                        let _ = write!(
                            detail,
                            "\n{:?} port {} (commit: {:?})",
                            port.phase, port.id, port.commit
                        );
                    }
                    if let Some(docs) = builtin_property_docs(tag, &property.key) {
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
            .find(|(_, symbol)| symbol.span.bytes == location.span)?;
        let site = SymbolSite { index: target, id };
        let node = site.syntax()?;
        Some((
            span,
            if symbol.kind == SymbolKind::TypeParameter {
                format!("Type parameter `{}`", symbol.name)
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
                .map(|(_, slot)| signature(slot.syntax()))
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
        (origin.index.uri() != site.index.uri() || origin.id != site.id)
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
}

// Descriptor keys use runtime spellings while completions use the v1 surface.
fn forwarded_property(tag: &TagDescriptor, key: &str, grants: &[StyleGroup]) -> bool {
    use fret_data::schema::{BindingMode, forward_property};
    let runtime = match key {
        "w" => "width".to_owned(),
        "h" => "height".to_owned(),
        "pad" => "padding".to_owned(),
        "cols" => "grid-template-columns".to_owned(),
        "rows" => "grid-template-rows".to_owned(),
        _ => key.replace('_', "-"),
    };
    let runtime = fret_data::schema::canonical_property(&tag.key, &runtime);
    grants.iter().any(|&group| {
        tag.allows_forward(runtime, group, BindingMode::Fixed)
            || (tag.package == "fret-data"
                && forward_property(&tag.key, runtime, group.source_name(), &[]))
    })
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
            .filter(|node| matches!(node.kind(), K::Slot | K::SlotDelegation))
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
                    ParamMode::RequiredInout => " <=> ",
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
        return None;
    }
    argument_gap(actuals.syntax(), replace, byte).then_some(false)
}

fn event_choices<'a>(
    tag: &'a TagDescriptor,
    owner: &'a str,
) -> impl Iterator<Item = Candidate> + 'a {
    tag.events
        .iter()
        .filter(move |event| event.owner == owner)
        .map(|event| {
            let ty = match &event.payload {
                PayloadDescriptor::None {} => String::new(),
                PayloadDescriptor::Value { kind, nullable, .. } => {
                    format!("{kind}{}", if *nullable { "?" } else { "" })
                }
                PayloadDescriptor::Fields { fields } => fields
                    .iter()
                    .map(|field| {
                        let nullable = if field.nullable { "?" } else { "" };
                        format!("{}: {}{nullable}", field.name, field.kind)
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            Candidate::new(&event.key, Item::EVENT, format!("{}({ty})", event.key))
        })
}

fn descriptor_detail(tag: &TagDescriptor, node: &SyntaxNode) -> String {
    let mut detail = format!(
        "{}::{} (contract {})\nFocus: {}",
        tag.package, tag.key, tag.contract, tag.focus.owner,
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
