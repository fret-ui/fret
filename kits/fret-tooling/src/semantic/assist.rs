use std::collections::BTreeMap;

use fret_compiler::contract::{
    AnchorSizeKeyword, AuthoringSchema, ContainerAxisKeyword, DirectiveArgument, DirectiveSchema,
    DirectiveTarget, PropertyAuthoringContext, QueryField, QueryRoot, property_keywords,
};
use fret_data::schema::{DescriptorCatalog, OutputVisibility, TagDescriptor};
use fret_syntax::{
    BuiltinDirective, SyntaxElement, SyntaxKind as K, SyntaxNode,
    ast::{self, AstNode as _},
};

use super::index::{ancestor, child, direct_tokens, identifier, key, name, trimmed};
use super::*;
use crate::{
    catalog::{TagScope, canonical_descriptor_property, descriptor_properties},
    docs::{
        directive_argument_docs, directive_docs, directive_signature, query_field_docs, source_key,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CompletionKind {
    Tag,
    Property,
    Port,
    Part,
    Event,
    Output,
    Directive,
    Value,
    Symbol(SymbolKind),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    pub label: String,
    pub kind: CompletionKind,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hover {
    pub span: Span,
    pub contents: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DescriptorSiteKind {
    Tag,
    Property,
    Event,
    Part,
    PublicPart,
    Output,
    Directive,
}

#[derive(Clone, Debug)]
pub(crate) struct DescriptorSite {
    pub kind: DescriptorSiteKind,
    pub name: String,
    pub owner: String,
    pub range: fret_syntax::TextRange,
    pub context: ByteSpan,
    pub container: Option<ByteSpan>,
    pub binding_write: bool,
    pub directive_owner: Option<&'static str>,
}

fn parent_tag(node: &SyntaxNode) -> Option<String> {
    ancestor(node, K::Node).and_then(crate::parts::control_name)
}

fn directive_owner(node: &SyntaxNode) -> Option<&'static str> {
    let mut parent = node.parent()?;
    if parent.kind() == K::Directive {
        parent = parent.parent()?;
    }
    match parent.kind() {
        K::Module => Some("module"),
        K::Node | K::NodeBody => Some("node"),
        K::SkinBody | K::SkinLeafBody | K::WhenBlock | K::ModPartBody => Some("skin"),
        K::Component => Some("component"),
        K::Theme => Some("theme"),
        K::Param | K::SkinParam => Some("param"),
        K::Extern => Some("extern"),
        K::State => Some("state"),
        K::Action => Some("action"),
        K::Consume => Some("consume"),
        K::Slot => Some("slot"),
        K::NodeArm | K::IfNode | K::MatchNode => Some("arm"),
        K::ForNode => Some("for"),
        K::ForSource => Some("virtual_for"),
        K::Keyframes => Some("keyframes"),
        K::Keymap => Some("keymap"),
        _ => None,
    }
}

fn handle_owner(reference: &SyntaxNode) -> Option<String> {
    let token = identifier(reference, 0)?;
    let component = ancestor(reference, K::Component)?;
    let mut candidates = component.descendants().filter(|node| {
        node.kind() == K::Node
            && child(node, K::Ref)
                .and_then(|handle| identifier(&handle, 0))
                .is_some_and(|handle| handle.text() == token.text())
    });
    let owner = crate::parts::control_name(&candidates.next()?)?;
    candidates.next().is_none().then_some(owner)
}

impl DocumentIndex {
    pub(crate) fn descriptor_sites(
        &self,
        catalog: &DescriptorCatalog,
        scope: &TagScope,
    ) -> Vec<DescriptorSite> {
        use DescriptorSiteKind as D;
        let mut sites = Vec::new();
        for node in self.parse.root().descendants() {
            if node.kind() == K::ErrorNode {
                continue;
            }
            let context = bytes(node.range());
            let container = ancestor(&node, K::Node).map(|node| bytes(node.range()));
            let binding_write = child(&node, K::Binding).is_some_and(|binding| {
                direct_tokens(&binding)
                    .any(|token| matches!(token.kind(), K::Bind | K::BindForward))
            });
            let mut push_key = |key: SyntaxNode, kind, owner: String, context| {
                let (text, range) = trimmed(&key);
                sites.push(DescriptorSite {
                    kind,
                    name: text.to_owned(),
                    owner,
                    range,
                    context,
                    container,
                    binding_write,
                    directive_owner: if kind == D::Directive {
                        directive_owner(&node)
                    } else {
                        None
                    },
                });
            };
            match node.kind() {
                K::Node => {
                    if let (Some(head), Some(owner)) = (child(&node, K::Name), name(&node)) {
                        push_key(head, D::Tag, owner, context);
                    }
                }
                K::Actual | K::Property => {
                    if let (Some(key), Some(owner)) = (key(&node), parent_tag(&node)) {
                        push_key(key, D::Property, owner, context);
                    }
                }
                K::On => {
                    if let (Some(event), Some(owner)) =
                        (child(&node, K::EventKey), parent_tag(&node))
                    {
                        push_key(event, D::Event, owner, context);
                    }
                }
                K::PartSpec | K::ExportPart | K::OverridePart | K::ModPart => {
                    let mut keys = node
                        .children()
                        .filter(|child| child.kind() == K::SurfaceKey);
                    let Some(part) = keys.next() else { continue };
                    let part = match node.kind() {
                        K::PartSpec | K::ExportPart => match keys.next() {
                            Some(forwarded) => forwarded,
                            None => {
                                if fret_syntax::ast::PartSpec::cast(node.clone())
                                    .is_some_and(|part| part.is_exported())
                                {
                                    continue;
                                }
                                if let Some(owner) = node
                                    .parent()
                                    .and_then(|parent| {
                                        crate::parts::part_control(parent, catalog, scope)
                                    })
                                    .and_then(|(owner, _)| crate::parts::control_name(&owner))
                                {
                                    push_key(part, D::Part, owner, context);
                                }
                                continue;
                            }
                        },
                        _ => part,
                    };
                    let owner = ancestor(&node, K::ModOverride)
                        .and_then(name)
                        .or_else(|| ancestor(&node, K::Node).and_then(name));
                    if let Some(owner) = owner {
                        push_key(part, D::PublicPart, owner, context);
                    }
                }
                K::DirectiveAttachment | K::DeclSuffix => {
                    let Some(head) = key(&node) else { continue };
                    push_key(
                        head,
                        D::Directive,
                        parent_tag(&node).unwrap_or_default(),
                        context,
                    );
                }
                K::PostfixField => {
                    if let Some(owner) = child(&node, K::Ref).and_then(|node| handle_owner(&node))
                        && let Some(member) = identifier(&node, 0)
                    {
                        sites.push(DescriptorSite {
                            kind: D::Output,
                            name: member.text().to_owned(),
                            owner,
                            range: member.range(),
                            context,
                            container,
                            binding_write: false,
                            directive_owner: None,
                        });
                    }
                }
                _ => {}
            }
        }
        sites
    }
}

fn complete_tag_members(
    result: &mut Vec<Completion>,
    tag: &TagDescriptor,
    site: Option<DescriptorSiteKind>,
) {
    use CompletionKind as C;
    use DescriptorSiteKind as D;
    let mut add = |label: &str, kind, detail: String| {
        result.push(Completion {
            label: label.to_owned(),
            kind,
            detail,
        })
    };
    if site.is_none() || site == Some(D::Property) {
        for property in descriptor_properties(tag) {
            add(
                &source_key(&property.key),
                C::Property,
                format!("{} ({:?})", property.kind, property.modes),
            );
        }
        for port in &tag.ports {
            add(
                &port.id,
                C::Port,
                format!(
                    "{:?} port: {} ({:?})",
                    port.phase, port.property, port.commit
                ),
            );
        }
    }
    if site.is_none() || site == Some(D::Part) {
        for part in tag
            .parts
            .iter()
            .filter(|part| !crate::parts::is_implicit_root_part(part))
        {
            add(
                &part.id,
                C::Part,
                format!("{:?}; min {}, max {:?}", part.placement, part.min, part.max),
            );
        }
    }
    if site.is_none() || site == Some(D::PublicPart) {
        for part in &tag.public_parts {
            add(
                &part.key,
                C::Part,
                format!("Public part {} ({:?})", part.part, part.cardinality),
            );
        }
    }
    if site.is_none() || site == Some(D::Event) {
        for event in &tag.events {
            add(&event.key, C::Event, format!("{:?}", event.payload));
        }
    }
    if site.is_none() || site == Some(D::Output) {
        for output in &tag.outputs {
            if output.visibility == OutputVisibility::Public {
                add(
                    &output.key,
                    C::Output,
                    format!(
                        "{} from {} ({:?})",
                        output.kind, output.source, output.usage
                    ),
                );
            }
        }
    }
    if site.is_none() || site == Some(D::Directive) {
        for directive in tag
            .directives
            .iter()
            .filter(|directive| BuiltinDirective::from_name(&directive.key).is_some())
        {
            add(
                &directive.key,
                C::Directive,
                format!("{}; owners: {:?}", directive.payload, directive.owners),
            );
        }
    }
}

fn nearest_context(index: &DocumentIndex, offset: usize) -> Option<SyntaxNode> {
    index.source().get(..offset)?;
    let mut node = index.parse.root();
    while let Some(child) = node
        .children()
        .filter(|node| covers(bytes(node.range()), offset))
        .last()
    {
        node = child;
    }
    Some(node)
}

fn parents(node: &SyntaxNode) -> impl Iterator<Item = &SyntaxNode> {
    std::iter::successors(Some(node), |node| node.parent())
}

fn node_directive(node: &SyntaxNode, kind: BuiltinDirective) -> Option<ast::DirectiveAttachment> {
    let matches = |directive: &ast::DirectiveAttachment| directive.builtin() == Some(kind);
    ast::children(node).find(matches).or_else(|| {
        ast::children::<ast::Directive>(&child(node, K::NodeBody)?)
            .filter_map(|directive| directive.attachment())
            .find(matches)
    })
}

fn directive_schema(node: &SyntaxNode) -> Option<&'static DirectiveSchema> {
    let key = key(node)?;
    AuthoringSchema::directive(trimmed(&key).0)
}

fn directive_available(
    schema: &DirectiveSchema,
    site: &SyntaxNode,
    catalog: &DescriptorCatalog,
    scope: &TagScope,
) -> bool {
    let owner = directive_owner(site);
    match schema.target {
        DirectiveTarget::Node | DirectiveTarget::Decorator => owner == Some("node"),
        DirectiveTarget::Container => {
            owner == Some("node")
                && ancestor(site, K::Node).and_then(name).is_some_and(|name| {
                    scope
                        .resolve(catalog, &name)
                        .ok()
                        .flatten()
                        .is_none_or(|tag| {
                            tag.package != "fret-data"
                                || AuthoringSchema::element_properties(&tag.key).is_none()
                                || AuthoringSchema::is_layout_container(&tag.key)
                        })
                })
        }
        DirectiveTarget::PortalNode => {
            owner == Some("node")
                && ancestor(site, K::Node)
                    .is_some_and(|node| node_directive(node, BuiltinDirective::Portal).is_some())
        }
        DirectiveTarget::Style => matches!(owner, Some("node" | "skin")),
        DirectiveTarget::VirtualSource => owner == Some("virtual_for"),
        DirectiveTarget::EagerFor => owner == Some("for"),
        DirectiveTarget::Keymap => owner == Some("keymap"),
        DirectiveTarget::Preview => owner == Some("module"),
        DirectiveTarget::Declaration => true,
    }
}

fn ungroup(value: ast::Expr) -> Option<ast::Expr> {
    let mut value = value;
    while let ast::Expr::Group(group) = value {
        value = group.expression()?;
    }
    Some(value)
}

fn dot_keyword(value: ast::Expr) -> Option<fret_syntax::SyntaxToken> {
    let ast::Expr::DotEnum(value) = ungroup(value)? else {
        return None;
    };
    value
        .arguments()
        .next()
        .is_none()
        .then(|| value.member())
        .flatten()
}

fn container_condition(node: &SyntaxNode, byte: usize) -> Option<&SyntaxNode> {
    let when = parents(node).find(|node| node.kind() == K::WhenBlock)?;
    let condition = ast::WhenBlock::cast(when.clone())?.condition()?;
    if !covers(bytes(condition.syntax().range()), byte) || when.parent()?.kind() != K::NodeBody {
        return None;
    }
    Some(when)
}

fn container_axes(node: &SyntaxNode) -> impl Iterator<Item = ContainerAxisKeyword> + '_ {
    parents(node)
        .filter(|node| node.kind() == K::Node)
        .scan(false, |portal, node| {
            if *portal {
                return None;
            }
            *portal = node_directive(node, BuiltinDirective::Portal).is_some();
            let axis = node_directive(node, BuiltinDirective::Container).and_then(|directive| {
                let arg = directive.payload()?.arguments().find(|arg| {
                    arg.key()
                        .and_then(|key| key.identifier())
                        .is_some_and(|key| key.text() == "axis")
                })?;
                ContainerAxisKeyword::from_name(dot_keyword(arg.value()?)?.text())
            });
            Some(axis)
        })
        .flatten()
}

fn container_field(node: &SyntaxNode) -> Option<ast::PostfixField> {
    let field = ast::PostfixField::cast(node.clone())?;
    let ast::Expr::Name(receiver) = field.receiver()? else {
        return None;
    };
    (name(receiver.syntax()).as_deref() == Some(QueryRoot::Container.prefix())).then_some(field)
}

fn query_hover(node: &SyntaxNode) -> Option<&'static QueryField> {
    if let Some(field) = container_field(node) {
        return AuthoringSchema::query_field(QueryRoot::Container, field.member()?.text());
    }
    let query = ast::Query::cast(node.clone())?.path()?;
    let mut head = query.head();
    let prefix = head.next()?;
    let mut segments = query.segments();
    let ast::TokenSegment::Field(field) = segments.next()? else {
        return None;
    };
    if head.next().is_some() || segments.next().is_some() {
        return None;
    }
    let root = match prefix.text() {
        "view" => QueryRoot::View,
        "env" => QueryRoot::Env,
        _ => return None,
    };
    AuthoringSchema::query_field(root, field.identifier()?.text())
}

