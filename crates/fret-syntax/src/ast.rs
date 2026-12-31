//! Typed, source-backed views over the `@fret(1)` concrete syntax tree.
use crate::{BuiltinDirective, SyntaxElement, SyntaxKind as K, SyntaxNode, SyntaxToken};

/// Typed view of a compatible concrete syntax node.
pub trait AstNode: Sized {
    /// Wraps the node if its grammar production matches this view.
    fn cast(node: SyntaxNode) -> Option<Self>;
    /// Borrows the underlying node with its source and byte range.
    fn syntax(&self) -> &SyntaxNode;

    /// Contiguous documentation comments above this syntax node.
    fn doc_comments(&self) -> Vec<SyntaxToken> {
        self.syntax().leading_doc_comments()
    }

    /// Finds the declaration’s explicit visibility marker.
    fn visibility(&self) -> Option<PackageVisibility> {
        child(self.syntax())
    }

    /// Iterates declaration suffixes carrying deprecation metadata.
    fn deprecations(&self) -> impl Iterator<Item = DeclSuffix> + '_ {
        children(self.syntax())
    }
}

macro_rules! views {
    ($($(#[$attr:meta])* $name:ident),* $(,)?) => {$(
        $(#[$attr])*
        #[doc = concat!("Source-backed view of [`crate::SyntaxKind::", stringify!($name), "`].")]
        #[derive(Clone, Debug)]
        pub struct $name(SyntaxNode);

        impl AstNode for $name {
            fn cast(node: SyntaxNode) -> Option<Self> {
                (node.kind() == K::$name).then_some(Self(node))
            }

            fn syntax(&self) -> &SyntaxNode { &self.0 }
        }
    )*};
}

views!(
    Module,
    FretHeader,
    TokenTree,
    TokenTreeGroup,
    FormatTree,
    PackageVisibility,
    Import,
    Reexport,
    ImportList,
    ImportItem,
    Enum,
    EnumCase,
    Struct,
    Field,
    TypeAlias,
    TypeExpr,
    TupleType,
    ParenType,
    TypeParams,
    TypeArgs,
    Turbofish,
    ConstDecl,
    ContextDecl,
    FnDecl,
    FnParams,
    FnParam,
    PureBlock,
    Tokens,
    TokenField,
    TokenGroup,
    TokenKey,
    Theme,
    ThemeField,
    ThemeGroup,
    Extern,
    Action,
    BusDecl,
    State,
    Computed,
    Let,
    PureAlias,
    LetPattern,
    LocalBind,
    PayloadDecl,
    PayloadField,
    Skin,
    SkinParam,
    SkinBody,
    SkinSpread,
    SkinLeafBody,
    PartSkin,
    Property,
    ModOverride,
    ModBody,
    ModPart,
    ModPartBody,
    /// `WhenBlock = "when" ExprNoRecord B(RuleItem) { WhenElse } Done`.
    WhenBlock,
    /// `WhenElse = "else" [ "when" ExprNoRecord ] B(RuleItem)`.
    /// An unconditional branch ends the ladder.
    WhenElse,
    /// `SkinMatch = "match" ExprNoRecord B(NodeArm [ "," ]) Done`.
    /// Each arm's body contains rule items for its enclosing skin, node or Mod.
    SkinMatch,
    Keyframes,
    Frame,
    Choreo,
    Edge,
    EdgeStates,
    EdgeState,
    Handoff,
    MotionCue,
    MotionTarget,
    Track,
    TrackField,
    TrackOffset,
    Keymap,
    Component,
    MaxDepth,
    CompParams,
    Param,
    WrapsClause,
    ComponentBody,
    Event,
    Out,
    Node,
    Ref,
    Actuals,
    Actual,
    /// `RootSpread = "..." "root" [ AngleList(RootCapability) ]`.
    RootSpread,
    /// `RootCapability = T { "-" V }`. Exclusions belong to this slice only.
    RootCapability,
    Binding,
    Policy,
    Writable,
    PlaceField,
    PlaceIndex,
    ChannelTarget,
    PartSpec,
    NodeBody,
    OverridePart,
    ExportPart,
    ExportPartGroup,
    ExportOnGroup,
    ExportOn,
    /// `"export" "slot" "{" L(V [ "=" V ] { DeclSuffix }) "}" Done`.
    ExportSlotGroup,
    /// A default slot export with optional declaration suffixes, or a named group entry.
    ExportSlot,
    FillSlot,
    SlotDelegation,
    FillArg,
    CommandContext,
    ContextEntry,
    ContextMask,
    Slot,
    SlotArgs,
    SlotHeadArg,
    Body,
    IfCond,
    IfLet,
    IfNode,
    ElseNode,
    MatchNode,
    NodeArm,
    ForNode,
    ForSource,
    VirtualOpt,
    Provide,
    Consume,
    /// `"state_scope" SymId` as a node attachment or a node head item.
    /// A tag named `state_scope` remains contextual.
    StateScope,
    On,
    EventKey,
    BindField,
    Handler,
    IfHandler,
    ElseHandler,
    MatchHandler,
    HandlerArm,
    SetOp,
    EmitOp,
    Pattern,
    Case,
    TuplePattern,
    DotCase,
    VariantName,
    PatArg,
    Directive,
    DirectiveAttachment,
    DirectivePayload,
    /// `ThemePatch = BraceList(ThemePatchEntry)` in the named `patch` argument.
    ThemePatch,
    /// A token path or local token key with path suffixes, followed by a
    /// nested patch without a colon or an expression after a colon.
    /// Static value and token ownership checks belong to lowering.
    ThemePatchEntry,
    DeclSuffix,
    DeprecatedField,
    Query,
    TokenPath,
    SurfaceKey,
    Name,
    FmtString,
    Interpolation,
    BinaryExpr,
    PrefixExpr,
    /// Predicate reads use `Handle "." MemberId` or `"scope" "::" SymId "." MemberId`.
    /// The ordinary field grammar preserves handle port reads and qualified names.
    PostfixField,
    PostfixIndex,
    CallExpr,
    Arg,
    ListExpr,
    ListSpread,
    RecordExpr,
    RecordField,
    RecordSpread,
    MatchExpr,
    ValueArm,
    TernaryExpr,
    ParenExpr,
    TupleExpr,
    LiteralExpr,
    NameExpr,
    DotEnum,
    Selector,
    SelectorName,
    ClassSelector,
    StateSelector,
    PartTail,
    Attribute,
    PredFn,
    FlatSelector,
);

/// A component declaration represents the template instantiated at each call site.
pub type Template = Component;
/// The syntactic place used for an assignment or binding.
pub type PlaceExpr = Writable;

/// Yields direct children castable to `T` in source order.
pub fn children<'a, T: AstNode + 'a>(node: &'a SyntaxNode) -> impl Iterator<Item = T> + 'a {
    node.children().filter_map(T::cast)
}

/// Returns the first direct child castable to `T`.
pub fn child<T: AstNode>(node: &SyntaxNode) -> Option<T> {
    children(node).next()
}

fn direct_tokens(node: &SyntaxNode) -> impl Iterator<Item = SyntaxToken> + '_ {
    node.children_with_tokens()
        .filter_map(|element| match element {
            SyntaxElement::Token(token) => Some(token),
            SyntaxElement::Node(_) => None,
        })
}

/// Finds the first direct token of the requested kind.
pub fn token(node: &SyntaxNode, kind: K) -> Option<SyntaxToken> {
    direct_tokens(node).find(|token| token.kind() == kind)
}

fn word(node: &SyntaxNode, spelling: &str) -> bool {
    direct_tokens(node).any(|token| token.kind() == K::Ident && token.text() == spelling)
}

fn string_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    direct_tokens(node).find(|token| matches!(token.kind(), K::String | K::Raw))
}

macro_rules! accessors {
    ($name:ident, $($method:ident -> $ty:ident),+ $(,)?) => {
        impl $name { $(
            #[doc = concat!("Returns the first direct [`", stringify!($ty), "`] child, if present.")]
            pub fn $method(&self) -> Option<$ty> { child(self.syntax()) }
        )+ }
    };
}

macro_rules! iterators {
    ($name:ident, $($method:ident -> $ty:ident),+ $(,)?) => {
        impl $name { $(
            #[doc = concat!("Iterates direct [`", stringify!($ty), "`] children in source order.")]
            pub fn $method(&self) -> impl Iterator<Item = $ty> + '_ { children(self.syntax()) }
        )+ }
    };
}

/// A declaration or block member. Cast to its concrete wrapper for its fields.
#[derive(Clone, Debug)]
pub struct Item(SyntaxNode);

impl AstNode for Item {
    fn cast(node: SyntaxNode) -> Option<Self> {
        matches!(
            node.kind(),
            K::Import
                | K::Reexport
                | K::Enum
                | K::Struct
                | K::TypeAlias
                | K::ConstDecl
                | K::ContextDecl
                | K::FnDecl
                | K::Tokens
                | K::Theme
                | K::Skin
                | K::Keyframes
                | K::Keymap
                | K::Extern
                | K::State
                | K::Action
                | K::BusDecl
                | K::Computed
                | K::PureAlias
                | K::Component
                | K::ModOverride
                | K::Directive
                | K::Event
                | K::Out
                | K::Choreo
                | K::Let
                | K::Provide
                | K::Consume
                | K::StateScope
                | K::Node
                | K::IfNode
                | K::MatchNode
                | K::ForNode
                | K::Slot
                | K::On
                | K::WhenBlock
                | K::SkinMatch
                | K::OverridePart
                | K::ExportPart
                | K::ExportPartGroup
                | K::ExportOn
                | K::ExportOnGroup
                | K::ExportSlot
                | K::ExportSlotGroup
                | K::FillSlot
                | K::CommandContext
                | K::SetOp
                | K::EmitOp
                | K::IfHandler
                | K::MatchHandler
                | K::SkinSpread
                | K::PartSkin
                | K::Property
                | K::ModPart
        )
        .then_some(Self(node))
    }

    fn syntax(&self) -> &SyntaxNode {
        &self.0
    }
}

iterators!(Module, items -> Item, imports -> Import, reexports -> Reexport, components -> Component,
    templates -> Template, tokens -> Tokens, themes -> Theme, skins -> Skin, mod_overrides -> ModOverride);
accessors!(Module, header -> FretHeader);
impl FretHeader {
    /// Returns the numeric token inside the grammar header.
    pub fn revision(&self) -> Option<SyntaxToken> {
        token(self.syntax(), K::NumCandidate)
    }
}
impl PackageVisibility {
    /// Whether visibility is explicitly scoped to the package.
    pub fn is_package(&self) -> bool {
        word(self.syntax(), "package")
    }
}

accessors!(Import, selection -> ImportList, namespace_alias -> Name);
accessors!(Reexport, selection -> ImportList);
iterators!(ImportList, items -> ImportItem);
impl Import {
    /// Returns the quoted module path as written.
    pub fn source(&self) -> Option<SyntaxToken> {
        string_token(self.syntax())
    }
}
impl Reexport {
    /// Returns the original module path token for the re-export.
    pub fn source(&self) -> Option<SyntaxToken> {
        string_token(self.syntax())
    }
}
impl ImportItem {
    /// Returns the name selected from the source module.
    pub fn name(&self) -> Option<Name> {
        child(self.syntax())
    }
    /// Returns the optional replacement name for this import.
    pub fn alias(&self) -> Option<Name> {
        children(self.syntax()).nth(1)
    }
}
impl Name {
    /// Iterates identifier tokens along the qualified path.
    pub fn segments(&self) -> impl Iterator<Item = SyntaxToken> + '_ {
        direct_tokens(self.syntax()).filter(|token| token.kind() == K::Ident)
    }
}
iterators!(Name, turbofishes -> Turbofish);
accessors!(Turbofish, arguments -> TypeArgs);
impl SurfaceKey {
    /// Returns the identifier spelling this surface key.
    pub fn identifier(&self) -> Option<SyntaxToken> {
        token(self.syntax(), K::Ident)
    }
}

