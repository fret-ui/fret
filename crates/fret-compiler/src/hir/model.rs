//! Typed body-local IR. Only the frontend knows the grammar's token vocabulary.
use super::*;

use fret_syntax::BuiltinDirective;

/// Interned UTF-8 spelling in one declaration.
pub type Symbol = Handle<Spelling>;
/// Marker for offsets into the declaration's length-prefixed UTF-8 pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Spelling;
/// Free reads kept on private function bodies so incremental reuse can
/// restore their dependencies if an edit makes them newly reachable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BodyDependency {
    /// Type or signature only.
    Signature(Symbol),
    /// Implementation needed during default evaluation.
    Value(Symbol),
}
/// Local expression index.
pub type ExprId = Handle<HirExpr>;
/// Retained node index.
pub type NodeId = Handle<HirNode>;
/// Slot in a component summary.
pub type SlotId = Handle<Slot>;
/// Ordered sequence within an item.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Block(pub(super) u32);
impl Block {
    /// Whether the sequence contains no statements.
    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}
/// Monomorphic names are stored inline. Qualified paths can carry type applications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Nominal {
    /// Simple unqualified name.
    Name(Symbol),
    /// Path with namespaces or explicit type arguments.
    Path(ExprId),
}

/// Unary op.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnaryOp {
    /// Negate.
    Negate,
    /// Not.
    Not,
}

/// Binary op.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BinaryOp {
    /// Add.
    Add,
    /// Subtract.
    Subtract,
    /// Multiply.
    Multiply,
    /// Divide.
    Divide,
    /// Remainder.
    Remainder,
    /// Equal.
    Equal,
    /// Not equal.
    NotEqual,
    /// Less.
    Less,
    /// Less equal.
    LessEqual,
    /// Greater.
    Greater,
    /// Greater equal.
    GreaterEqual,
    /// And.
    And,
    /// Or.
    Or,
    /// Coalesce.
    Coalesce,
}

/// Preserve the spelling for arbitrary precision, unit and escape diagnostics.
/// Literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Literal {
    /// Int.
    Int(Symbol),
    /// U64.
    U64(Symbol),
    /// Float.
    Float(Symbol),
    /// Length.
    Length(Symbol),
    /// Color.
    Color(Symbol),
    /// Bool.
    Bool(bool),
    /// Null.
    Null,
    /// Str.
    Str(Symbol),
    /// Raw str.
    RawStr(Symbol),
}

/// Expression operands refer to the same item. Calls and collections share an argument pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HirExpr {
    /// Literal.
    Literal(Literal),
    /// Ident.
    Ident(Symbol),
    /// Path.
    Path(Slice<Symbol>),
    /// Specialized.
    Specialized(Handle<GenericPath>),
    /// Token reference, including the namespace segment count.
    TokenRef(Slice<Symbol>, u16),
    /// Handle ref.
    HandleRef(Symbol),
    /// Dot member.
    DotMember {
        /// Name.
        name: Symbol,
        /// Has argument list.
        has_argument_list: bool,
        /// Args.
        args: Slice<HirArg>,
    },
    /// Unary.
    Unary {
        /// Op.
        op: UnaryOp,
        /// Expr.
        expr: ExprId,
    },
    /// Binary.
    Binary {
        /// Op.
        op: BinaryOp,
        /// Lhs.
        lhs: ExprId,
        /// Rhs.
        rhs: ExprId,
    },
    /// Ternary.
    Ternary {
        /// Cond.
        cond: ExprId,
        /// Then expr.
        then_expr: ExprId,
        /// Else expr.
        else_expr: ExprId,
    },
    /// Call.
    Call {
        /// Callee.
        callee: ExprId,
        /// Args.
        args: Slice<HirArg>,
    },
    /// Field.
    Field {
        /// Base.
        base: ExprId,
        /// Field.
        field: Symbol,
        /// Optional.
        optional: bool,
        /// A local named scope shadows the dotted nominal spelling at this field.
        scope_shadowed: bool,
    },
    /// Index.
    Index {
        /// Base.
        base: ExprId,
        /// Index.
        index: ExprId,
        /// Optional.
        optional: bool,
    },
    /// Group.
    Group(ExprId),
    /// List.
    List(Slice<HirArg>),
    /// Record.
    Record(Slice<HirArg>),
    /// Tuple.
    Tuple(Slice<HirArg>),
    /// Fmt string.
    FmtString(Slice<HirArg>),
    /// Match.
    Match {
        /// Input.
        input: ExprId,
        /// Arms.
        arms: Block,
    },
    /// Block.
    Block(Block),
    /// Lambda.
    Lambda {
        /// Params.
        params: Block,
        /// Body.
        body: ExprId,
    },
    /// Error.
    Error,
}