fn list_start(node: &SyntaxNode, byte: usize, open: K, close: K) -> Option<usize> {
    let open = ast::token(node, open)?;
    if (open.range().end as usize) > byte
        || ast::token(node, close).is_some_and(|token| (token.range().start as usize) < byte)
    {
        return None;
    }
    Some(
        direct_tokens(node)
            .filter(|token| token.kind() == K::Comma && token.range().end as usize <= byte)
            .last()
            .unwrap_or(open)
            .range()
            .end as usize,
    )
}

fn value_span(value: Option<ast::Expr>, byte: usize, kinds: &[K]) -> Option<ByteSpan> {
    let Some(value) = value else {
        return Some(ByteSpan {
            start: byte,
            end: byte,
        });
    };
    let node = value.syntax();
    let span = bytes(trimmed(node).1);
    (covers(span, byte) && (span.start == span.end || kinds.contains(&node.kind()))).then_some(span)
}

fn anchor_list_completions(
    list: &ast::ListExpr,
    byte: usize,
    argument: &DirectiveArgument,
) -> Option<(ByteSpan, Vec<Completion>)> {
    let start = list_start(list.syntax(), byte, K::LBracket, K::RBracket)?;
    let mut active = None;
    let mut flags = 0;
    for item in list.items() {
        let ast::ListItem::Value(value) = item else {
            return None;
        };
        let span = bytes(trimmed(value.syntax()).1);
        if span.start >= start && span.start <= byte && active.is_none() {
            active = Some(ungroup(value)?);
        } else {
            flags = AnchorSizeKeyword::from_name(dot_keyword(value)?.text())?.combine(flags)?;
        }
    }
    let replace = value_span(active, byte, &[K::DotEnum])?;
    let items = argument
        .keywords
        .iter()
        .filter(|value| {
            AnchorSizeKeyword::from_name(value)
                .and_then(|value| value.combine(flags))
                .is_some()
        })
        .map(|value| argument_value(argument, format!(".{value}")))
        .collect();
    Some((replace, items))
}