accessors!(TypeAlias, name -> Name, type_params -> TypeParams, type_expr -> TypeExpr);
accessors!(TypeExpr, name -> Name, arguments -> TypeArgs, tuple -> TupleType, grouping -> ParenType);
impl TypeExpr {
    /// Whether the type carries a `?` suffix.
    pub fn is_nullable(&self) -> bool {
        token(self.syntax(), K::Question).is_some()
    }
}
impl TypeParams {
    /// Iterates declared type parameter identifiers in order.
    pub fn names(&self) -> impl Iterator<Item = SyntaxToken> + '_ {
        direct_tokens(self.syntax()).filter(|token| token.kind() == K::Ident)
    }
}
iterators!(TypeArgs, types -> TypeExpr, slices -> RootCapability);
impl TypeArgs {
    /// Yields capability names, including those inside filtered slices.
    pub fn capabilities(&self) -> impl Iterator<Item = Name> + '_ {
        self.syntax()
            .children()
            .filter_map(|node| match node.kind() {
                K::RootCapability => RootCapability(node).name(),
                _ => Name::cast(node),
            })
    }
}
iterators!(TupleType, elements -> TypeExpr);
accessors!(ParenType, inner -> TypeExpr);

accessors!(Enum, name -> Name, type_params -> TypeParams);
iterators!(Enum, cases -> EnumCase);
accessors!(EnumCase, name -> Name, payload -> PayloadDecl);
accessors!(PayloadDecl, positional -> TypeExpr);
iterators!(PayloadDecl, fields -> PayloadField);
accessors!(PayloadField, key -> SurfaceKey, type_expr -> TypeExpr);
accessors!(Struct, name -> Name, type_params -> TypeParams);
iterators!(Struct, fields -> Field);
accessors!(Field, key -> SurfaceKey, type_expr -> TypeExpr, default_value -> Expr);
accessors!(ConstDecl, name -> Name, type_expr -> TypeExpr, value -> Expr);
accessors!(ContextDecl, name -> Name, type_expr -> TypeExpr, default_value -> Expr);
accessors!(FnDecl, name -> Name, type_params -> TypeParams, parameters -> FnParams,
    return_type -> TypeExpr, expression -> Expr, pure_block -> PureBlock);