/// Collection element, argument, or format segment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HirArg {
    /// Value.
    Value(ExprId),
    /// Named.
    Named(Symbol, ExprId),
    /// Spread.
    Spread(ExprId),
    /// Text.
    Text(Symbol),
    /// Escape.
    Escape(Symbol),
    /// Interpolate.
    Interpolate(ExprId, Option<Symbol>),
}

/// Spelling hints are sparse, and remain ambiguous until type checking.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TermCandidate {
    /// State.
    State,
    /// Preference.
    Preference,
    /// Color.
    Color,

    /// Future state.
    FutureState,
    /// Future radius.
    FutureRadius,
}

/// Candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Candidate {
    /// Expr.
    pub expr: ExprId,
    /// Hint.
    pub hint: TermCandidate,
}

/// Authored delimiter state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Presence {
    /// Absent.
    Absent,
    /// Empty.
    Empty,
    /// Present with at least one element.
    NonEmpty,
}

/// Authored placement of a directive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Container {
    /// Authored between the parentheses of a node.
    InsideActuals,
    /// Trailing directive.
    TrailingDirective,
    /// Standalone.
    Standalone,
    /// Loop source.
    LoopSource,
    /// Declaration suffix.
    Declaration,
}

/// Attachment kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AttachmentKind {
    /// Directive.
    Directive(BuiltinDirective),
    /// Theme apply.
    ThemeApply(ExprId),
    /// Unknown.
    Unknown(Symbol),
}

/// Attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Attachment {
    /// Kind.
    pub kind: AttachmentKind,
    /// Inline patch, independent of an optional theme application.
    pub patch: Option<Handle<ThemePatch>>,
    /// Resolved role of a wire directive. Its authored path remains in the arguments.
    pub wire: Option<WireRole>,
    /// Container.
    pub container: Container,
    /// Has argument list.
    pub has_argument_list: bool,
    /// Args.
    pub args: Slice<HirArg>,
}

/// A braced token map. Nested maps occupy independent contiguous ranges.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ThemePatch {
    /// Entries in source order, including duplicate keys.
    pub entries: Slice<ThemePatchEntry>,
}

/// One authored token path and its value or sub-map.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ThemePatchEntry {
    /// Token path with namespace depth and quoted segments intact.
    pub path: ExprId,
    /// Whether the path starts with an explicit dollar sign.
    pub has_dollar: bool,
    /// Colon expressions (including records) are distinct from groups.
    pub value: ThemePatchValue,
}

/// Right side of a theme patch entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThemePatchValue {
    /// Unchecked static value.
    Expr(ExprId),
    /// Nested patch.
    Group(Handle<ThemePatch>),
}

/// Channel direction used by semantic analysis and emission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InoutMode {
    /// Required.
    Required,
    /// Pure relay.
    PureRelay,
    /// Local state.
    LocalState(ExprId),
}

/// One capability occurrence. Duplicate names retain independent source locations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct CapRef {
    /// Name.
    pub name: Symbol,
    /// Properties removed from this capability only.
    pub exclusions: Slice<Symbol>,
}

/// Whole root or an unresolved partition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SpreadCaps {
    /// Whole.
    Whole,
    /// Explicit.
    Explicit(Slice<CapRef>),
}

/// Lexical part declaration including declaration suffixes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct VisualPart {
    /// Name.
    pub name: Symbol,
    /// Inner.
    pub inner: Option<Symbol>,
    /// Exported.
    pub exported: bool,
    /// Caps.
    pub caps: Option<Slice<CapRef>>,
    /// Suffixes.
    pub suffixes: Block,
}