fn argument_value(argument: &DirectiveArgument, label: String) -> Completion {
    Completion {
        label,
        kind: CompletionKind::Value,
        detail: format!("{}: {}", argument.name, argument.kind),
    }
}

impl DocumentIndex {
    /// Completes a built-in directive's arguments with the source replacement span and key suffix.
    pub fn directive_completions(
        &self,
        byte: usize,
        catalog: &DescriptorCatalog,
        scope: &TagScope,
    ) -> Option<(ByteSpan, Vec<Completion>, &'static str)> {
        let context = nearest_context(self, byte)?;
        let payload = parents(&context).find(|node| node.kind() == K::DirectivePayload)?;
        let attachment = payload.parent()?;
        let directive = directive_schema(attachment)?;
        if matches!(
            directive.target,
            DirectiveTarget::VirtualSource | DirectiveTarget::Declaration
        ) {
            return None;
        }
        let start = list_start(payload, byte, K::LParen, K::RParen)?;
        let payload = ast::DirectivePayload::cast(payload.clone())?;
        let current = payload.arguments().find(|arg| {
            let span = bytes(trimmed(arg.syntax()).1);
            span.start >= start && span.start <= byte
        });
        let key = current
            .as_ref()
            .and_then(ast::Arg::key)
            .and_then(|key| key.identifier());
        let colon = current
            .as_ref()
            .and_then(|arg| ast::token(arg.syntax(), K::Colon));
        let insertion = ByteSpan {
            start: byte,
            end: byte,
        };
        if !directive_available(directive, attachment, catalog, scope) {
            return Some((insertion, Vec::new(), ""));
        }
        let value = current.as_ref().and_then(ast::Arg::value);
        let previous = || {
            payload
                .arguments()
                .filter(|arg| (arg.syntax().range().end as usize) <= start)
        };
        let positional = key
            .is_none()
            .then(|| directive.positional(previous().filter(|arg| arg.key().is_none()).count()))
            .flatten();
        if let Some(argument) = positional.or_else(|| {
            let key = key.as_ref()?;
            (colon.as_ref()?.range().end as usize <= byte)
                .then(|| directive.argument(key.text()))
                .flatten()
        }) {
            let value = value.and_then(ungroup);
            if argument.keyword_list
                && let Some(ast::Expr::List(list)) = &value
            {
                let (span, items) = anchor_list_completions(list, byte, argument)?;
                return Some((span, items, ""));
            }
            let (span, items) = if argument.kind == "Handle" {
                let span = value_span(value, byte, &[K::Ref])?;
                let items = self
                    .symbols
                    .iter()
                    .filter(|symbol| {
                        symbol.kind == SymbolKind::Handle && covers(symbol.scope, byte)
                    })
                    .map(|symbol| argument_value(argument, format!("&{}", symbol.name)))
                    .collect();
                (span, items)
            } else if !argument.keywords.is_empty() || argument.example.is_some() {
                let span = value_span(value, byte, &[K::DotEnum])?;
                let items = argument
                    .keywords
                    .iter()
                    .map(|value| argument_value(argument, format!(".{value}")))
                    .chain(
                        argument
                            .example
                            .map(|example| argument_value(argument, example.into())),
                    )
                    .collect();
                (span, items)
            } else if argument.kind == "Bool" {
                let span = value_span(value, byte, &[K::NameExpr, K::LiteralExpr])?;
                let items = ["true", "false"]
                    .into_iter()
                    .map(|value| argument_value(argument, value.into()))
                    .collect();
                (span, items)
            } else {
                return None;
            };
            return Some((span, items, ""));
        }
        let replace = if let Some(key) = &key {
            bytes(key.range())
        } else {
            value_span(value, byte, &[K::NameExpr])?
        };
        if !covers(replace, byte) || previous().any(|arg| arg.value().is_none()) {
            return None;
        }
        let names = payload
            .arguments()
            .filter_map(|arg| arg.key()?.identifier())
            .filter(|key| bytes(key.range()) != replace)
            .collect::<Vec<_>>();
        let items = directive
            .arguments
            .iter()
            .filter(|arg| !arg.positional && names.iter().all(|key| key.text() != arg.name))
            .map(|arg| Completion {
                label: arg.name.into(),
                kind: CompletionKind::Property,
                detail: format!("{}: {}", arg.name, arg.kind),
            })
            .collect();
        Some((replace, items, if colon.is_some() { "" } else { ": " }))
    }