iterators!(FnParams, parameters -> FnParam);
accessors!(FnParam, binder -> LocalBind, type_expr -> TypeExpr, default_value -> Expr);
accessors!(PureBlock, tail -> Expr);
iterators!(PureBlock, bindings -> Let);

impl Tokens {
    /// Returns the declared token schema name.
    pub fn name(&self) -> Option<Name> {
        child(self.syntax())
    }
    /// Returns the optional alias following the schema name.
    pub fn alias(&self) -> Option<Name> {
        children(self.syntax()).nth(1)
    }
}
iterators!(Tokens, fields -> TokenField, groups -> TokenGroup);
accessors!(TokenField, key -> TokenKey, type_expr -> TypeExpr, value -> Expr);
accessors!(TokenGroup, key -> TokenKey);
iterators!(TokenGroup, fields -> TokenField, groups -> TokenGroup);
impl TokenKey {
    /// Returns the identifier or quoted key without decoding it.
    pub fn spelling(&self) -> Option<SyntaxToken> {
        token(self.syntax(), K::Ident).or_else(|| string_token(self.syntax()))
    }
}
impl Theme {
    /// Whether the theme header carries the bare `@high_contrast` attribute.
    pub fn is_high_contrast(&self) -> bool {
        child::<SurfaceKey>(self.syntax()).is_some()
    }

    /// Returns the declared theme name.
    pub fn name(&self) -> Option<Name> {
        child(self.syntax())
    }
    /// Returns the token schema named by the theme.
    pub fn schema(&self) -> Option<Name> {
        children(self.syntax()).nth(1)
    }
    /// Returns the inherited theme name when specified.
    pub fn base(&self) -> Option<Name> {
        children(self.syntax()).nth(2)
    }
}
iterators!(Theme, fields -> ThemeField, groups -> ThemeGroup);
accessors!(ThemeField, key -> TokenKey, value -> Expr);
accessors!(ThemeGroup, key -> TokenKey);
iterators!(ThemeGroup, fields -> ThemeField, groups -> ThemeGroup);

accessors!(BusDecl, name -> Name, visibility -> PackageVisibility);
iterators!(BusDecl, members -> Item);

impl Module {
    /// Walks top-level items and includes each bus's host declarations in source order.
    pub fn items_with_bus_members(&self) -> impl Iterator<Item = Item> + '_ {
        self.items().flat_map(|item| {
            let members = (item.syntax().kind() == K::BusDecl)
                .then(|| item.syntax().clone().into_children().filter_map(Item::cast));
            std::iter::once(item).chain(members.into_iter().flatten())
        })
    }
}

accessors!(Extern, name -> Name, type_expr -> TypeExpr);
impl Extern {
    /// Whether this host binding carries the `readonly` modifier.
    pub fn is_readonly(&self) -> bool {
        word(self.syntax(), "readonly")
    }
    /// Returns the explicit host key string before decoding.
    pub fn host_name(&self) -> Option<SyntaxToken> {
        string_token(self.syntax())
    }
    /// Returns the canonical host wire key, honoring any explicit override.
    pub fn host_key(&self) -> Option<String> {
        host_key(self.syntax(), self.host_name())
    }
}
accessors!(Action, name -> Name, payload -> PayloadDecl);
impl Action {
    /// Returns the action’s explicit host key string before decoding.
    pub fn host_name(&self) -> Option<SyntaxToken> {
        string_token(self.syntax())
    }
    /// Returns the canonical host wire key, honoring any explicit override.
    pub fn host_key(&self) -> Option<String> {
        host_key(self.syntax(), self.host_name())
    }
}

fn host_key(node: &SyntaxNode, explicit: Option<SyntaxToken>) -> Option<String> {
    if let Some(explicit) = explicit {
        return crate::decode_string_literal(explicit.text());
    }
    let member = child::<Name>(node)?.segments().next()?;
    let Some(bus) = node.parent().filter(|parent| parent.kind() == K::BusDecl) else {
        return Some(member.text().to_owned());
    };
    let bus = child::<Name>(bus)?.segments().next()?;
    let mut key = String::new();
    let mut previous = None;
    let mut letters = bus.text().bytes().peekable();
    while let Some(letter) = letters.next() {
        if letter.is_ascii_uppercase()
            && previous.is_some_and(|prev: u8| {
                !prev.is_ascii_uppercase() || letters.peek().is_some_and(u8::is_ascii_lowercase)
            })
        {
            key.push('_');
        }
        key.push(char::from(letter.to_ascii_lowercase()));
        previous = Some(letter);
    }
    key.push('.');
    key.push_str(member.text());
    Some(key)
}
accessors!(State, name -> Name, type_expr -> TypeExpr, initializer -> Expr);
accessors!(Computed, name -> Name, type_expr -> TypeExpr, expression -> Expr, pure_block -> PureBlock);
accessors!(Let, pattern -> LetPattern, type_expr -> TypeExpr, expression -> Expr);
accessors!(PureAlias, pattern -> LetPattern, type_expr -> TypeExpr, expression -> Expr);
accessors!(LetPattern, binder -> LocalBind);
iterators!(LetPattern, elements -> LetPattern);
impl LocalBind {
    /// Returns the identifier introduced by this binding.
    pub fn identifier(&self) -> Option<SyntaxToken> {
        token(self.syntax(), K::Ident)
    }
}