/// Forward kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ForwardKind {
    /// Event.
    Event,
    /// Part.
    Part,
    /// Lexical slot occurrence and authored fallback.
    Slot,
}

/// One forwarding edge with the authored and effective slot names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Forward {
    /// Kind.
    pub kind: ForwardKind,
    /// Inner.
    pub inner: Option<Symbol>,
    /// Effective outer.
    pub effective_outer: Option<Symbol>,
    /// Explicit outer.
    pub explicit_outer: bool,
    /// Has binder list.
    pub has_binder_list: bool,
    /// Caps.
    pub caps: Option<Slice<CapRef>>,
    /// Payload.
    pub payload: Block,
}

/// Lexical slot occurrence and authored fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Slot {
    /// Name.
    pub name: Option<Symbol>,
    /// Has argument list.
    pub has_argument_list: bool,
    /// Has fallback.
    pub has_fallback: bool,
    /// Contract.
    pub contract: Block,
}

/// Bind op.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BindOp {
    /// Value.
    Value,
    /// Writable.
    Writable,
    /// One forwarding edge with the authored and effective slot names.
    Forward,
}

/// Node and skin attributes before property resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HirAttr {
    /// Property.
    Property(Option<Symbol>, ExprId),
    /// Binding.
    Binding(Symbol, BindOp, Block),
    /// Spread.
    Spread(SpreadCaps),
}

/// Retained node with separate delimiter states and ordered content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct HirNode {
    /// Tag.
    pub tag: Nominal,
    /// Handle.
    pub handle: Option<ExprId>,
    /// Actuals.
    pub actuals: Presence,
    /// Body.
    pub body: Presence,
    /// Children.
    pub children: Block,
}

/// Unresolved type. The trailing flag represents nullability.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HirType {
    /// Named.
    Named {
        /// Path.
        path: Nominal,
        /// Args.
        args: Block,
        /// Nullable.
        nullable: bool,
    },
    /// Tuple.
    Tuple(Block, bool),
    /// Group.
    Group(Block, bool),
    /// Error.
    Error,
}

/// Binding and match patterns. Variant arguments preserve explicit parentheses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HirPattern {
    /// Bind.
    Bind(Symbol),
    /// Literal.
    Literal(Literal, bool),
    /// Alternative.
    Alternative(Block),
    /// Tuple.
    Tuple(Block),
    /// Variant.
    Variant(ExprId, Block, bool),
    /// Named.
    Named(Symbol, Handle<HirPattern>),
    /// Rest.
    Rest,
    /// Error.
    Error,
}

/// Syntactic ownership of a writable parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum InoutKind {
    /// Required channel.
    Controlled,
    /// Optional channel without implicit storage.
    Relay,
    /// Explicit state initializer.
    LocalState,
}

/// Authored parameter with unresolved capability names.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct HirParam {
    /// Name.
    pub name: Symbol,
    /// Ty.
    pub ty: Option<Handle<HirType>>,
    /// Default.
    pub default: Option<ExprId>,
    /// Channel direction.
    pub inout: Option<InoutMode>,
    /// Authored ownership independent of nullability.
    pub inout_kind: Option<InoutKind>,
    /// Inner expression of an explicit local state default.
    pub state_initializer: Option<ExprId>,
    /// Caps.
    pub caps: Option<Slice<CapRef>>,
    /// Suffixes.
    pub suffixes: Block,
}

/// Qualified name with indexed generic applications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct GenericPath {
    /// Segments.
    pub segments: Slice<Symbol>,
    /// Arguments.
    pub arguments: Block,
}

/// Authored order and nesting are authoritative. Tier selection belongs to resolution.
/// Guard and ordered effects of one authored when block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct RuleArm {
    /// Condition.
    pub condition: ExprId,
    /// Ordered alternatives following this guard.
    pub branches: Slice<WhenElse>,
    /// Effects.
    pub effects: Block,
}

/// One alternative in a flat when ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct WhenElse {
    /// Absent only on the terminal unconditional branch.
    pub condition: Option<ExprId>,
    /// Rule items, including nested matches and ladders.
    pub effects: Block,
}