    /// Completes a container query in a node `when`, respecting the enclosing axes and portals.
    pub fn container_query_completions(
        &self,
        byte: usize,
    ) -> Option<(ByteSpan, Vec<&'static QueryField>)> {
        let context = nearest_context(self, byte)?;
        let when = container_condition(&context, byte)?;
        let axes: Vec<_> = container_axes(when).collect();
        let replace = if let Some(field) = parents(&context).find_map(container_field) {
            let dot = ast::token(field.syntax(), K::Dot)?;
            if byte < dot.range().end as usize {
                return None;
            }
            bytes(trimmed(field.syntax()).1)
        } else {
            let receiver = parents(&context).find(|node| node.kind() == K::NameExpr)?;
            let replace = bytes(trimmed(receiver).1);
            let prefix = self.source().get(replace.start..byte)?;
            if axes.is_empty()
                || prefix.is_empty()
                || !QueryRoot::Container.prefix().starts_with(prefix)
            {
                return None;
            }
            replace
        };
        let items = AuthoringSchema::QUERY_FIELDS
            .iter()
            .filter(|field| axes.iter().any(|axis| axis.covers(**field)))
            .collect();
        Some((replace, items))
    }

    fn authoring_hover(&self, byte: usize) -> Option<Hover> {
        let context = nearest_context(self, byte)?;
        for node in parents(&context) {
            if let Some(field) = query_hover(node) {
                let range = trimmed(node).1;
                if hits(bytes(range), byte) {
                    return Some(Hover {
                        span: self.span(range)?,
                        contents: query_field_docs(field),
                    });
                }
            }
            if matches!(node.kind(), K::DirectiveAttachment | K::DeclSuffix)
                && let Some(directive) = directive_schema(node)
            {
                let key = key(node)?;
                let range = trimmed(&key).1;
                let range =
                    fret_syntax::TextRange::new(ast::token(node, K::At)?.range().start, range.end);
                if hits(bytes(range), byte) {
                    return Some(Hover {
                        span: self.span(range)?,
                        contents: directive_docs(directive),
                    });
                }
                let payload = ast::child::<ast::DirectivePayload>(node)?;
                let mut positional = 0;
                for arg in payload.arguments() {
                    let argument = if let Some(key) = arg.key().and_then(|key| key.identifier()) {
                        let argument = directive.argument(key.text());
                        if hits(bytes(key.range()), byte)
                            && let Some(argument) = argument
                        {
                            return Some(Hover {
                                span: self.span(key.range())?,
                                contents: directive_argument_docs(argument),
                            });
                        }
                        argument
                    } else {
                        let argument = directive.positional(positional);
                        positional += 1;
                        argument
                    };
                    if let Some(argument) = argument
                        && let Some(value) = arg.value()
                        && covers(bytes(value.syntax().range()), byte)
                        && let Some(choice) = parents(&context)
                            .take_while(|node| node.kind() != K::Arg)
                            .find_map(|node| ast::DotEnum::cast(node.clone()))
                        && let Some(member) = choice.member()
                        && (argument.keywords.contains(&member.text())
                            || argument.aliases.contains(&member.text())
                            || argument.example.is_some())
                    {
                        let range = trimmed(choice.syntax()).1;
                        if hits(bytes(range), byte) {
                            return Some(Hover {
                                span: self.span(range)?,
                                contents: format!(
                                    "{}\n\n{}",
                                    directive_argument_docs(argument),
                                    directive.description
                                ),
                            });
                        }
                    }
                }
            }
        }
        None
    }