accessors!(Skin, name -> Name, body -> SkinBody);
iterators!(Skin, parameters -> SkinParam);
accessors!(SkinParam, name -> Name, type_expr -> TypeExpr, default_value -> Expr);
iterators!(SkinBody, items -> Item, matches -> SkinMatch, whens -> WhenBlock);
accessors!(SkinSpread, name -> Name);
iterators!(SkinSpread, arguments -> Arg);
accessors!(PartSkin, key -> SurfaceKey, body -> SkinLeafBody);
iterators!(SkinLeafBody, items -> Item, matches -> SkinMatch, whens -> WhenBlock);
accessors!(Property, key -> SurfaceKey, value -> Expr);
accessors!(ModOverride, component -> Name, body -> ModBody);
iterators!(ModBody, parts -> ModPart);
accessors!(ModPart, key -> SurfaceKey, body -> ModPartBody);
iterators!(ModPartBody, items -> Item, matches -> SkinMatch, whens -> WhenBlock);
accessors!(WhenBlock, condition -> Expr);
iterators!(WhenBlock, items -> Item, matches -> SkinMatch, whens -> WhenBlock, branches -> WhenElse);
accessors!(WhenElse, condition -> Expr);
iterators!(WhenElse, items -> Item, matches -> SkinMatch, whens -> WhenBlock);
accessors!(SkinMatch, scrutinee -> Expr);
iterators!(SkinMatch, arms -> NodeArm);

accessors!(Keyframes, name -> Name);
iterators!(Keyframes, frames -> Frame);
iterators!(Frame, properties -> Property, emissions -> EmitOp);
impl Frame {
    /// Returns the `from`, `to` or percentage token locating this frame.
    pub fn position(&self) -> Option<SyntaxToken> {
        direct_tokens(self.syntax())
            .find(|token| matches!(token.kind(), K::Ident | K::NumCandidate))
    }
}
accessors!(Choreo, name -> Name, condition -> Expr);
iterators!(Choreo, edges -> Edge);
impl Edge {
    /// Returns the source states of the transition.
    pub fn from(&self) -> Option<EdgeStates> {
        child(self.syntax())
    }
    /// Returns the destination states of the transition.
    pub fn to(&self) -> Option<EdgeStates> {
        children(self.syntax()).nth(1)
    }
}
iterators!(Edge, handoffs -> Handoff, cues -> MotionCue, targets -> MotionTarget);
iterators!(EdgeStates, states -> EdgeState);
impl EdgeStates {
    /// Whether `*` matches any state at this endpoint.
    pub fn is_wildcard(&self) -> bool {
        token(self.syntax(), K::Star).is_some()
    }
}
accessors!(EdgeState, name -> Name);
accessors!(Handoff, value -> DotEnum);
iterators!(MotionCue, arguments -> Arg);
accessors!(MotionCue, offset -> Expr);
accessors!(MotionTarget, reference -> Ref);
iterators!(MotionTarget, tracks -> Track);
accessors!(Track, frames -> Name, property -> SurfaceKey, offset -> TrackOffset);
iterators!(Track, fields -> TrackField);
accessors!(TrackField, value -> Expr);
impl TrackField {
    /// Returns the name of the timing or playback option.
    pub fn key(&self) -> Option<SyntaxToken> {
        token(self.syntax(), K::Ident)
    }
}
accessors!(TrackOffset, value -> Expr);
accessors!(Keymap, name -> Name);
iterators!(Keymap, directives -> Directive);

accessors!(Component, name -> Name, type_params -> TypeParams, parameters -> CompParams,
    wraps -> WrapsClause, body -> ComponentBody);
impl Component {
    /// Iterates recursion bounds attached to this component.
    pub fn max_depths(&self) -> impl Iterator<Item = MaxDepth> + '_ {
        children(self.syntax())
    }

    /// Visits direct items in the component body.
    pub fn items(&self) -> impl Iterator<Item = Item> {
        self.body()
            .into_iter()
            .flat_map(|body| body.0.into_children().filter_map(Item::cast))
    }
}
accessors!(MaxDepth, remaining -> Name);
impl MaxDepth {
    /// Parses the declared recursion limit if it fits in a byte.
    pub fn limit(&self) -> Option<u8> {
        token(self.syntax(), K::NumCandidate)?.text().parse().ok()
    }
}
iterators!(CompParams, parameters -> Param);
accessors!(Param, name -> Name, type_expr -> TypeExpr, default_value -> Expr, root_capabilities -> TypeArgs);
accessors!(WrapsClause, controller -> Name);
iterators!(ComponentBody, items -> Item, state_scopes -> StateScope);
accessors!(Event, name -> Name, payload -> PayloadDecl);
accessors!(Out, name -> Name, type_expr -> TypeExpr, expression -> Expr, pure_block -> PureBlock);

/// How a component parameter receives values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParamMode {
    /// Ordinary value supplied by the caller.
    Input,
    /// Writable channel shared with the caller.
    Inout,
    /// Forwarded root properties introduced by `...`.
    RootProps,
}
/// Ownership of an `inout` parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InoutKind {
    /// Caller supplies the writable binding without a default.
    Controlled,
    /// Optional `inout?` channel forwarded when present.
    Relay,
    /// Default creates local storage through `state(...)`.
    LocalState,
    /// Default expression outside the recognized local state form.
    RawDefault,
}

impl Param {
    /// Whether the parameter carries the optional channel marker.
    pub fn is_optional_inout(&self) -> bool {
        token(self.syntax(), K::Question).is_some()
    }

    /// Classifies channel ownership, returning `None` for other parameters.
    pub fn inout_kind(&self) -> Option<InoutKind> {
        match self.mode() {
            ParamMode::Input | ParamMode::RootProps => None,
            _ if self.is_optional_inout() => Some(InoutKind::Relay),
            _ if self.default_value().is_none() => Some(InoutKind::Controlled),
            _ if self.state_initializer().is_some() => Some(InoutKind::LocalState),
            _ => Some(InoutKind::RawDefault),
        }
    }

