/// Lexical and syntactic roles in the Fret syntax tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum SyntaxKind {
    /// UTF-8 byte order mark.
    Bom,
    /// Horizontal spacing between tokens.
    Whitespace,
    /// Line break spelled LF or CRLF.
    Newline,
    /// Unpaired carriage return retained for diagnostics.
    BareCr,
    /// Comment extending to the line boundary.
    LineComment,
    /// Documentation attached to a following declaration.
    DocComment,
    /// Delimited block comment.
    BlockComment,
    /// Word token, including contextual keywords.
    Ident,
    /// Numeric spelling before suffix validation.
    NumCandidate,
    /// Hexadecimal color starting with `#`.
    Color,
    /// Quoted string with escape processing.
    String,
    /// Raw string with literal contents.
    Raw,
    /// Opening `f"` of a format string.
    FmtOpen,
    /// Unescaped text between format substitutions.
    FmtText,
    /// Escape sequence or doubled brace in a format string.
    FmtEscape,
    /// Opening brace of an interpolation.
    InterpOpen,
    /// Separator before an interpolation format specifier.
    FmtColon,
    /// Fractional digit count with its leading dot.
    FmtPrecision,
    /// Closing brace of an interpolation.
    InterpClose,
    /// Closing quote of a format string.
    FmtClose,
    /// `(` opens a parenthesized group or argument list.
    LParen,
    /// `)` closes a parenthesized group or argument list.
    RParen,
    /// `[` opens a list or subscript.
    LBracket,
    /// `]` closes a list or subscript.
    RBracket,
    /// `{` opens a block or record.
    LBrace,
    /// `}` closes a block or record.
    RBrace,
    /// `,` separates successive arguments or entries.
    Comma,
    /// `;` explicitly terminates a leaf item.
    Semicolon,
    /// `.` introduces a member access or shorthand variant.
    Dot,
    /// `..` two adjacent dots scanned as a single token.
    DotDot,
    /// `::` separates qualified name segments.
    ColonColon,
    /// `@` introduces a directive or grammar header.
    At,
    /// `&` introduces a node handle.
    Amp,
    /// `$` introduces a token query.
    Dollar,
    /// `...` marks a spread or rest pattern.
    Ellipsis,
    /// `<=>?` forwards an optional writable channel.
    BindForward,
    /// `<=>` binds a writable place.
    Bind,
    /// `=>` introduces a handler or match result.
    Arrow,
    /// `->` introduces a return type or destination state.
    ThinArrow,
    /// `:` separates a key from a type or value.
    Colon,
    /// `:=` rejected writable binding spelling retained for diagnostics.
    ColonEq,
    /// `=` introduces a definition or default value.
    Eq,
    /// `?` marks a nullable type or starts a conditional choice.
    Question,
    /// `?.` selects a member through optional chaining.
    QuestionDot,
    /// `??` supplies a fallback for a null value.
    Coalesce,
    /// `||` combines conditions by logical disjunction.
    Or,
    /// `|` separates alternatives in a state set.
    Pipe,
    /// `&&` combines conditions by logical conjunction.
    And,
    /// `!` negates a boolean operand.
    Bang,
    /// `==` tests two values for equality.
    EqEq,
    /// `!=` tests two values for inequality.
    NotEq,
    /// `<` starts a type argument list or a less-than comparison.
    Lt,
    /// `<=` tests an inclusive upper bound.
    Le,
    /// `>` ends a type argument list or starts a greater-than comparison.
    Gt,
    /// `>=` tests an inclusive lower bound or closes type arguments before `=`.
    Ge,
    /// `>>` can split into two closing angle brackets in a nested type.
    GtGt,
    /// `>>=` can close two nested type lists before an assignment.
    GtGtEq,
    /// `+` adds two operands.
    Plus,
    /// `-` subtracts or negates an operand.
    Minus,
    /// `*` multiplies operands or marks a wildcard state.
    Star,
    /// `/` divides two operands.
    Slash,
    /// `%` computes a remainder outside a numeric token.
    Percent,
    /// Zero-width placeholder inserted during recovery.
    Missing,
    /// Unrecognized or truncated source retained by the lexer.
    ErrorToken,
    /// End-of-input sentinel.
    Eof,
    /// Source file with its revision header and declarations.
    Module,
    /// Grammar revision selected by `@fret(...)`.
    FretHeader,
    /// Revision-independent token envelope.
    TokenTree,
    /// Balanced delimiter group in the token envelope.
    TokenTreeGroup,
    /// Format string grouped before grammar selection.
    FormatTree,
    /// Root of a standalone grammar fragment.
    Fragment,
    /// Source skipped during parser recovery.
    ErrorNode,
    /// Declaration visibility within or outside a package.
    PackageVisibility,
    /// Module import with optional selection or alias.
    Import,
    /// Imported names exposed by this module.
    Reexport,
    /// Brace-delimited selection of imported names.
    ImportList,
    /// Selected import and its optional alias.
    ImportItem,
    /// Nominal enumeration declaration.
    Enum,
    /// One alternative of an enumeration.
    EnumCase,
    /// Nominal record declaration.
    Struct,
    /// Member of a record declaration.
    Field,
    /// Named abbreviation for a type.
    TypeAlias,
    /// Type reference, tuple or grouping with optional nullability.
    TypeExpr,
    /// Ordered tuple of element types.
    TupleType,
    /// Parenthesized type grouping.
    ParenType,
    /// Generic parameters introduced by a declaration.
    TypeParams,
    /// Type or capability arguments supplied at a use site.
    TypeArgs,
    /// Explicit `::` type arguments on a name.
    Turbofish,
    /// Compile-time constant declaration.
    ConstDecl,
    /// Declaration of a context shared through the UI tree.
    ContextDecl,
    /// Pure function declaration.
    FnDecl,
    /// Formal parameter list of a function.
    FnParams,
    /// Function parameter and optional default.
    FnParam,
    /// Local bindings followed by a result expression.
    PureBlock,
    /// Token schema declaration.
    Tokens,
    /// Typed leaf of a token schema.
    TokenField,
    /// Nested namespace of token definitions.
    TokenGroup,
    /// Identifier or quoted key in a token hierarchy.
    TokenKey,
    /// Named values for a token schema.
    Theme,
    /// Token value assigned by a theme.
    ThemeField,
    /// Nested group of theme assignments.
    ThemeGroup,
    /// Host-provided data declaration.
    Extern,
    /// Host action signature.
    Action,
    /// Retained state declaration with initializer.
    State,
    /// Derived value defined by a pure expression or block.
    Computed,
    /// Local pattern binding.
    Let,
    /// Module-level private `let` binding.
    PureAlias,
    /// Destructuring pattern for local bindings.
    LetPattern,
    /// Identifier introducing a local value.
    LocalBind,
    /// Declared fields carried by an event or action.
    PayloadDecl,
    /// One named payload member.
    PayloadField,
    /// Reusable visual rule declaration.
    Skin,
    /// Input to a parameterized skin.
    SkinParam,
    /// Rules and part definitions in a skin.
    SkinBody,
    /// Application of another skin with arguments.
    SkinSpread,
    /// Rules for an individual part.
    SkinLeafBody,
    /// Skin targeting a named part.
    PartSkin,
    /// Visual property and its assigned expression.
    Property,
    /// Mod customization of a component.
    ModOverride,
    /// Part overrides in a Mod customization.
    ModBody,
    /// Mod override targeting one part.
    ModPart,
    /// Visual rules supplied for an overridden part.
    ModPartBody,
    /// Conditional rule block and its fallback branches.
    WhenBlock,
    /// Named sequence of animation frames.
    Keyframes,
    /// Property values and emissions at one timeline position.
    Frame,
    /// State-driven choreography declaration.
    Choreo,
    /// Transition between sets of choreography states.
    Edge,
    /// Alternatives or wildcard at one end of an edge.
    EdgeStates,
    /// Single state matched by a choreography edge.
    EdgeState,
    /// Policy for handing off an interrupted transition.
    Handoff,
    /// Cue scheduled on a transition edge.
    MotionCue,
    /// Node reference and the tracks applied to it.
    MotionTarget,
    /// Keyframe playback or property transition.
    Track,
    /// Timing or playback option on a track.
    TrackField,
    /// Start offset introduced by `at`.
    TrackOffset,
    /// Named collection of shortcut directives.
    Keymap,
    /// Reusable UI template declaration.
    Component,
    /// Formal parameters of a component.
    CompParams,
    /// Component input, writable channel or root properties.
    Param,
    /// Controller named by a component wrapper.
    WrapsClause,
    /// Declarations and nodes inside a component.
    ComponentBody,
    /// Event exposed by a component.
    Event,
    /// Computed output port of a component.
    Out,
    /// Tag or component instantiation.
    Node,
    /// Handle introduced by `&`.
    Ref,
    /// Arguments supplied to a node.
    Actuals,
    /// Single positional or named node argument.
    Actual,
    /// Forwarded root properties with optional capability filters.
    RootSpread,
    /// Read, writable or forwarding property assignment.
    Binding,
    /// Commit triggers following `using`.
    Policy,
    /// Assignable root with field and index projections.
    Writable,
    /// Member projection on an assignment target.
    PlaceField,
    /// Subscript on an assignment target.
    PlaceIndex,
    /// Writable destinations for a channel operation.
    ChannelTarget,
    /// Part name and optional export capabilities.
    PartSpec,
    /// Children and attachments inside a node.
    NodeBody,
    /// Local customization of a nested part.
    OverridePart,
    /// Part exposed by a wrapper.
    ExportPart,
    /// Content supplied for a slot.
    FillSlot,
    /// Binding for a supplied slot argument.
    FillArg,
    /// Command availability overrides for a subtree.
    CommandContext,
    /// Command key and its context value.
    ContextEntry,
    /// Command hidden in a context.
    ContextMask,
    /// Insertion point for caller-supplied content.
    Slot,
    /// Arguments exposed to a slot fill.
    SlotArgs,
    /// Single value or reference in a slot header.
    SlotHeadArg,
    /// Block of UI or rule items.
    Body,
    /// Expression or pattern test following `if`.
    IfCond,
    /// Conditional pattern binding.
    IfLet,
    /// Conditional branch producing UI nodes.
    IfNode,
    /// Fallback branch in a UI conditional.
    ElseNode,
    /// Pattern dispatch producing UI nodes.
    MatchNode,
    /// Pattern and body of a node or rule match.
    NodeArm,
    /// Repeated node generation over a source.
    ForNode,
    /// Iterable and optional key or virtualization adapter.
    ForSource,
    /// Named option of a virtualized loop.
    VirtualOpt,
    /// Context binding made available to descendants.
    Provide,
    /// Local access to an inherited context.
    Consume,
    /// Event subscription and handler.
    On,
    /// Event selected by a subscription.
    EventKey,
    /// Payload member bound by an event subscription.
    BindField,
    /// Sequence of event-handling operations.
    Handler,
    /// Conditional execution inside a handler.
    IfHandler,
    /// Fallback operations in a handler.
    ElseHandler,
    /// Pattern dispatch inside a handler.
    MatchHandler,
    /// Pattern and operations for one handler branch.
    HandlerArm,
    /// Assignment to a writable place.
    SetOp,
    /// Action or channel emission.
    EmitOp,
    /// Match or destructuring pattern.
    Pattern,
    /// Literal or named case in a pattern.
    Case,
    /// Pattern matching tuple elements.
    TuplePattern,
    /// Shorthand enum case in a pattern.
    DotCase,
    /// Qualified variant in a pattern.
    VariantName,
    /// Payload pattern or rest marker.
    PatArg,
    /// Standalone directive item.
    Directive,
    /// Directive name and optional argument payload.
    DirectiveAttachment,
    /// Arguments interpreted according to the directive.
    DirectivePayload,
    /// Metadata following a declaration.
    DeclSuffix,
    /// Named string field of `@deprecated`.
    DeprecatedField,
    /// Token lookup introduced by `$`.
    Query,
    /// Token name with field or string-index segments.
    TokenPath,
    /// Key identifying a public property, part or event.
    SurfaceKey,
    /// Possibly qualified identifier path.
    Name,
    /// Format string with embedded expressions.
    FmtString,
    /// Expression substitution with optional precision.
    Interpolation,
    /// Operation with left and right operands.
    BinaryExpr,
    /// Unary operation before its operand.
    PrefixExpr,
    /// Member access after an expression.
    PostfixField,
    /// Subscript after an expression.
    PostfixIndex,
    /// Function application with arguments.
    CallExpr,
    /// Positional or named call argument.
    Arg,
    /// List literal with values and spreads.
    ListExpr,
    /// Elements spliced into a list.
    ListSpread,
    /// Record literal with fields and spreads.
    RecordExpr,
    /// Named value in a record literal.
    RecordField,
    /// Members spliced into a record.
    RecordSpread,
    /// Pattern dispatch producing a value.
    MatchExpr,
    /// Pattern and result of a match expression.
    ValueArm,
    /// Conditional value selected with `?` and `:`.
    TernaryExpr,
    /// Expression grouped by parentheses.
    ParenExpr,
    /// Ordered tuple of expressions.
    TupleExpr,
    /// Scalar literal used as a value.
    LiteralExpr,
    /// Reference to a named value.
    NameExpr,
    /// Shorthand enum constructor beginning with a dot.
    DotEnum,
    /// Standalone element or part selector.
    Selector,
    /// One segment of a qualified selector name.
    SelectorName,
    /// Class test introduced by `.`.
    ClassSelector,
    /// Pseudo-state test introduced by `:`.
    StateSelector,
    /// Part endpoint spelled `::part(...)`.
    PartTail,
    /// Bracketed attribute presence or equality test.
    Attribute,
    /// Selector predicate with alternative tests.
    PredFn,
    /// Non-nested selector inside a predicate.
    FlatSelector,
    /// Host bus declaration.
    BusDecl,
    /// Component recursion budget declared by `@max_depth`.
    MaxDepth,
    /// Grouped part exports of a wrapper.
    ExportPartGroup,
    /// Grouped event exports of a wrapper.
    ExportOnGroup,
    /// Event exposed by a wrapper.
    ExportOn,
    /// Slot forwarded to an outer caller.
    SlotDelegation,
    /// Grouped slot exports of a wrapper.
    ExportSlotGroup,
    /// Slot exposed by a wrapper.
    ExportSlot,
    /// Root property capability with optional exclusions.
    RootCapability,
    /// Pattern dispatch selecting visual rules.
    SkinMatch,
    /// Fallback or further condition in a `when` chain.
    WhenElse,
    /// Named state scope attached to a node.
    StateScope,
    /// Nested token overrides supplied to a theme directive.
    ThemePatch,
    /// One leaf or group in a theme patch.
    ThemePatchEntry,
}

impl SyntaxKind {
    /// Whether this token is spacing, a comment or a byte order mark.
    pub fn is_trivia(self) -> bool {
        matches!(
            self,
            Self::Bom
                | Self::Whitespace
                | Self::Newline
                | Self::BareCr
                | Self::LineComment
                | Self::DocComment
                | Self::BlockComment
        )
    }

    pub(crate) fn closer(self) -> Option<Self> {
        match self {
            Self::LParen => Some(Self::RParen),
            Self::LBracket => Some(Self::RBracket),
            Self::LBrace => Some(Self::RBrace),
            Self::FmtOpen => Some(Self::FmtClose),
            Self::InterpOpen => Some(Self::InterpClose),
            _ => None,
        }
    }

    pub(crate) fn is_closer(self) -> bool {
        matches!(
            self,
            Self::RBrace | Self::RParen | Self::RBracket | Self::InterpClose | Self::FmtClose
        )
    }
}