    /// Completes the version header or a built-in property value, with its replacement span.
    pub fn header_or_value_completions(
        &self,
        byte: usize,
        catalog: &DescriptorCatalog,
        scope: &TagScope,
    ) -> Option<(ByteSpan, Vec<Completion>)> {
        if self.parse().revision() != Some("1") {
            let span = fret_syntax::header_completion_range(self.source(), byte)?;
            return Some((
                bytes(span),
                vec![Completion {
                    label: "@fret(1)".into(),
                    kind: CompletionKind::Directive,
                    detail: "Fret language version".into(),
                }],
            ));
        }
        self.source().get(..byte)?;
        let context = nearest_context(self, byte)?;
        let site = std::iter::successors(Some(&context), |node| node.parent())
            .find(|node| matches!(node.kind(), K::Actual | K::Property))?;
        let binding = child(site, K::Binding);
        let value = binding.as_ref().unwrap_or(site);
        let colon = direct_tokens(value).find(|token| token.kind() == K::Colon)?;
        if byte < colon.range().end as usize
            || value.children_with_tokens().any(|item| {
                matches!(item, SyntaxElement::Token(token)
                if matches!(token.kind(), K::BlockComment | K::LineComment | K::DocComment)
                && (token.range().start as usize..token.range().end as usize).contains(&byte))
            })
        {
            return None;
        }

        let tag = if let Some(node) = ancestor(site, K::Node) {
            Some(scope.resolve(catalog, &name(node)?).ok()??)
        } else {
            None
        };
        let authoring_context = if [K::SkinBody, K::SkinLeafBody, K::ModOverride]
            .into_iter()
            .any(|kind| ancestor(site, kind).is_some())
        {
            PropertyAuthoringContext::Skin
        } else if ancestor(site, K::WhenBlock).is_some() {
            PropertyAuthoringContext::ConditionalNode
        } else {
            PropertyAuthoringContext::Node
        };
        let builtin = tag.filter(|tag| {
            crate::catalog::standard_catalog().get(&tag.package, &tag.key) == Some(*tag)
        });
        let property = key(site)?;
        let (property, _) = trimmed(&property);
        let keywords = property_keywords(
            builtin.map(|tag| tag.key.as_str()),
            property,
            authoring_context,
        )?;
        let insertion = ByteSpan {
            start: byte,
            end: byte,
        };
        let expression = value
            .children()
            .find(|node| node.kind() == K::ErrorNode || ast::Expr::cast(node.clone()).is_some());
        let span = match expression.as_ref().filter(|expr| !expr.range().is_empty()) {
            Some(expr) if expr.kind() == K::DotEnum && byte <= expr.range().end as usize => {
                bytes(expr.range())
            }
            Some(expr) if byte <= expr.range().start as usize => {
                return Some((insertion, Vec::new()));
            }
            Some(_) => return None,
            None => insertion,
        };
        Some((
            span,
            keywords
                .iter()
                .map(|keyword| Completion {
                    label: format!(".{keyword}"),
                    kind: CompletionKind::Value,
                    detail: format!("{property} keyword"),
                })
                .collect(),
        ))
    }
}