    /// The single positional expression inside an unqualified `state(Expr)`.
    /// Relay defaults remain available through `default_value` for E414.
    pub fn state_initializer(&self) -> Option<Expr> {
        if self.mode() != ParamMode::Inout || self.is_optional_inout() {
            return None;
        }
        let Expr::Call(call) = self.default_value()? else {
            return None;
        };
        if call.name()?.syntax().text() != "state" {
            return None;
        }
        let mut args = call.arguments();
        let arg = args.next()?;
        if arg.key().is_some() || args.next().is_some() {
            return None;
        }
        arg.value()
    }

    /// Distinguishes ordinary inputs, writable channels and root property spreads.
    pub fn mode(&self) -> ParamMode {
        if token(self.syntax(), K::Ellipsis).is_some() {
            ParamMode::RootProps
        } else if word(self.syntax(), "inout") {
            ParamMode::Inout
        } else {
            ParamMode::Input
        }
    }
}

accessors!(Node, name -> Name, reference -> Ref, actuals -> Actuals, body -> NodeBody);
iterators!(Node, parts -> PartSpec, state_scopes -> StateScope);
accessors!(StateScope, name -> Name, body -> Body);
impl Node {
    /// Visits directives in the argument list followed by direct node attachments.
    pub fn directives(&self) -> impl Iterator<Item = DirectiveAttachment> {
        self.actuals()
            .into_iter()
            .flat_map(|actuals| {
                actuals
                    .0
                    .into_children()
                    .filter_map(DirectiveAttachment::cast)
            })
            .chain(self.0.children().filter_map(DirectiveAttachment::cast))
    }

    /// Visits direct items in the node body.
    pub fn items(&self) -> impl Iterator<Item = Item> {
        self.body()
            .into_iter()
            .flat_map(|body| body.0.into_children().filter_map(Item::cast))
    }
}
iterators!(NodeBody, items -> Item, skin_matches -> SkinMatch, whens -> WhenBlock, state_scopes -> StateScope);
impl NodeBody {
    /// Flattens individual and grouped slot exports in source order.
    pub fn exported_slots(&self) -> impl Iterator<Item = ExportSlot> + '_ {
        self.syntax().children().flat_map(|node| {
            let group = (node.kind() == K::ExportSlotGroup).then(|| node.clone().into_children());
            ExportSlot::cast(node)
                .into_iter()
                .chain(group.into_iter().flatten().filter_map(ExportSlot::cast))
        })
    }

    /// Flattens individual and grouped part exports in source order.
    pub fn exported_parts(&self) -> impl Iterator<Item = ExportPart> {
        self.syntax().children().flat_map(|node| {
            if node.kind() == K::ExportPartGroup {
                node.children().filter_map(ExportPart::cast).collect()
            } else {
                ExportPart::cast(node).into_iter().collect::<Vec<_>>()
            }
        })
    }

    /// Flattens individual and grouped event exports in source order.
    pub fn exported_events(&self) -> impl Iterator<Item = ExportOn> {
        self.syntax().children().flat_map(|node| {
            if node.kind() == K::ExportOnGroup {
                node.children().filter_map(ExportOn::cast).collect()
            } else {
                ExportOn::cast(node).into_iter().collect::<Vec<_>>()
            }
        })
    }
}
impl Ref {
    /// Returns the handle identifier following `&`.
    pub fn name(&self) -> Option<SyntaxToken> {
        token(self.syntax(), K::Ident)
    }
}
iterators!(Actuals, arguments -> Actual, spreads -> RootSpread);
accessors!(RootSpread, capabilities -> TypeArgs);
accessors!(RootCapability, name -> Name);
iterators!(RootCapability, exclusions -> SurfaceKey);
accessors!(Actual, key -> SurfaceKey, binding -> Binding, expression -> Expr);
accessors!(Binding, expression -> Expr, writable -> Writable, policy -> Policy);
iterators!(Policy, choices -> SurfaceKey);
accessors!(Writable, root -> Name);
iterators!(Writable, fields -> PlaceField, indices -> PlaceIndex);
impl PlaceField {
    /// Returns the field selected on the writable place.
    pub fn member(&self) -> Option<SyntaxToken> {
        member_token(self.syntax())
    }
}
accessors!(PlaceIndex, index -> Expr);
iterators!(ChannelTarget, places -> Writable);