/// Rule selection with ordered pattern and body arms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SkinMatch {
    /// Scrutinee.
    pub input: ExprId,
    /// Each arm contains a pattern and a rule scope.
    pub arms: Block,
}

/// Hir skin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct HirSkin {
    /// Effects.
    pub effects: Block,
}

/// Local definitions within a block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Declaration {
    /// Enum case.
    EnumCase,
    /// Field.
    Field,
    /// Payload.
    Payload,
    /// Parameter.
    Parameter,
    /// Event.
    Event,
    /// Output.
    Output,
    /// Let.
    Let,
    /// State.
    State,
    /// Computed.
    Computed,
    /// Extern.
    Extern,
    /// Action.
    Action,
    /// Token.
    Token,
    /// Theme.
    Theme,
    /// Group.
    Group,

    /// Max depth.
    MaxDepth,
}

/// Structural and handler instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Control {
    /// Actuals.
    Actuals,
    /// Field.
    Field,
    /// Index.
    Index,
    /// If.
    If,
    /// If let.
    IfLet,
    /// Else.
    Else,
    /// Match.
    Match,
    /// Arm.
    Arm,
    /// For.
    For,
    /// Source.
    Source,
    /// Provide.
    Provide(BindOp),
    /// Consume.
    Consume(bool),
    /// Fill.
    Fill(bool),
    /// On.
    On(bool),
    /// Handler.
    Handler,
    /// Set.
    Set,
    /// Emit.
    Emit,
    /// Write intent.
    WriteIntent,
    /// Place.
    Place,
    /// Policy.
    Policy,
    /// Targets.
    Targets,
    /// Command context.
    CommandContext,
    /// Mask.
    Mask,
    /// Override.
    Override,
    /// Part.
    Part,
    /// Spread.
    Spread(bool),
    /// Export group.
    ExportGroup(ForwardKind),

    /// Payload.
    Payload(bool),
    /// Bind.
    Bind(bool),
    /// Scope.
    Scope,
}

/// Animation instructions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Motion {
    /// Frame.
    Frame,
    /// Choreography.
    Choreography,
    /// Transition.
    Transition,
    /// States.
    States,
    /// State.
    State,
    /// Handoff.
    Handoff,
    /// Cue.
    Cue,
    /// Target.
    Target,
    /// Play.
    Play,
    /// Tween.
    Tween,
    /// Track field.
    TrackField,
    /// Offset.
    Offset,
}

/// A sequence contains semantic instructions. Expression operands never use this slab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HirStmt {
    /// Node.
    Node(NodeId),
    /// Attr.
    Attr(Handle<HirAttr>),
    /// Expr.
    Expr(ExprId),
    /// Type.
    Type(Handle<HirType>),
    /// Pattern.
    Pattern(Handle<HirPattern>),
    /// Param.
    Param(Handle<HirParam>),
    /// Part.
    Part(Handle<VisualPart>),
    /// One forwarding edge with the authored and effective slot names.
    Forward(Handle<Forward>),
    /// Lexical slot occurrence and authored fallback.
    Slot(SlotId),
    /// Attach.
    Attach(Handle<Attachment>),
    /// Suffix.
    Suffix(Handle<Attachment>),
    /// Nominal state scope on a node header or inside its body.
    StateScope(Symbol),
    /// Rule selection with ordered pattern and body arms.
    SkinMatch(Handle<SkinMatch>),
    /// Rule.
    Rule(Handle<RuleArm>),
    /// Skin.
    Skin(Handle<HirSkin>),
    /// Host binding spelling, including the string delimiters.
    HostBinding(Symbol),
    /// Declaration visibility, independent of import semantics.
    Visibility(Visibility),
    /// Wraps.
    Wraps(ExprId, Option<WireRole>),
    /// Generic.
    Generic(Symbol),
    /// Apply at.
    ApplyAt(u16, Block),
    /// Label.
    Label(Symbol),
    /// Modifier.
    Modifier(Symbol),
    /// Binder.
    Binder(Symbol),
    /// Declare.
    Declare(Declaration, Block),
    /// Structural and handler instructions.
    Control(Control, Block),
    /// Animation instructions.
    Motion(Motion, Block),
    /// Value arm.
    ValueArm(Block),
    /// Arguments.
    Argument(Handle<HirArg>),
    /// Error.
    Error,
}

