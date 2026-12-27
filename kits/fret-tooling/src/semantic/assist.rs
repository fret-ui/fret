use std::collections::BTreeMap;

use fret_compiler::contract::{
    AnchorSizeKeyword, AuthoringSchema, CONTROLLER_KEYWORDS, ContainerAxisKeyword,
    DirectiveArgument, DirectiveSchema, DirectiveTarget, PRELUDE_ENUMS, PropertyAuthoringContext,
    QueryField, QueryRoot, property_keywords,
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
        builtin_property_docs, directive_argument_docs, directive_docs, directive_keywords,
        directive_signature, query_field_docs, source_key,
    },
    project_docs::payload_signature,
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
        K::Actuals | K::Node | K::NodeBody => Some("node"),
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
                K::On | K::ExportOn => {
                    let event = if let Some(forward) = ast::ExportOn::cast(node.clone()) {
                        forward.inner_event().map(|key| key.syntax().clone())
                    } else {
                        child(&node, K::EventKey)
                    };
                    if let (Some(event), Some(owner)) = (event, parent_tag(&node)) {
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
                                    .filter(|(_, tag)| tag.package != "fret-base")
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

fn directive_completion(directive: &DirectiveSchema) -> Completion {
    Completion {
        label: format!("@{}", directive.name),
        kind: CompletionKind::Directive,
        detail: directive_signature(directive),
    }
}

fn directive_available(
    schema: &DirectiveSchema,
    site: &SyntaxNode,
    catalog: &DescriptorCatalog,
    scope: &TagScope,
) -> bool {
    let owner = directive_owner(site);
    let position = parents(site)
        .skip(1)
        .find(|node| node.kind() != K::Directive)
        .map(SyntaxNode::kind);
    if (position == Some(K::Actuals) && !matches!(schema.name, "scroll_scope" | "flip"))
        || (position == Some(K::NodeBody) && schema.name == "flip")
    {
        return false;
    }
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

// Mirror BuiltinProp::allows_scroll_progress. Mixed layout/paint properties
// (e.g. border) and visibility may change geometry and are deliberately absent.
fn scroll_property(node: &SyntaxNode) -> bool {
    key(node).is_some_and(|key| {
        matches!(
            trimmed(&key).0,
            "color"
                | "bg"
                | "bg_clip"
                | "bg_image"
                | "outline"
                | "opacity"
                | "pixel_snap"
                | "tint"
                | "border_color"
                | "border_gradient"
                | "corner_smoothing"
                | "border_start_color"
                | "border_end_color"
                | "border_left_color"
                | "border_right_color"
                | "border_top_color"
                | "border_bottom_color"
                | "border_style"
                | "radius"
                | "radius_top_start"
                | "radius_top_end"
                | "radius_bottom_start"
                | "radius_bottom_end"
                | "cursor"
                | "fill"
                | "fit"
                | "sampling"
                | "stroke_width"
                | "fill_rule"
                | "stroke_linecap"
                | "stroke_linejoin"
                | "backdrop_blur"
                | "filter_blur"
                | "drop_shadow"
                | "mask"
                | "backdrop_saturation"
                | "box_shadow"
                | "clip_path"
                | "blend_mode"
                | "isolation"
                | "color_matrix"
                | "filter"
                | "transform"
                | "x"
                | "y"
                | "translate_x"
                | "translate_y"
                | "rotate"
                | "scale"
                | "scale_x"
                | "scale_y"
                | "pivot"
                | "origin_x"
                | "origin_y"
                | "mirror_rtl"
        )
    })
}

fn scroll_context(field: &SyntaxNode) -> bool {
    for node in parents(field) {
        match node.kind() {
            K::Actual | K::Property => return scroll_property(node),
            K::WhenBlock => {
                return node
                    .children()
                    .filter(|child| child.kind() == K::Property)
                    .all(|property| scroll_property(&property));
            }
            K::DirectiveAttachment => {
                return directive_schema(node).is_some_and(|d| d.name == "material")
                    && parents(field).any(|arg| {
                        arg.kind() == K::Arg && key(arg).is_some_and(|k| trimmed(&k).0 == "params")
                    });
            }
            _ => {}
        }
    }
    false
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

fn local_query_field(node: &SyntaxNode, root: QueryRoot) -> Option<ast::PostfixField> {
    let field = ast::PostfixField::cast(node.clone())?;
    let ast::Expr::Name(receiver) = field.receiver()? else {
        return None;
    };
    (name(receiver.syntax()).as_deref() == Some(root.prefix())).then_some(field)
}

fn query_hover(node: &SyntaxNode) -> Option<&'static QueryField> {
    for root in [QueryRoot::Container, QueryRoot::Scroll] {
        if let Some(field) = local_query_field(node, root) {
            return AuthoringSchema::query_field(root, field.member()?.text());
        }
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
    /// Completes a built-in directive name or argument with its replacement span and suffix.
    pub fn directive_completions(
        &self,
        byte: usize,
        catalog: &DescriptorCatalog,
        scope: &TagScope,
    ) -> Option<(ByteSpan, Vec<Completion>, &'static str)> {
        let context = nearest_context(self, byte)?;
        // A partial name in a property list is recovered as an Actual, not
        // a DirectiveAttachment, until the parser recognizes the spelling.
        if parents(&context).any(|node| node.kind() == K::Actuals) {
            let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
            let prefix = self.source()[..byte].trim_end_matches(ident);
            if let Some(before) = prefix.strip_suffix('@')
                && before.trim_end().ends_with(['(', ','])
                && let Some(actuals) = parents(&context).find(|node| node.kind() == K::Actuals)
                && let Some(parent) = actuals.parent().filter(|node| node.kind() == K::Node)
            {
                let span = ByteSpan {
                    start: before.len(),
                    end: self.source().len()
                        - self.source()[byte..].trim_start_matches(ident).len(),
                };
                let items = AuthoringSchema::DIRECTIVE_SCHEMAS
                    .iter()
                    .filter(|d| matches!(d.name, "scroll_scope" | "flip"))
                    .filter(|d| {
                        d.target != DirectiveTarget::Container
                            || name(parent)
                                .is_some_and(|tag| AuthoringSchema::is_layout_container(&tag))
                    })
                    .map(directive_completion)
                    .collect();
                return Some((span, items, ""));
            }
        }
        let attachment = parents(&context).find(|node| node.kind() == K::DirectiveAttachment)?;
        let at = ast::token(attachment, K::At)?.range();
        let replace = ByteSpan {
            start: at.start as usize,
            end: key(attachment).map_or(at.end as usize, |name| bytes(trimmed(&name).1).end),
        };
        if covers(replace, byte) {
            let items = AuthoringSchema::DIRECTIVE_SCHEMAS
                .iter()
                .filter(|directive| directive_available(directive, attachment, catalog, scope))
                .map(directive_completion)
                .collect();
            return Some((replace, items, ""));
        }
        let payload = parents(&context).find(|node| node.kind() == K::DirectivePayload)?;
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
            } else if !directive_keywords(argument).is_empty() || argument.example.is_some() {
                let span = value_span(value, byte, &[K::DotEnum])?;
                let items = directive_keywords(argument)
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
        let replace = if let Some(field) =
            parents(&context).find_map(|node| local_query_field(node, QueryRoot::Container))
        {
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

    /// Completes the paint-only fields on the retained scroll namespace.
    pub fn scroll_query_completions(
        &self,
        byte: usize,
    ) -> Option<(ByteSpan, Vec<&'static QueryField>)> {
        let context = nearest_context(self, byte)?;
        let field =
            parents(&context).find_map(|node| local_query_field(node, QueryRoot::Scroll))?;
        let dot = ast::token(field.syntax(), K::Dot)?;
        if byte < dot.range().end as usize {
            return None;
        }
        let replace = bytes(trimmed(field.syntax()).1);
        if !scroll_context(field.syntax()) {
            return Some((replace, Vec::new()));
        }
        let items = AuthoringSchema::QUERY_FIELDS
            .iter()
            .filter(|field| field.root == QueryRoot::Scroll)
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
                                contents: directive_argument_docs(directive, argument),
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
                        && (directive_keywords(argument).contains(&member.text())
                            || argument.aliases.contains(&member.text())
                            || argument.example.is_some())
                    {
                        let range = trimmed(choice.syntax()).1;
                        if hits(bytes(range), byte) {
                            return Some(Hover {
                                span: self.span(range)?,
                                contents: format!(
                                    "{}\n\n{}",
                                    directive_argument_docs(directive, argument),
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
        let domain = CONTROLLER_KEYWORDS
            .iter()
            .find(|(key, cases)| *key == property && *cases == keywords)
            .and_then(|(_, cases)| PRELUDE_ENUMS.iter().find(|(_, values)| values == cases))
            .map(|(name, _)| *name);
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
                    detail: domain.map_or_else(|| format!("{property} keyword"), str::to_owned),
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
    if let Some((span, fields)) = index
        .scroll_query_completions(offset)
        .or_else(|| index.container_query_completions(offset))
    {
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
    if let Some((kind, owner)) = context
        .as_ref()
        .and_then(|node| grouped_forwarding_at(node, offset))
    {
        if let Some(component) = index
            .symbols()
            .iter()
            .find(|symbol| symbol.kind == SymbolKind::Template && symbol.name == owner)
        {
            result.extend(
                index
                    .symbols()
                    .iter()
                    .filter(|symbol| {
                        symbol.kind == kind && symbol.scope == component.declaration.bytes
                    })
                    .map(|symbol| Completion {
                        label: symbol.name.clone(),
                        kind: C::Symbol(kind),
                        detail: symbol_detail(symbol),
                    }),
            );
        } else if let Ok(Some(tag)) = scope.resolve(catalog, &owner) {
            let site = if kind == SymbolKind::Event {
                D::Event
            } else {
                D::PublicPart
            };
            complete_tag_members(&mut result, tag, Some(site));
        }
        let prefix = index.source()[..offset]
            .rsplit(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .next()
            .unwrap_or_default();
        result.retain(|candidate| candidate.label.starts_with(prefix));
        result.sort_unstable_by(|first, second| first.label.cmp(&second.label));
        result.dedup_by(|first, second| first.label == second.label);
        return result;
    }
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
            if let Some(docs) = builtin_property_docs(tag, &prop.key) {
                text.push_str("\n\n");
                text.push_str(docs);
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
    let imported = |from: &DocumentIndex, path: &str| {
        super::projection::imported_document(projection, documents, from, path)
    };
    if let Some(hover) = index.authoring_hover(offset) {
        return Some(hover);
    }
    if let Some(site) = index.declaration_at(offset) {
        let symbol = site.symbol();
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
                projected_symbol_detail(site, imported)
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
        if let Ok(Some((site, _))) = index.resolve_reference(reference, imported) {
            return Some(Hover {
                span: reference.span,
                contents: projected_symbol_detail(site, imported),
            });
        }
    }
    None
}

fn projected_symbol_detail<'a>(
    site: SymbolSite<'a>,
    imported: impl Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
) -> String {
    let symbol = site.symbol();
    let mut detail = symbol_detail(symbol);
    if symbol.kind == SymbolKind::Event
        && let Some((origin, event)) = site.event_source(&imported)
        && (origin.index.uri(), origin.id) != (site.index.uri(), site.id)
    {
        use std::fmt::Write as _;
        let _ = write!(
            detail,
            "\n\nForwards event {}({})",
            origin.symbol().name,
            payload_signature(event.payload())
        );
    }
    detail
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
                Some((call, origin.index, inner))
            })
            .collect::<Vec<_>>();
        let (call, inner_index, inner) = if calls.len() == 1 {
            calls.pop()?
        } else {
            calls
                .into_iter()
                .filter(|(c, _, _)| hits(bytes(c.syntax().range()), byte))
                .min_by_key(|(c, _, _)| c.syntax().text().len())?
        };
        if inner.type_params().is_some() {
            return None;
        }
        forwarding_edit(self, inner_index, &resolve, wrapper, call, inner)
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
        Some(part.syntax().text().trim().to_owned())
    })
}

fn all_part_names(component: &ast::Component) -> std::collections::BTreeSet<String> {
    component
        .syntax()
        .descendants()
        .filter_map(|node| {
            let part = if let Some(spec) = ast::PartSpec::cast(node.clone()) {
                spec.name()?
            } else {
                ast::ExportPart::cast(node)?.name()?
            };
            Some(part.syntax().text().trim().to_owned())
        })
        .collect()
}

fn is_builtin_type_name(name: &str) -> bool {
    PRELUDE_ENUMS.iter().any(|(ty, _)| *ty == name)
        || matches!(
            name,
            "Bool"
                | "Int"
                | "u64"
                | "Number"
                | "Ratio"
                | "RatioScale"
                | "Length"
                | "NonPercentLength"
                | "Angle"
                | "Duration"
                | "Color"
                | "Gradient"
                | "String"
                | "RichSpan"
                | "RichText"
                | "Size"
                | "TrackSize"
                | "List"
                | "Secret"
                | "VirtualAdapter"
                | "TextStyle"
                | "VirtualCell"
                | "RowKey"
                | "AssetRef"
                | "Icon"
                | "Image"
                | "Cue"
                | "Font"
                | "Cursor"
        )
}

fn is_builtin_fn_name(name: &str) -> bool {
    matches!(
        name,
        "secret"
            | "t"
            | "span"
            | "rich"
            | "input_prompt"
            | "asset"
            | "is_provided"
            | "fit_content"
            | "minmax"
            | "repeat"
            | "ratio"
            | "abs"
            | "round"
            | "floor"
            | "ceil"
            | "min"
            | "max"
            | "sin"
            | "cos"
            | "atan2"
            | "lerp"
            | "inverse_lerp"
            | "remap"
            | "clamp"
            | "fr"
            | "flex_fit"
            | "pct"
            | "linear_rgba"
            | "srgba"
            | "oklch"
            | "with_alpha"
            | "mix_color"
            | "linear_gradient"
            | "radial_gradient"
            | "conic_gradient"
            | "len"
    )
}

fn snake_slug(raw: &str) -> String {
    let base = raw.rsplit("::").next().unwrap_or(raw);
    let mut out = String::new();
    let mut prev_lower_or_digit = false;
    for ch in base.chars() {
        if ch.is_ascii_uppercase() {
            if prev_lower_or_digit && !out.ends_with('_') {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_lower_or_digit = false;
        } else if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            prev_lower_or_digit = ch.is_ascii_lowercase() || ch.is_ascii_digit();
        }
    }
    if out.is_empty()
        || !fret_syntax::is_value_name(&out)
        || out.starts_with(|c: char| c.is_ascii_digit())
    {
        "child".to_owned()
    } else {
        out
    }
}

fn pick_unique_name(
    base: &str,
    prefix: &str,
    disallowed: &std::collections::BTreeSet<String>,
) -> Option<String> {
    let prefixed = format!("{prefix}_{base}");
    if !disallowed.contains(&prefixed) && fret_syntax::is_value_name(&prefixed) {
        return Some(prefixed);
    }
    for suffix in 2..=128 {
        let candidate = format!("{base}_{suffix}");
        if !disallowed.contains(&candidate) && fret_syntax::is_value_name(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn same_symbol_namespace(a: SymbolKind, b: SymbolKind) -> bool {
    if a.is_type() && b.is_type() {
        return true;
    }
    if a.is_value() && b.is_value() {
        return true;
    }
    if matches!(a, SymbolKind::TokenSchema | SymbolKind::TokenAlias)
        && matches!(b, SymbolKind::TokenSchema | SymbolKind::TokenAlias)
    {
        return true;
    }
    a == b
}

fn wrapper_spelling_for<'a>(
    wrapper_index: &'a DocumentIndex,
    wrapper_imports: &[ImportedSymbol<'a>],
    target: SymbolSite<'a>,
    is_value_context: bool,
    wrapper_param_names: &std::collections::BTreeSet<String>,
) -> Option<String> {
    let target_key = (target.index.uri(), target.id);
    let target_kind = target.symbol().kind;
    let module_scope = ByteSpan {
        start: 0,
        end: wrapper_index.source().len(),
    };
    let unqualified_shadowed = |spelling: &str| {
        if spelling.contains("::") {
            return false;
        }
        if is_value_context && wrapper_param_names.contains(spelling) {
            return true;
        }
        wrapper_index.symbols().iter().enumerate().any(|(id, sym)| {
            sym.name == spelling
                && sym.scope == module_scope
                && same_symbol_namespace(sym.kind, target_kind)
                && (wrapper_index.uri(), id) != target_key
        })
    };

    if target.index.uri() == wrapper_index.uri() {
        let local_name = &target.symbol().name;
        if !unqualified_shadowed(local_name) {
            return Some(local_name.clone());
        }
    }

    let mut candidates: Vec<&str> = wrapper_imports
        .iter()
        .filter(|item| (item.declaration.index.uri(), item.declaration.id) == target_key)
        .map(|item| item.spelling.as_str())
        .filter(|spelling| {
            if unqualified_shadowed(spelling) {
                return false;
            }
            !wrapper_imports.iter().any(|other| {
                other.spelling == *spelling
                    && same_symbol_namespace(other.declaration.symbol().kind, target_kind)
                    && (other.declaration.index.uri(), other.declaration.id) != target_key
            })
        })
        .collect();
    candidates.sort_by_key(|spelling| (spelling.contains("::"), spelling.len(), *spelling));
    candidates.first().map(|s| (*s).to_owned())
}

fn canonical_type_key<'a>(
    index: &'a DocumentIndex,
    ty: &ast::TypeExpr,
    resolve: &impl Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
) -> Option<String> {
    let base_start = ty.syntax().range().start as usize;
    let mut edits = Vec::new();
    for node in ty.syntax().descendants() {
        if node.kind() != K::Name || node.parent().map(|p| p.kind()) != Some(K::TypeExpr) {
            continue;
        }
        let segments: Vec<_> = direct_tokens(&node)
            .filter(|token| token.kind() == K::Ident)
            .collect();
        let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
            return None;
        };
        let last_span = bytes(last.range());
        let reference = index
            .references()
            .iter()
            .find(|r| r.span.bytes == last_span && r.kind != ReferenceKind::ImportAlias);
        let token_key = if let Some(reference) = reference {
            match index.resolve_reference(reference, resolve).ok()? {
                Some((target, _)) => format!("sym:{}:{}", target.index.uri(), target.id),
                None if reference.qualifier.is_none() && is_builtin_type_name(&reference.name) => {
                    format!("builtin:{}", reference.name)
                }
                None => return None,
            }
        } else if segments.len() == 1 && is_builtin_type_name(last.text()) {
            format!("builtin:{}", last.text())
        } else {
            return None;
        };
        edits.push((
            first.range().start as usize - base_start,
            last.range().end as usize - base_start,
            token_key,
        ));
    }
    edits.sort_by_key(|(start, _, _)| *start);
    let mut text = ty.syntax().text().to_owned();
    for (start, end, replacement) in edits.into_iter().rev() {
        text.replace_range(start..end, &replacement);
    }
    Some(text.split_whitespace().collect())
}

struct ParamRewriteContext<'a, 'b, F> {
    wrapper_index: &'a DocumentIndex,
    wrapper_imports: &'b [ImportedSymbol<'a>],
    inner_index: &'a DocumentIndex,
    resolve: &'b F,
    inner_params_span: ByteSpan,
    forwarded_param_map: &'b std::collections::BTreeMap<String, String>,
    wrapper_param_names: &'b std::collections::BTreeSet<String>,
}

fn rewrite_param_fragment<'a, F>(
    ctx: &ParamRewriteContext<'a, '_, F>,
    fragment: &fret_syntax::SyntaxNode,
) -> Option<String>
where
    F: Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
{
    let wrapper_index = ctx.wrapper_index;
    let wrapper_imports = ctx.wrapper_imports;
    let inner_index = ctx.inner_index;
    let resolve = ctx.resolve;
    let inner_params_span = ctx.inner_params_span;
    let forwarded_param_map = ctx.forwarded_param_map;
    let wrapper_param_names = ctx.wrapper_param_names;
    let base_start = fragment.range().start as usize;
    let module_scope = ByteSpan {
        start: 0,
        end: wrapper_index.source().len(),
    };
    let wrapper_shadows_builtin = |name: &str, is_type: bool| {
        let local = wrapper_index.symbols().iter().any(|sym| {
            sym.name == name
                && sym.scope == module_scope
                && if is_type {
                    sym.kind.is_type()
                } else {
                    sym.kind == SymbolKind::Function
                }
        });
        let imported = wrapper_imports.iter().any(|item| {
            item.spelling == name
                && if is_type {
                    item.declaration.symbol().kind.is_type()
                } else {
                    item.declaration.symbol().kind == SymbolKind::Function
                }
        });
        local || imported
    };

    let mut edits: Vec<(usize, usize, String)> = Vec::new();
    for node in fragment.descendants() {
        if node.kind() == K::Ref {
            return None;
        }
        if node.kind() == K::TokenPath {
            let path = ast::TokenPath::cast(node)?;
            let head: Vec<_> = path.head().collect();
            let (Some(first), Some(last)) = (head.first(), head.last()) else {
                return None;
            };
            let last_span = bytes(last.range());
            let reference = inner_index
                .references()
                .iter()
                .find(|r| r.kind == ReferenceKind::TokenRoot && r.span.bytes == last_span)?;
            if reference.qualifier.is_none() && matches!(reference.name.as_str(), "env" | "view") {
                continue;
            }
            let (target, _) = inner_index.resolve_reference(reference, resolve).ok()??;
            let spelling = wrapper_spelling_for(
                wrapper_index,
                wrapper_imports,
                target,
                false,
                wrapper_param_names,
            )?;
            edits.push((
                first.range().start as usize - base_start,
                last.range().end as usize - base_start,
                spelling,
            ));
            continue;
        }
        if node.kind() != K::Name {
            continue;
        }
        let Some(parent_kind) = node.parent().map(|p| p.kind()) else {
            continue;
        };
        if !matches!(
            parent_kind,
            K::TypeExpr | K::NameExpr | K::CallExpr | K::VariantName
        ) {
            continue;
        }
        let segments: Vec<_> = direct_tokens(&node)
            .filter(|token| token.kind() == K::Ident)
            .collect();
        let (Some(first), Some(last)) = (segments.first(), segments.last()) else {
            return None;
        };
        if segments.len() >= 2
            && let Some(prev) = segments.get(segments.len() - 2)
            && let Some(tq_ref) = inner_index.references().iter().find(|r| {
                r.kind == ReferenceKind::TypeQualifier && r.span.bytes == bytes(prev.range())
            })
        {
            let (target, _) = inner_index.resolve_reference(tq_ref, resolve).ok()??;
            let spelling = wrapper_spelling_for(
                wrapper_index,
                wrapper_imports,
                target,
                false,
                wrapper_param_names,
            )?;
            edits.push((
                first.range().start as usize - base_start,
                prev.range().end as usize - base_start,
                spelling,
            ));
            continue;
        }

        let last_span = bytes(last.range());
        let leaf_ref = inner_index
            .references()
            .iter()
            .find(|r| r.span.bytes == last_span && r.kind != ReferenceKind::ImportAlias);
        let Some(leaf_ref) = leaf_ref else {
            if segments.len() == 1
                && ((parent_kind == K::TypeExpr
                    && is_builtin_type_name(last.text())
                    && !wrapper_shadows_builtin(last.text(), true))
                    || (parent_kind == K::CallExpr
                        && is_builtin_fn_name(last.text())
                        && !wrapper_shadows_builtin(last.text(), false)))
            {
                continue;
            }
            return None;
        };
        match inner_index.resolve_reference(leaf_ref, resolve).ok()? {
            Some((target, _)) => {
                let spelling = if target.index.uri() == inner_index.uri()
                    && target.symbol().kind == SymbolKind::Param
                    && covers(inner_params_span, target.symbol().span.bytes.start)
                {
                    forwarded_param_map.get(&target.symbol().name)?.clone()
                } else {
                    wrapper_spelling_for(
                        wrapper_index,
                        wrapper_imports,
                        target,
                        parent_kind != K::TypeExpr,
                        wrapper_param_names,
                    )?
                };
                edits.push((
                    first.range().start as usize - base_start,
                    last.range().end as usize - base_start,
                    spelling,
                ));
            }
            None => {
                let is_safe_builtin = leaf_ref.qualifier.is_none()
                    && ((leaf_ref.kind == ReferenceKind::Type
                        && is_builtin_type_name(&leaf_ref.name)
                        && !wrapper_shadows_builtin(&leaf_ref.name, true))
                        || (leaf_ref.kind == ReferenceKind::Call
                            && is_builtin_fn_name(&leaf_ref.name)
                            && !wrapper_shadows_builtin(&leaf_ref.name, false)));
                if !is_safe_builtin {
                    return None;
                }
            }
        }
    }
    edits.sort_by_key(|(start, _, _)| *start);
    for pair in edits.windows(2) {
        if pair[0].1 > pair[1].0 {
            return None;
        }
    }
    let mut text = fragment.text().to_owned();
    for (start, end, replacement) in edits.into_iter().rev() {
        text.replace_range(start..end, &replacement);
    }
    Some(text)
}

fn collect_skin_parts<'a>(
    index: &'a DocumentIndex,
    skin: &ast::Skin,
    resolve: &impl Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
    visited: &mut std::collections::BTreeSet<(&'a str, u32)>,
    parts: &mut std::collections::BTreeSet<String>,
) {
    if !visited.insert((index.uri(), skin.syntax().range().start)) {
        return;
    }
    let Some(body) = skin.body() else {
        return;
    };
    for item in body.items() {
        if let Some(part) = ast::PartSkin::cast(item.syntax().clone())
            && let Some(key) = part.key().and_then(|k| k.identifier())
        {
            parts.insert(key.text().to_owned());
        } else if let Some(spread) = ast::SkinSpread::cast(item.syntax().clone())
            && let Some(target_name) = spread.name()
            && let Some(last) = direct_tokens(target_name.syntax())
                .filter(|t| t.kind() == K::Ident)
                .last()
            && let Some(reference) = index
                .references()
                .iter()
                .find(|r| r.kind == ReferenceKind::Skin && r.span.bytes == bytes(last.range()))
            && let Ok(Some((origin, _))) = index.resolve_reference(reference, resolve)
            && let Some(base_skin) = origin.syntax().and_then(ast::Skin::cast)
        {
            collect_skin_parts(origin.index, &base_skin, resolve, visited, parts);
        }
    }
}

fn ancestor_skin_parts<'a>(
    wrapper_index: &'a DocumentIndex,
    wrapper: &ast::Component,
    call: &ast::Node,
    resolve: &impl Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
) -> std::collections::BTreeSet<String> {
    let mut parts = std::collections::BTreeSet::new();
    let mut visited = std::collections::BTreeSet::new();
    let wrapper_range = wrapper.syntax().range();
    for ancestor in std::iter::successors(call.syntax().parent(), |p| p.parent()) {
        if ancestor.range() == wrapper_range {
            break;
        }
        let Some(node) = ast::Node::cast(ancestor.clone()) else {
            continue;
        };
        let Some(skin_actual) = node
            .actuals()
            .iter()
            .flat_map(ast::Actuals::arguments)
            .find(|arg| {
                arg.key()
                    .and_then(|k| k.identifier())
                    .is_some_and(|id| id.text() == "skin")
            })
        else {
            continue;
        };
        let Some(expr) = skin_actual
            .binding()
            .and_then(|b| b.expression())
            .or_else(|| skin_actual.expression())
        else {
            continue;
        };
        let mut pending = vec![expr];
        while let Some(current) = pending.pop() {
            let mut cur = current;
            while let ast::Expr::Group(ref group) = cur {
                let Some(inner) = group.expression() else {
                    break;
                };
                cur = inner;
            }
            let skin_name = match cur {
                ast::Expr::Name(v) => v.name(),
                ast::Expr::Call(v) => v.name(),
                ast::Expr::List(list) => {
                    for item in list.items() {
                        match item {
                            ast::ListItem::Value(v) => pending.push(v),
                            ast::ListItem::Spread(s) => pending.extend(s.value()),
                        }
                    }
                    None
                }
                ast::Expr::Ternary(t) => {
                    pending.extend(t.operands().skip(1));
                    None
                }
                ast::Expr::Match(m) => {
                    pending.extend(m.arms().filter_map(|arm| arm.value()));
                    None
                }
                ast::Expr::Binary(b) if b.operator().is_some_and(|op| op.kind() == K::Coalesce) => {
                    pending.extend(b.operands());
                    None
                }
                _ => None,
            };
            if let Some(skin_name) = skin_name
                && let Some(last) = direct_tokens(skin_name.syntax())
                    .filter(|t| t.kind() == K::Ident)
                    .last()
                && let Some(reference) = wrapper_index.references().iter().find(|r| {
                    r.span.bytes == bytes(last.range()) && r.kind != ReferenceKind::ImportAlias
                })
                && let Ok(Some((origin, _))) = wrapper_index.resolve_reference(reference, resolve)
                && let Some(skin) = origin.syntax().and_then(ast::Skin::cast)
            {
                collect_skin_parts(origin.index, &skin, resolve, &mut visited, &mut parts);
            }
        }
    }
    parts
}

fn forwarding_edit<'a>(
    wrapper_index: &'a DocumentIndex,
    inner_index: &'a DocumentIndex,
    resolve: &impl Fn(&DocumentIndex, &str) -> Option<&'a DocumentIndex>,
    wrapper: ast::Component,
    call: ast::Node,
    inner: ast::Component,
) -> Option<TextEdit> {
    use ast::ParamMode;
    use std::collections::{BTreeMap, BTreeSet};

    let source = wrapper_index.source();
    let mut declarations = Vec::new();
    let mut actuals = Vec::new();
    let params = wrapper.parameters()?;
    let inner_params = inner.parameters()?;
    let inner_params_span = bytes(inner_params.syntax().range());
    let arguments = call.actuals();
    // Inserting named actuals before positional arguments would change their meaning.
    if arguments
        .iter()
        .flat_map(ast::Actuals::arguments)
        .any(|a| a.key().is_none())
    {
        return None;
    }

    let wrapper_start = wrapper.syntax().range().start as usize;
    let wrapper_span = bytes(wrapper.syntax().range());
    let call_offset = call.syntax().range().start as usize;
    let wrapper_imports = wrapper_index.imported_symbols(wrapper_start, resolve);

    let existing_params: Vec<_> = params.parameters().collect();
    let mut wrapper_param_names: BTreeSet<String> = existing_params
        .iter()
        .filter_map(|p| p.name().map(|n| n.syntax().text().trim().to_owned()))
        .collect();

    let shadowed_at_call: BTreeSet<String> = wrapper_index
        .symbols()
        .iter()
        .filter(|symbol| {
            covers(wrapper_span, symbol.span.bytes.start)
                && covers(symbol.scope, call_offset)
                && matches!(
                    symbol.kind,
                    SymbolKind::Local
                        | SymbolKind::SlotBinding
                        | SymbolKind::State
                        | SymbolKind::Computed
                        | SymbolKind::Output
                )
        })
        .map(|symbol| symbol.name.clone())
        .collect();

    let call_slug = call
        .name()
        .map(|n| snake_slug(n.syntax().text().trim()))
        .unwrap_or_else(|| "child".to_owned());

    // Map inner parameter names to wrapper parameter names available for default-value forwarding.
    let mut forwarded_param_map: BTreeMap<String, String> = BTreeMap::new();
    for param in inner_params.parameters() {
        let op = match param.mode() {
            ParamMode::Input => ": ",
            ParamMode::Inout => " <=>? ",
            ParamMode::RequiredInout => " <=> ",
            ParamMode::RootProps => continue,
        };
        let key = param.name()?.syntax().text().trim().to_owned();
        if let Some(existing_arg) = arguments
            .iter()
            .flat_map(ast::Actuals::arguments)
            .find(|a| a.key().is_some_and(|k| k.syntax().text().trim() == key))
        {
            // If the already-supplied actual directly forwards a wrapper parameter, record it
            // so later defaulted parameters that depend on this parameter can still be ported.
            let supplied_expr = existing_arg
                .binding()
                .and_then(|b| b.expression())
                .or_else(|| existing_arg.expression());
            if let Some(ast::Expr::Name(name_expr)) = supplied_expr
                && let Some(arg_name) = name_expr
                    .name()
                    .map(|n| n.syntax().text().trim().to_owned())
                && wrapper_param_names.contains(&arg_name)
                && !shadowed_at_call.contains(&arg_name)
            {
                forwarded_param_map.insert(key, arg_name);
            }
            continue;
        }

        let Some(inner_ty) = param.type_expr() else {
            continue;
        };
        let Some(inner_ty_canonical) = canonical_type_key(inner_index, &inner_ty, resolve) else {
            continue;
        };

        if let Some(existing) = existing_params
            .iter()
            .find(|p| p.name().is_some_and(|n| n.syntax().text().trim() == key))
            && !shadowed_at_call.contains(&key)
        {
            let Some(existing_ty) = existing.type_expr() else {
                continue;
            };
            let existing_ty_canonical = canonical_type_key(wrapper_index, &existing_ty, resolve);
            if existing_ty_canonical.as_deref() != Some(inner_ty_canonical.as_str())
                || existing.mode() != param.mode()
            {
                continue;
            }
            forwarded_param_map.insert(key.clone(), key.clone());
            actuals.push(format!("{key}{op}{key}"));
            continue;
        }

        // Choose a collision-free parameter name in wrapper if `key` is shadowed at the call site
        // or already used by an incompatible parameter on wrapper.
        let wrapper_name =
            if !shadowed_at_call.contains(&key) && !wrapper_param_names.contains(&key) {
                key.clone()
            } else {
                let mut disallowed = wrapper_param_names.clone();
                disallowed.extend(shadowed_at_call.iter().cloned());
                let Some(chosen) = pick_unique_name(&key, &call_slug, &disallowed) else {
                    continue;
                };
                chosen
            };

        let rewrite_ctx = ParamRewriteContext {
            wrapper_index,
            wrapper_imports: &wrapper_imports,
            inner_index,
            resolve,
            inner_params_span,
            forwarded_param_map: &forwarded_param_map,
            wrapper_param_names: &wrapper_param_names,
        };
        let Some(rewritten_ty) = rewrite_param_fragment(&rewrite_ctx, inner_ty.syntax()) else {
            continue;
        };
        let rewritten_default = match param.default_value() {
            Some(default_expr) => {
                let Some(rewritten) = rewrite_param_fragment(&rewrite_ctx, default_expr.syntax())
                else {
                    continue;
                };
                Some(rewritten)
            }
            None => None,
        };
        let mode_prefix = match param.mode() {
            ParamMode::Input => "",
            ParamMode::Inout if param.is_optional_inout() => "inout? ",
            ParamMode::Inout => "inout ",
            ParamMode::RequiredInout => "inout! ",
            ParamMode::RootProps => continue,
        };
        let decl = match rewritten_default {
            Some(default_text) => {
                format!("{mode_prefix}{wrapper_name}: {rewritten_ty} = {default_text}")
            }
            None => format!("{mode_prefix}{wrapper_name}: {rewritten_ty}"),
        };
        wrapper_param_names.insert(wrapper_name.clone());
        forwarded_param_map.insert(key.clone(), wrapper_name.clone());
        declarations.push(decl);
        actuals.push(format!("{key}{op}{wrapper_name}"));
    }

    // Track ONLY publicly exported forwarded mappings as already exported (A-P2-25).
    let mut already_forwarded_inner = BTreeSet::new();
    for part in call.parts().filter(ast::PartSpec::is_exported) {
        already_forwarded_inner.extend(
            part.inner_part()
                .map(|p| p.syntax().text().trim().to_owned()),
        );
    }
    let groups = call
        .items()
        .filter_map(|item| ast::ExportPartGroup::cast(item.syntax().clone()));
    let grouped = groups.flat_map(|group| group.parts().collect::<Vec<_>>());
    let singles = call
        .items()
        .filter_map(|item| ast::ExportPart::cast(item.syntax().clone()));
    for part in singles.chain(grouped) {
        already_forwarded_inner.extend(
            part.inner_part()
                .map(|p| p.syntax().text().trim().to_owned()),
        );
    }

    // Avoid colliding with existing public/private parts in wrapper and ancestor skin part writes (A-P1-5).
    let mut disallowed_parts = all_part_names(&wrapper);
    disallowed_parts.extend(ancestor_skin_parts(wrapper_index, &wrapper, &call, resolve));

    let mut parts = String::new();
    for inner_part in exported_parts(&inner) {
        if !already_forwarded_inner.insert(inner_part.clone()) {
            continue;
        }
        let public_name = if !disallowed_parts.contains(&inner_part) {
            inner_part.clone()
        } else if let Some(alias) = pick_unique_name(&inner_part, &call_slug, &disallowed_parts) {
            alias
        } else {
            continue;
        };
        disallowed_parts.insert(public_name.clone());
        parts.push_str(&format!("export part {public_name} = {inner_part}\n"));
    }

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
            // Insert before any terminating semicolon/newline on bodiless calls (A-P2-26).
            let insert_at = call
                .syntax()
                .children_with_tokens()
                .filter(|element| match element {
                    fret_syntax::SyntaxElement::Token(token) => {
                        !token.kind().is_trivia()
                            && !matches!(token.kind(), K::Semicolon | K::Newline)
                    }
                    fret_syntax::SyntaxElement::Node(_) => true,
                })
                .last()
                .map_or(call.syntax().range().end, |element| element.range().end)
                as usize;
            replacement.insert_str(insert_at - start, &format!(" {{\n{parts}}}"));
        }
    }
    if !actuals.is_empty() {
        let joined = actuals.join(", ");
        if let Some(args) = arguments {
            let suffix = if args.items().next().is_some() {
                ", "
            } else {
                ""
            };
            replacement.insert_str(
                args.syntax().range().start as usize + 1 - start,
                &format!("{joined}{suffix}"),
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
        let joined = declarations.join(", ");
        // Place newly added parameters after existing non-root parameters and before `...root` (A-P1-3).
        let root_pos = existing_params
            .iter()
            .position(|p| p.mode() == ParamMode::RootProps)
            .unwrap_or(existing_params.len());
        if existing_params.is_empty() {
            replacement.insert_str(params.syntax().range().start as usize + 1 - start, &joined);
        } else if root_pos == 0 {
            replacement.insert_str(
                existing_params[0].syntax().range().start as usize - start,
                &format!("{joined}, "),
            );
        } else {
            replacement.insert_str(
                existing_params[root_pos - 1].syntax().range().end as usize - start,
                &format!(", {joined}"),
            );
        }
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