/// Data flow requested by a binding operator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BindingMode {
    /// Read a value through `:`.
    Read,
    /// Bind a writable place through `<=>`.
    Write,
    /// Forward an optional channel through `<=>?`.
    Forward,
}
impl BindingMode {
    fn from_syntax(node: &SyntaxNode) -> Option<Self> {
        direct_tokens(node).find_map(|operator| {
            Some(match operator.kind() {
                K::Colon => Self::Read,
                K::Bind => Self::Write,
                K::BindForward => Self::Forward,
                _ => return None,
            })
        })
    }
}
impl Binding {
    /// Classifies the binding operator if present.
    pub fn mode(&self) -> Option<BindingMode> {
        BindingMode::from_syntax(self.syntax())
    }
}
accessors!(PartSpec, name -> SurfaceKey, capabilities -> TypeArgs);
impl PartSpec {
    /// Whether this part is explicitly exported.
    pub fn is_exported(&self) -> bool {
        word(self.syntax(), "export")
    }
    /// Returns the second part key when an inner part is specified.
    pub fn inner_part(&self) -> Option<SurfaceKey> {
        children(self.syntax()).nth(1)
    }
}
accessors!(OverridePart, name -> SurfaceKey, body -> SkinLeafBody);
accessors!(ExportPart, name -> SurfaceKey, capabilities -> TypeArgs);
impl ExportPart {
    /// Resolves the inner part key, falling back to the unaliased export name.
    pub fn inner_part(&self) -> Option<SurfaceKey> {
        if token(self.syntax(), K::Eq).is_some() {
            children(self.syntax()).nth(1)
        } else {
            self.name()
        }
    }
}
iterators!(ExportPartGroup, parts -> ExportPart);
iterators!(ExportOnGroup, events -> ExportOn);
iterators!(ExportSlotGroup, slots -> ExportSlot);
accessors!(ExportSlot, name -> SurfaceKey);
impl ExportSlot {
    /// Whether the export uses the default slot form.
    pub fn is_default(&self) -> bool {
        word(self.syntax(), "slot")
    }
    /// Resolves the inner slot key for an aliased or direct export.
    pub fn inner_slot(&self) -> Option<SurfaceKey> {
        if token(self.syntax(), K::Eq).is_some() {
            children(self.syntax()).nth(1)
        } else {
            self.name()
        }
    }
}
accessors!(ExportOn, name -> SurfaceKey);
impl ExportOn {
    /// Resolves the inner event key for an aliased or direct export.
    pub fn inner_event(&self) -> Option<SurfaceKey> {
        if token(self.syntax(), K::Eq).is_some() {
            children(self.syntax()).nth(1)
        } else {
            self.name()
        }
    }
}
accessors!(FillSlot, name -> SurfaceKey, body -> Body, delegation -> SlotDelegation);
accessors!(SlotDelegation, name -> SurfaceKey, arguments -> SlotArgs, body -> Body);
impl SlotDelegation {
    /// Returns the delegated name or inherits it from the enclosing fill.
    pub fn outer_name(&self) -> Option<SurfaceKey> {
        self.name()
            .or_else(|| FillSlot::cast(self.syntax().parent()?.clone())?.name())
    }
}
iterators!(FillSlot, arguments -> FillArg);
accessors!(FillArg, key -> SurfaceKey, binder -> LocalBind);
impl FillArg {
    /// Whether the fill argument enables relay with `true`.
    pub fn is_relay(&self) -> bool {
        word(self.syntax(), "true")
    }
}
accessors!(Slot, key -> SurfaceKey, arguments -> SlotArgs, body -> Body);
iterators!(SlotArgs, arguments -> SlotHeadArg);
accessors!(SlotHeadArg, expression -> Expr, key -> SurfaceKey, reference -> Ref, parameter -> Name);
impl SlotHeadArg {
    /// Returns the part key following the argument key.
    pub fn part(&self) -> Option<SurfaceKey> {
        children(self.syntax()).nth(1)
    }
    /// Whether the slot argument enables anchoring with `true`.
    pub fn is_anchor(&self) -> bool {
        word(self.syntax(), "true")
    }
}
iterators!(CommandContext, entries -> ContextEntry, masks -> ContextMask);
accessors!(ContextEntry, key -> SurfaceKey, value -> Expr);
accessors!(ContextMask, key -> SurfaceKey);
iterators!(Body, items -> Item, skin_matches -> SkinMatch, whens -> WhenBlock, state_scopes -> StateScope);

accessors!(IfCond, expression -> Expr, let_condition -> IfLet);
accessors!(IfLet, pattern -> Pattern, expression -> Expr);
accessors!(IfNode, condition -> IfCond, then_body -> Body, else_branch -> ElseNode);
iterators!(IfNode, directives -> DirectiveAttachment);
accessors!(ElseNode, if_node -> IfNode, body -> Body);
accessors!(MatchNode, scrutinee -> Expr);
iterators!(MatchNode, arms -> NodeArm, directives -> DirectiveAttachment);
accessors!(NodeArm, pattern -> Pattern, body -> Body);
iterators!(NodeArm, directives -> DirectiveAttachment);
accessors!(ForNode, source -> ForSource, body -> Body);
iterators!(ForNode, patterns -> LetPattern, directives -> DirectiveAttachment);
accessors!(ForSource, iterable -> Expr, virtualization -> DirectiveAttachment);
impl ForSource {
    /// Returns the iteration key expression following the iterable.
    pub fn key_expression(&self) -> Option<Expr> {
        children(self.syntax()).nth(1)
    }
}
accessors!(VirtualOpt, key -> SurfaceKey, value -> Expr);
accessors!(Provide, context -> Name, expression -> Expr, writable -> Writable);
impl Provide {
    /// The context binding mode, when the operator is present.
    pub fn binding_mode(&self) -> Option<BindingMode> {
        BindingMode::from_syntax(self.syntax())
    }
}
accessors!(Consume, context -> Name, type_expr -> TypeExpr, default_value -> Expr);
impl Consume {
    /// Returns the local name introduced for the consumed context.
    pub fn local_name(&self) -> Option<Name> {
        children(self.syntax()).nth(1)
    }
    /// Whether the context is consumed as a writable channel.
    pub fn is_inout(&self) -> bool {
        word(self.syntax(), "inout")
    }
}

accessors!(On, event -> EventKey, handler -> Handler, emission -> EmitOp, set -> SetOp);
iterators!(On, binding_fields -> BindField);
impl EventKey {
    /// Returns the identifier naming the subscribed event.
    pub fn identifier(&self) -> Option<SyntaxToken> {
        token(self.syntax(), K::Ident)
    }
}
accessors!(BindField, key -> SurfaceKey, binder -> LocalBind);
impl BindField {
    /// Whether `...` captures the remaining payload fields.
    pub fn is_rest(&self) -> bool {
        token(self.syntax(), K::Ellipsis).is_some()
    }
}
iterators!(Handler, items -> Item);
accessors!(IfHandler, condition -> IfCond, then_body -> Handler, else_branch -> ElseHandler);
accessors!(ElseHandler, if_handler -> IfHandler, body -> Handler);
accessors!(MatchHandler, scrutinee -> Expr);
iterators!(MatchHandler, arms -> HandlerArm);
accessors!(HandlerArm, pattern -> Pattern, handler -> Handler, emission -> EmitOp, set -> SetOp);
accessors!(SetOp, target -> Writable, value -> Expr);
accessors!(EmitOp, action -> Name, channel_target -> ChannelTarget, write_value -> Expr);
iterators!(EmitOp, arguments -> Arg);

iterators!(Pattern, cases -> Case);
accessors!(Case, tuple -> TuplePattern, binder -> LocalBind, dot_case -> DotCase, variant -> VariantName);
iterators!(Case, arguments -> PatArg);
iterators!(TuplePattern, elements -> Pattern);
iterators!(DotCase, arguments -> PatArg);
accessors!(PatArg, key -> SurfaceKey, pattern -> Pattern);
impl PatArg {
    /// Whether `...` matches remaining case arguments.
    pub fn is_rest(&self) -> bool {
        token(self.syntax(), K::Ellipsis).is_some()
    }
}

accessors!(Directive, attachment -> DirectiveAttachment);
accessors!(DirectiveAttachment, key -> SurfaceKey, payload -> DirectivePayload);
impl DirectiveAttachment {
    /// Whether the attachment is the built-in `@item_group`.
    pub fn is_item_group(&self) -> bool {
        self.builtin() == Some(BuiltinDirective::ItemGroup)
    }