/// CST-context completion at a UTF-16 position. Recovered and missing nodes
/// contribute context but are never interpreted as newly authored declarations.
pub fn complete(
    index: &DocumentIndex,
    catalog: &DescriptorCatalog,
    scope: &TagScope,
    position: Position,
) -> Vec<Completion> {
    let Some(offset) = index.byte_offset(position) else {
        return Vec::new();
    };
    if let Some((span, mut items)) = index.header_or_value_completions(offset, catalog, scope) {
        let prefix = index.source().get(span.start..offset).unwrap_or_default();
        items.retain(|item| item.label.starts_with(prefix));
        return items;
    }
    if let Some((span, mut items, _)) = index.directive_completions(offset, catalog, scope) {
        let prefix = index.source().get(span.start..offset).unwrap_or_default();
        items.retain(|item| item.label.starts_with(prefix));
        return items;
    }
    if let Some((span, fields)) = index.container_query_completions(offset) {
        let prefix = index.source().get(span.start..offset).unwrap_or_default();
        return fields
            .into_iter()
            .filter_map(|field| {
                let label = format!("{}.{}", field.root.prefix(), field.name);
                label.starts_with(prefix).then(|| Completion {
                    label,
                    kind: CompletionKind::Property,
                    detail: field.type_name().into(),
                })
            })
            .collect();
    }
    use CompletionKind as C;
    use DescriptorSiteKind as D;
    let mut result = Vec::new();
    let sites = index.descriptor_sites(catalog, scope);
    let site = sites
        .iter()
        .filter(|site| site.kind != D::Tag && covers(site.context, offset))
        .min_by_key(|site| {
            (
                site.context.end - site.context.start,
                usize::from(!covers(bytes(site.range), offset)),
            )
        });
    let context = nearest_context(index, offset);
    let owner = site
        .map(|site| site.owner.clone())
        .filter(|owner| !owner.is_empty())
        .or_else(|| {
            context.as_ref().and_then(|node| {
                if node.kind() == K::Node {
                    name(node).or_else(|| parent_tag(node))
                } else {
                    parent_tag(node)
                }
            })
        });
    if let Some(owner) = owner.as_deref()
        && let Ok(Some(tag)) = scope.resolve(catalog, owner)
    {
        complete_tag_members(&mut result, tag, site.map(|site| site.kind));
    }
    // A partially typed property may be parsed as a node head, and a missing
    // directive argument may have no SurfaceKey yet. Offer the enclosing control
    // table as well, taking context exclusively from the recovering tree.
    if let Some(node) = &context {
        for parent in std::iter::successors(Some(node), |node| node.parent())
            .filter(|node| node.kind() == K::Node)
        {
            if let Some(owner) = name(parent)
                && let Ok(Some(tag)) = scope.resolve(catalog, &owner)
            {
                complete_tag_members(&mut result, tag, None);
            }
        }
    }
    for tag in catalog.iter() {
        if scope
            .resolve(catalog, &tag.key)
            .ok()
            .flatten()
            .is_some_and(|resolved| resolved.package == tag.package)
        {
            result.push(Completion {
                label: tag.key.clone(),
                kind: C::Tag,
                detail: format!("{} (contract {})", tag.package, tag.contract),
            });
        }
        for (alias, package) in &scope.aliases {
            if package == &tag.package {
                result.push(Completion {
                    label: format!("{alias}::{}", tag.key),
                    kind: C::Tag,
                    detail: format!("{} (contract {})", tag.package, tag.contract),
                });
            }
        }
    }
    let attachment = context
        .as_ref()
        .and_then(|node| parents(node).find(|node| node.kind() == K::DirectiveAttachment));
    for directive in AuthoringSchema::DIRECTIVE_SCHEMAS
        .iter()
        .filter(|directive| {
            attachment.is_none_or(|site| directive_available(directive, site, catalog, scope))
        })
    {
        result.push(Completion {
            label: directive.name.to_owned(),
            kind: C::Directive,
            detail: directive_signature(directive),
        });
    }
    for symbol in index
        .symbols
        .iter()
        .filter(|symbol| covers(symbol.scope, offset))
    {
        result.push(Completion {
            label: symbol.name.clone(),
            kind: C::Symbol(symbol.kind),
            detail: format!("{:?}", symbol.kind),
        });
    }
    if context
        .as_ref()
        .is_some_and(|node| node.kind() == K::WhenBlock || ancestor(node, K::WhenBlock).is_some())
    {
        for pseudo in [
            "hover",
            "pressed",
            "focused",
            "focus_visible",
            "disabled",
            "readonly",
            "rtl",
            "selected",
            "checked",
            "indeterminate",
            "open",
            "active",
            "dragging",
            "drop_target",
            "invalid",
        ] {
            result.push(Completion {
                label: format!(".{pseudo}"),
                kind: C::Property,
                detail: "Visual pseudo-state".into(),
            });
        }
    }
    let mut unique = BTreeMap::new();
    for completion in result {
        unique
            .entry((completion.label.clone(), completion.kind))
            .or_insert(completion);
    }
    unique.into_values().collect()
}