/// Root of the typed declaration. Import binding lists live in ItemTree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct HirItem {
    /// Kind.
    pub kind: ItemKind,
    /// Fields.
    pub fields: Block,
}

/// The frozen ROM token encoding, truncated to the first eight little-endian bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct FrozenSyntaxDigest(pub u64);
/// Digest owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DigestOwner {
    /// Block.
    Block(Block),
    /// Expr.
    Expr(ExprId),
}

/// Digest site.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DigestSite {
    /// Loop header.
    LoopHeader,
    /// Loop.
    Loop,
    /// Ancestor.
    Ancestor,
    /// Choreography.
    Choreography,
    /// Default.
    Default,
}

/// Frozen syntax keyed by the owning block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct FrozenSite {
    /// Site.
    pub site: DigestSite,
    /// Digest.
    pub digest: FrozenSyntaxDigest,
    /// Owner.
    pub owner: DigestOwner,
}

/// Exact digest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExactDigest {
    /// Correspondence.
    Correspondence(DigestOwner, [u8; 32]),
    /// Public default.
    PublicDefault(ExprId, [u8; 32]),
}

/// Owner identity is stable across unrelated insertions in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub struct OwnerId {
    /// File.
    pub file: crate::query::FileId,
    /// Local.
    pub local: LocalDefId,
}

/// A handle crossing an owner boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct OwnerQualified<T> {
    /// Session file and stable local declaration.
    pub owner: OwnerId,
    /// Index in that declaration only.
    pub id: Handle<T>,
    body: u64,
}
impl<T: PartialEq + Eq> PartialOrd for OwnerQualified<T> {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl<T: Eq> Ord for OwnerQualified<T> {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        (self.owner, self.id, self.body).cmp(&(other.owner, other.id, other.body))
    }
}
impl OwnerId {
    /// Combine a session file with a declaration identity.
    pub fn new(file: crate::query::FileId, local: LocalDefId) -> Self {
        Self { file, local }
    }
    /// Qualify a handle against a file-bound snapshot, ensuring the owner and body match.
    pub fn qualify<T: BodyRecord>(
        self,
        snapshot: &ModuleSnapshot,
        id: Handle<T>,
    ) -> Option<OwnerQualified<T>> {
        if self.file != snapshot.file() {
            return None;
        }
        snapshot.qualify(self.local, id)
    }
}
/// Access to a typed body column for checked cross-owner references.
pub trait BodyRecord: Sized {
    /// Resolve an item-local handle in its own typed arena.
    fn lookup(body: &BodyHir, id: Handle<Self>) -> Option<&Self>;
}
impl<T: BodyRecord> OwnerQualified<T> {
    pub(super) fn from_body(owner: OwnerId, body: &BodyHir, id: Handle<T>) -> Option<Self> {
        T::lookup(body, id)?;
        Some(Self {
            owner,
            id,
            body: body.fingerprint(),
        })
    }
    pub(super) fn resolve_in_body<'a>(&self, body: &'a BodyHir) -> Option<&'a T> {
        if self.body != body.fingerprint() {
            return None;
        }
        T::lookup(body, self.id)
    }
    /// Resolve against a file-bound snapshot, rejecting crossed files, shifted or missing
    /// declarations, and stale body revisions.
    pub fn resolve(self, snapshot: &ModuleSnapshot) -> Option<&T> {
        snapshot.resolve(self)
    }
}
/// Rendered host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct RenderedHost {
    /// Node.
    pub node: OwnerQualified<HirNode>,
    /// Typography reset.
    pub typography_reset: bool,
    /// Backdrop reset.
    pub backdrop_reset: bool,
}