    /// The complete nominal path in `@wire(headless::Controller::Role)`.
    pub fn wire_path(&self) -> Option<Name> {
        if self.builtin()? != BuiltinDirective::Wire {
            return None;
        }
        let payload = self.payload()?;
        let mut args = payload.arguments();
        let arg = args.next()?;
        if arg.key().is_some() || args.next().is_some() {
            return None;
        }
        let Expr::Name(path) = arg.value()? else {
            return None;
        };
        path.name()
    }

    /// Finds the first nested patch argument in the payload.
    pub fn theme_patch(&self) -> Option<ThemePatch> {
        self.payload()?.arguments().find_map(|arg| arg.patch())
    }

    /// Resolves the directive key against the built-in vocabulary.
    pub fn builtin(&self) -> Option<BuiltinDirective> {
        BuiltinDirective::from_name(self.key()?.identifier()?.text())
    }
}
accessors!(DeclSuffix, payload -> DirectivePayload);
accessors!(DirectivePayload, virtual_adapter -> Expr);
iterators!(ThemePatch, entries -> ThemePatchEntry);
accessors!(ThemePatchEntry, path -> TokenPath, group -> ThemePatch, value -> Expr);
impl ThemePatchEntry {
    /// Whether the token path starts with `$`.
    pub fn has_dollar(&self) -> bool {
        token(self.syntax(), K::Dollar).is_some()
    }
}
iterators!(DirectivePayload, arguments -> Arg, virtual_options -> VirtualOpt, deprecation_fields -> DeprecatedField);
accessors!(DeprecatedField, key -> SurfaceKey);
impl DeprecatedField {
    /// Returns the original string token for the deprecation field.
    pub fn value(&self) -> Option<SyntaxToken> {
        string_token(self.syntax())
    }
}

macro_rules! alternatives {
    ($name:ident { $($variant:ident => $ty:ident),+ $(,)? }) => {
        #[doc = concat!("Alternative syntax forms accepted by the `", stringify!($name), "` view.")]
        #[derive(Clone, Debug)]
        pub enum $name {
            $(
                #[doc = concat!("Wraps the [`", stringify!($ty), "`] production.")]
                $variant($ty)
            ),+
        }

        impl AstNode for $name {
            fn cast(node: SyntaxNode) -> Option<Self> {
                Some(match node.kind() {
                    $(K::$ty => Self::$variant($ty(node)),)+
                    _ => return None,
                })
            }

            fn syntax(&self) -> &SyntaxNode {
                match self { $(Self::$variant(node) => node.syntax()),+ }
            }
        }
    };
}

alternatives!(Expr {
    Binary => BinaryExpr,
    Prefix => PrefixExpr,
    Field => PostfixField,
    Index => PostfixIndex,
    Call => CallExpr,
    List => ListExpr,
    Record => RecordExpr,
    Match => MatchExpr,
    Ternary => TernaryExpr,
    Group => ParenExpr,
    Tuple => TupleExpr,
    Literal => LiteralExpr,
    Name => NameExpr,
    DotEnum => DotEnum,
    Token => Query,
    Handle => Ref,
    Format => FmtString,
});

alternatives!(RecordEntry { Field => RecordField, Spread => RecordSpread });
alternatives!(PropertyArgument { Argument => Actual, Spread => RootSpread });
alternatives!(PlaceProjection { Field => PlaceField, Index => PlaceIndex });
iterators!(Actuals, items -> PropertyArgument);
iterators!(Writable, projections -> PlaceProjection);

accessors!(NameExpr, name -> Name);
accessors!(CallExpr, name -> Name);
iterators!(CallExpr, arguments -> Arg);
accessors!(Arg, key -> SurfaceKey, value -> Expr, patch -> ThemePatch);
iterators!(DotEnum, arguments -> Arg);
impl DotEnum {
    /// Returns the variant selected by the shorthand constructor.
    pub fn member(&self) -> Option<SyntaxToken> {
        member_token(self.syntax())
    }
}
impl DotCase {
    /// Returns the variant selected by the shorthand pattern.
    pub fn member(&self) -> Option<SyntaxToken> {
        member_token(self.syntax())
    }
}
impl EdgeState {
    /// Returns the direct boolean or variant identifier at this endpoint.
    pub fn value_token(&self) -> Option<SyntaxToken> {
        token(self.syntax(), K::Ident)
    }
}
impl Case {
    /// Whether a minus sign precedes the case literal.
    pub fn is_negative(&self) -> bool {
        token(self.syntax(), K::Minus).is_some()
    }
    /// Returns the literal token independently of its sign.
    pub fn literal(&self) -> Option<SyntaxToken> {
        literal_token(self.syntax())
    }
}
impl LiteralExpr {
    /// Returns the original scalar token without decoding it.
    pub fn value(&self) -> Option<SyntaxToken> {
        literal_token(self.syntax())
    }
}
fn literal_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    direct_tokens(node).find(|token| {
        matches!(
            token.kind(),
            K::NumCandidate | K::String | K::Raw | K::Color | K::Ident
        )
    })
}
fn member_token(node: &SyntaxNode) -> Option<SyntaxToken> {
    direct_tokens(node).find(|token| matches!(token.kind(), K::Ident | K::NumCandidate))
}

accessors!(Query, path -> TokenPath);
/// Projection following a token path head.
#[derive(Clone, Debug)]
pub enum TokenSegment {
    /// Named member selected by a dot.
    Field(SurfaceKey),
    /// Quoted key retained with its delimiters.
    StringIndex(SyntaxToken),
}
impl TokenPath {
    /// Iterates name and key tokens forming the path head.
    pub fn head(&self) -> impl Iterator<Item = SyntaxToken> + '_ {
        self.syntax()
            .children_with_tokens()
            .filter_map(|element| match element {
                SyntaxElement::Token(token) if token.kind() == K::Ident => Some(token),
                SyntaxElement::Node(node) => TokenKey::cast(node)?.spelling(),
                _ => None,
            })
    }
    /// Iterates field and quoted index projections in source order.
    pub fn segments(&self) -> impl Iterator<Item = TokenSegment> + '_ {
        self.syntax()
            .children_with_tokens()
            .filter_map(|element| match element {
                SyntaxElement::Node(node) => SurfaceKey::cast(node).map(TokenSegment::Field),
                SyntaxElement::Token(token) if matches!(token.kind(), K::String | K::Raw) => {
                    Some(TokenSegment::StringIndex(token))
                }
                _ => None,
            })
    }
}