pub(crate) fn member_detail(tag: &TagDescriptor, site: &DescriptorSite) -> Option<String> {
    use DescriptorSiteKind as D;
    match site.kind {
        D::Tag => Some(format!(
            "{}::{} (contract {})\nFocus: {}\nDigest: {}",
            tag.package,
            tag.key,
            tag.contract,
            tag.focus.owner,
            tag.try_digest().unwrap_or_else(|error| error.to_string())
        )),
        D::Property => canonical_descriptor_property(tag, &site.name).map(|prop| {
            let mut text = format!(
                "{}: {}{}\nBindings: {:?}",
                prop.key,
                prop.kind,
                if prop.nullable { "?" } else { "" },
                prop.modes
            );
            if let Some(port) = tag.ports.iter().find(|port| port.property == prop.key) {
                text.push_str(&format!(
                    "\n{:?} port {} (commit: {:?})",
                    port.phase, port.id, port.commit
                ));
            }
            text
        }),
        D::Part => tag
            .parts
            .iter()
            .find(|part| part.id == site.name)
            .map(|part| {
                format!(
                    "Part {} ({:?}; min {}, max {:?})",
                    part.id, part.placement, part.min, part.max
                )
            }),
        D::PublicPart => tag
            .public_parts
            .iter()
            .find(|part| part.key == site.name)
            .map(|part| {
                format!(
                    "Public part {} → {} ({:?})",
                    part.key, part.part, part.cardinality
                )
            }),
        D::Event => tag
            .events
            .iter()
            .find(|event| event.key == site.name)
            .map(|event| {
                format!(
                    "Event {} from {}: {:?}",
                    event.key, event.owner, event.payload
                )
            }),
        D::Output => tag
            .outputs
            .iter()
            .find(|output| output.key == site.name && output.visibility == OutputVisibility::Public)
            .map(|output| {
                format!(
                    "Output {}: {} from {} ({:?})",
                    output.key, output.kind, output.source, output.usage
                )
            }),
        D::Directive => tag
            .directives
            .iter()
            .find(|directive| directive.key == site.name)
            .map(|directive| {
                format!(
                    "@{}({})\nOwners: {:?}",
                    directive.key, directive.payload, directive.owners
                )
            }),
    }
}

/// Hover over an authored CST token or descriptor member, including in a damaged document.
pub fn hover(
    index: &DocumentIndex,
    catalog: &DescriptorCatalog,
    scope: &TagScope,
    position: Position,
) -> Option<Hover> {
    hover_projection(
        &Projection {
            index,
            imports: Default::default(),
        },
        &[],
        catalog,
        scope,
        position,
    )
}

/// Hover with the same visible template and descriptor projection used by diagnostics.
pub fn hover_projection(
    projection: &Projection<'_>,
    documents: &[Projection<'_>],
    catalog: &DescriptorCatalog,
    scope: &TagScope,
    position: Position,
) -> Option<Hover> {
    let index = projection.index;
    let offset = index.byte_offset(position)?;
    if let Some(hover) = index.authoring_hover(offset) {
        return Some(hover);
    }
    if let Some(symbol) = index
        .symbols
        .iter()
        .find(|symbol| hits(symbol.span.bytes, offset))
    {
        if symbol.kind == SymbolKind::SelectiveAlias
            && let Some(item) = index.imported_item(symbol.span.bytes, |from, path| {
                super::projection::imported_document(projection, documents, from, path)
            })
        {
            return Some(Hover {
                span: symbol.span,
                contents: symbol_detail(item.declaration.symbol()),
            });
        }
        return Some(Hover {
            span: symbol.span,
            contents: if symbol.kind == SymbolKind::Template {
                resolve_projected_tag(projection, documents, catalog, scope, &symbol.name, offset)
                    .err()
                    .map_or_else(|| symbol_detail(symbol), |error| error.message)
            } else {
                symbol_detail(symbol)
            },
        });
    }
    for site in index
        .descriptor_sites(catalog, scope)
        .iter()
        .filter(|site| hits(bytes(site.range), offset))
    {
        let contents =
            match resolve_projected_tag(projection, documents, catalog, scope, &site.owner, offset)
            {
                Ok(Some(ProjectedTag::Descriptor(tag))) => member_detail(tag, site),
                Ok(Some(ProjectedTag::Template { index, symbol }))
                    if site.kind == DescriptorSiteKind::Tag =>
                {
                    Some(symbol_detail(&index.symbols()[symbol]))
                }
                Err(error) if site.kind == DescriptorSiteKind::Tag => Some(error.message),
                _ => None,
            };
        if let Some(contents) = contents {
            return Some(Hover {
                span: index.span(site.range)?,
                contents,
            });
        }
        if site.kind == DescriptorSiteKind::Directive
            && BuiltinDirective::from_name(&site.name).is_some()
        {
            return Some(Hover {
                span: index.span(site.range)?,
                contents: directive_docs(AuthoringSchema::directive(&site.name)?),
            });
        }
    }
    for reference in index
        .references
        .iter()
        .filter(|reference| hits(reference.span.bytes, offset))
    {
        if let Ok(Some((site, _))) = index.resolve_reference(reference, |from, path| {
            super::projection::imported_document(projection, documents, from, path)
        }) {
            return Some(Hover {
                span: reference.span,
                contents: symbol_detail(site.symbol()),
            });
        }
    }
    None
}

fn symbol_detail(symbol: &Symbol) -> String {
    let mut text = format!("{:?} {}", symbol.kind, symbol.name);
    if let Some(deprecation) = &symbol.deprecation {
        text.push_str("\n\n");
        text.push_str(&deprecation.markdown());
    }
    if let Some(docs) = &symbol.documentation {
        text.push_str("\n\n");
        text.push_str(docs);
    }
    text
}

impl DocumentIndex {
    /// Forward missing inputs and exported parts of the selected child component.
    /// With the cursor on the wrapper header, require a single direct component call.
    pub fn wrapper_forwarding_edit<'a>(
        &'a self,
        byte: usize,
        resolve: impl Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
    ) -> Option<TextEdit> {
        if !self.parse().is_ok() {
            return None;
        }
        let wrapper = self
            .parse()
            .root()
            .children()
            .filter_map(ast::Component::cast)
            .find(|c| hits(bytes(c.syntax().range()), byte))?;
        let mut calls = wrapper
            .syntax()
            .descendants()
            .filter_map(ast::Node::cast)
            .filter_map(|call| {
                let tag = bytes(call.name()?.syntax().range());
                let reference = self
                    .references()
                    .iter()
                    .find(|r| r.kind == ReferenceKind::Node && covers(tag, r.span.bytes.start))?;
                let (origin, _) = self.resolve_reference(reference, &resolve).ok()??;
                let inner = ast::Component::cast(origin.syntax()?)?;
                if origin.index.uri() == self.uri()
                    && inner.syntax().range() == wrapper.syntax().range()
                {
                    return None;
                }
                Some((call, inner))
            })
            .collect::<Vec<_>>();
        let (call, inner) = if calls.len() == 1 {
            calls.pop()?
        } else {
            calls
                .into_iter()
                .filter(|(c, _)| hits(bytes(c.syntax().range()), byte))
                .min_by_key(|(c, _)| c.syntax().text().len())?
        };
        if inner.type_params().is_some() {
            return None;
        }
        forwarding_edit(self.source(), wrapper, call, inner)
    }
}