/// Authored selection of one branch, before evaluating its guard.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BranchCondition {
    /// Positive conditional arm.
    WhenTrue(OwnerQualified<HirExpr>),
    /// Negative conditional arm.
    WhenFalse(OwnerQualified<HirExpr>),
    /// Match alternatives are numbered in source order.
    MatchArm {
        /// Scrutinee.
        input: OwnerQualified<HirExpr>,
        /// Zero-based arm number.
        arm_index: u32,
    },
    /// No additional guard.
    Unconditional,
}
/// Conditions from the outermost branch to the physical slot host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct HostBranch {
    /// Full path, including conditions inherited through forwarding.
    pub conditions: Box<[BranchCondition]>,
    /// Physical host.
    pub host: RenderedHost,
}
/// Projection owns its immutable alternatives alongside the summary.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SlotHostProjection {
    /// Same host on every branch.
    Uniform(RenderedHost),
    /// Each alternative has a complete path condition.
    MultiBranch(std::sync::Arc<[HostBranch]>),
    /// Insufficient evidence to infer a host.
    Unknown,
}
impl SlotHostProjection {
    /// Resolve summary-owned alternatives without ambient arena state.
    pub fn branches(&self) -> Option<&[HostBranch]> {
        if let Self::MultiBranch(branches) = self {
            Some(branches)
        } else {
            None
        }
    }
}
/// Lexical provenance and rendered host projections for a slot.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SlotSurfaceContract {
    /// Slot.
    pub slot: OwnerQualified<Slot>,
    /// Lexical theme.
    pub lexical_theme: OwnerId,
    /// Taint origin.
    pub taint_origin: OwnerId,
    /// Rendered.
    pub rendered: SlotHostProjection,
}

/// A non-optional pseudo-state receiver before name resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StateReceiver {
    /// Explicit node handle.
    Handle(Symbol),
    /// Nominal scope.
    Scope(Symbol),
}

impl BodyHir {
    /// Recover the contiguous argument slice stored by lowering for statement calls.
    pub(crate) fn block_arguments(&self, block: Block) -> Option<Slice<HirArg>> {
        let mut indices = self.block(block)?.iter().filter_map(|stmt| match stmt {
            HirStmt::Argument(id) => Some(id.index()),
            _ => None,
        });
        let Some(start) = indices.next() else {
            return Some(Slice::default());
        };
        let mut len = 1;
        for index in indices {
            if index != start + len {
                return None;
            }
            len += 1;
        }
        Slice::new(start, len).ok()
    }

    /// Distinguish direct state reads from ordinary fields and optional chains.
    pub fn state_receiver(&self, id: ExprId) -> Option<StateReceiver> {
        let HirExpr::Field {
            base,
            field,
            optional: false,
            ..
        } = *self.exprs().get(id)?
        else {
            return None;
        };
        if self.text(field)?.starts_with(|c: char| c.is_ascii_digit()) {
            return None;
        }
        match *self.exprs().get(base)? {
            HirExpr::HandleRef(name) => Some(StateReceiver::Handle(name)),
            HirExpr::Path(path) => match *path.get(self.names())? {
                [ns, name] if self.text(ns)? == "scope" => Some(StateReceiver::Scope(name)),
                _ => None,
            },
            _ => None,
        }
    }
}

const _: () = assert!(size_of::<HirExpr>() <= 16);
const _: () = assert!(size_of::<HirStmt>() <= 8);
const _: () = assert!(size_of::<HirNode>() <= 24);

impl SlotSurfaceContract {
    /// Start a lexical slot with no proven physical host.
    pub fn new(slot: OwnerQualified<Slot>, lexical_theme: OwnerId, taint_origin: OwnerId) -> Self {
        Self {
            slot,
            lexical_theme,
            taint_origin,
            rendered: SlotHostProjection::Unknown,
        }
    }
    /// Supply a rendered projection without replacing lexical provenance.
    pub fn with_host(mut self, rendered: SlotHostProjection) -> Self {
        self.rendered = rendered;
        self
    }
}
impl RenderedHost {
    /// Track the two independently inherited visual channels.
    pub fn new(
        node: OwnerQualified<HirNode>,
        typography_reset: bool,
        backdrop_reset: bool,
    ) -> Self {
        Self {
            node,
            typography_reset,
            backdrop_reset,
        }
    }
}
impl HostBranch {
    /// One physical rendering alternative and the condition that selects it.
    pub fn new(conditions: impl Into<Box<[BranchCondition]>>, host: RenderedHost) -> Self {
        Self {
            conditions: conditions.into(),
            host,
        }
    }
}