accessors!(ParenExpr, expression -> Expr);
iterators!(TupleExpr, elements -> Expr);
iterators!(ListExpr, elements -> Expr, spreads -> ListSpread);
impl ListExpr {
    /// Visits elements and spreads in their original order.
    pub fn items(&self) -> impl Iterator<Item = ListItem> + '_ {
        children(self.syntax())
    }
}
/// Entry in a list literal before spread expansion.
#[derive(Clone, Debug)]
pub enum ListItem {
    /// Expression contributing a single element.
    Value(Expr),
    /// Expression spliced into the enclosing list.
    Spread(ListSpread),
}
impl AstNode for ListItem {
    fn cast(node: SyntaxNode) -> Option<Self> {
        if node.kind() == K::ListSpread {
            Some(Self::Spread(ListSpread(node)))
        } else {
            Expr::cast(node).map(Self::Value)
        }
    }
    fn syntax(&self) -> &SyntaxNode {
        match self {
            Self::Value(value) => value.syntax(),
            Self::Spread(spread) => spread.syntax(),
        }
    }
}
accessors!(ListSpread, value -> Expr);
iterators!(RecordExpr, items -> RecordEntry, fields -> RecordField, spreads -> RecordSpread);
accessors!(RecordField, key -> SurfaceKey, value -> Expr);
accessors!(RecordSpread, value -> Expr);
accessors!(MatchExpr, scrutinee -> Expr);
iterators!(MatchExpr, arms -> ValueArm);
accessors!(ValueArm, pattern -> Pattern, value -> Expr);
iterators!(TernaryExpr, operands -> Expr);
iterators!(BinaryExpr, operands -> Expr);
accessors!(PrefixExpr, operand -> Expr);
impl BinaryExpr {
    /// Returns the infix operator between operands.
    pub fn operator(&self) -> Option<SyntaxToken> {
        direct_tokens(self.syntax()).find(|token| {
            matches!(
                token.kind(),
                K::Plus
                    | K::Minus
                    | K::Star
                    | K::Slash
                    | K::Percent
                    | K::Lt
                    | K::Le
                    | K::Gt
                    | K::Ge
                    | K::EqEq
                    | K::NotEq
                    | K::And
                    | K::Or
                    | K::Coalesce
            )
        })
    }
}
impl PrefixExpr {
    /// Returns the unary operator preceding the operand.
    pub fn operator(&self) -> Option<SyntaxToken> {
        direct_tokens(self.syntax()).find(|token| matches!(token.kind(), K::Bang | K::Minus))
    }
}
accessors!(PostfixField, receiver -> Expr);
impl PostfixField {
    /// Returns the handle in `&handle.state`, including the spelling `&scope.state`.
    /// Resolution distinguishes handle ports from pseudo-states in predicates.
    pub fn state_handle(&self) -> Option<Ref> {
        if self.is_optional() || self.member()?.kind() != K::Ident {
            return None;
        }
        child(self.syntax())
    }

    /// Returns just the nominal name in `scope::name.state`.
    pub fn state_scope(&self) -> Option<SyntaxToken> {
        if self.is_optional() || self.member()?.kind() != K::Ident {
            return None;
        }
        let Expr::Name(receiver) = self.receiver()? else {
            return None;
        };
        let path = receiver.name()?;
        let mut names = path.segments();
        if names.next()?.text() != "scope" || path.turbofishes().next().is_some() {
            return None;
        }
        let name = names.next()?;
        names.next().is_none().then_some(name)
    }

    /// Whether member access uses optional chaining.
    pub fn is_optional(&self) -> bool {
        token(self.syntax(), K::QuestionDot).is_some()
    }
    /// Returns the selected member token.
    pub fn member(&self) -> Option<SyntaxToken> {
        member_token(self.syntax())
    }
}
impl PostfixIndex {
    /// Whether the subscript uses optional chaining.
    pub fn is_optional(&self) -> bool {
        token(self.syntax(), K::QuestionDot).is_some()
    }
    /// Returns the expression being indexed.
    pub fn receiver(&self) -> Option<Expr> {
        child(self.syntax())
    }
    /// Returns the subscript expression after the receiver.
    pub fn index(&self) -> Option<Expr> {
        children(self.syntax()).nth(1)
    }
}
iterators!(FmtString, interpolations -> Interpolation);
/// A source-backed segment of a format string.
#[derive(Clone, Debug)]
pub enum FmtPart {
    /// Unescaped run of literal text.
    Text(SyntaxToken),
    /// A doubled brace or a backslash escape in its original spelling.
    Escape(SyntaxToken),
    /// Embedded expression and optional formatting precision.
    Interpolation(Interpolation),
}
impl FmtString {
    /// Iterates the text, escapes, and interpolations in source order.
    pub fn parts(&self) -> impl Iterator<Item = FmtPart> + '_ {
        self.syntax()
            .children_with_tokens()
            .filter_map(|element| match element {
                SyntaxElement::Token(token) => match token.kind() {
                    K::FmtText => Some(FmtPart::Text(token)),
                    K::FmtEscape => Some(FmtPart::Escape(token)),
                    _ => None,
                },
                SyntaxElement::Node(node) => Interpolation::cast(node).map(FmtPart::Interpolation),
            })
    }
}
accessors!(Interpolation, expression -> Expr);
impl Interpolation {
    /// Parses the requested fractional digit count in `0..=18`.
    pub fn precision(&self) -> Option<u8> {
        token(self.syntax(), K::FmtPrecision)?
            .text()
            .strip_prefix('.')?
            .parse()
            .ok()
            .filter(|&value| value <= 18)
    }
}

iterators!(Selector, names -> SelectorName, classes -> ClassSelector, states -> StateSelector,
    attributes -> Attribute, predicates -> PredFn, parts -> PartTail);
iterators!(FlatSelector, classes -> ClassSelector, states -> StateSelector, attributes -> Attribute);
iterators!(PredFn, alternatives -> FlatSelector);
accessors!(PartTail, key -> SurfaceKey);
accessors!(ClassSelector, key -> SurfaceKey);
accessors!(StateSelector, key -> SurfaceKey);
accessors!(Attribute, key -> SurfaceKey);