fn exported_parts(component: &ast::Component) -> impl Iterator<Item = String> + '_ {
    component.syntax().descendants().filter_map(|node| {
        let part = if let Some(spec) = ast::PartSpec::cast(node.clone()) {
            if !spec.is_exported() {
                return None;
            }
            spec.name()?
        } else {
            ast::ExportPart::cast(node)?.name()?
        };
        Some(part.syntax().text().to_owned())
    })
}

fn forwarding_edit(
    source: &str,
    wrapper: ast::Component,
    call: ast::Node,
    inner: ast::Component,
) -> Option<TextEdit> {
    use ast::ParamMode;
    use std::collections::BTreeSet;
    let mut declarations = Vec::new();
    let mut actuals = Vec::new();
    let params = wrapper.parameters()?;
    let arguments = call.actuals();
    // Inserting named actuals before positional arguments would change their meaning.
    if arguments
        .iter()
        .flat_map(ast::Actuals::arguments)
        .any(|a| a.key().is_none())
    {
        return None;
    }
    for param in inner.parameters()?.parameters() {
        let op = match param.mode() {
            ParamMode::Input => ": ",
            ParamMode::Inout => " <=>? ",
            ParamMode::RequiredInout => " <=> ",
            ParamMode::RootProps => continue,
        };
        let key = param.name()?.syntax().text().to_owned();
        if arguments
            .iter()
            .flat_map(ast::Actuals::arguments)
            .any(|a| a.key().is_some_and(|k| k.syntax().text() == key))
        {
            continue;
        }
        if let Some(existing) = params
            .parameters()
            .find(|p| p.name().is_some_and(|n| n.syntax().text() == key))
        {
            if existing.type_expr()?.syntax().text() != param.type_expr()?.syntax().text()
                || existing.mode() != param.mode()
            {
                continue;
            }
        } else {
            declarations.push(param.syntax().text().to_owned());
        }
        actuals.push(format!("{key}{op}{key}"));
    }
    let mut taken: BTreeSet<_> = exported_parts(&wrapper).collect();
    for part in call.parts() {
        taken.extend(part.inner_part().map(|p| p.syntax().text().to_owned()));
    }
    for part in call
        .items()
        .filter_map(|item| ast::ExportPart::cast(item.syntax().clone()))
    {
        taken.extend(part.inner_part().map(|p| p.syntax().text().to_owned()));
    }
    let parts = exported_parts(&inner)
        .filter(|name| taken.insert(name.clone()))
        .map(|name| format!("export part {name} = {name}\n"))
        .collect::<String>();
    if actuals.is_empty() && parts.is_empty() {
        return None;
    }
    let ByteSpan { start, end } = bytes(wrapper.syntax().range());
    let mut replacement = source.get(start..end)?.to_owned();
    // Insert from the end so all offsets refer to the original document revision.
    if !parts.is_empty() {
        if let Some(body) = call.body() {
            replacement.insert_str(
                body.syntax().range().start as usize + 1 - start,
                &format!("\n{parts}"),
            );
        } else {
            replacement.insert_str(
                call.syntax().range().end as usize - start,
                &format!(" {{\n{parts}}}"),
            );
        }
    }
    if !actuals.is_empty() {
        let joined = actuals.join(", ");
        if let Some(args) = arguments {
            replacement.insert_str(
                args.syntax().range().start as usize + 1 - start,
                &format!("{joined}, "),
            );
        } else {
            let after = call
                .reference()
                .map_or(call.name()?.syntax().range().end, |r| {
                    r.syntax().range().end
                });
            replacement.insert_str(after as usize - start, &format!("({joined})"));
        }
    }
    if !declarations.is_empty() {
        replacement.insert_str(
            params.syntax().range().start as usize + 1 - start,
            &format!("{}, ", declarations.join(", ")),
        );
    }
    let formatted = fret_compiler::format_source(&format!("@fret(1)\n{replacement}\n")).ok()?;
    let mut replacement = formatted.strip_prefix("@fret(1)")?.trim().to_owned();
    if source.contains("\r\n") {
        replacement = replacement.replace('\n', "\r\n");
    }
    Some(TextEdit {
        start,
        end,
        replacement,
    })
}
