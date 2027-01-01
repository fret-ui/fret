use crate::TextRange;
/// Machine-readable classification of a source or edit error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DiagnosticCode {
    /// Module lacks its required grammar header.
    MissingHeader,
    /// Revision header has invalid syntax.
    InvalidHeader,
    /// Another revision header appears after the first.
    RepeatedHeader,
    /// Requested grammar revision is unavailable.
    UnsupportedGrammarRevision,
    /// Input bytes cannot be decoded as UTF-8.
    InvalidUtf8,
    /// Numeric candidate violates the revision’s spelling or unit rules.
    InvalidNumberSuffix,
    /// Hex color has an invalid spelling.
    InvalidColor,
    /// String ends before its closing delimiter.
    UnterminatedString,
    /// Block comment lacks its terminator.
    UnterminatedComment,
    /// Unrecognized or incomplete escape sequence.
    InvalidEscape,
    /// Token does not fit the current production.
    UnexpectedToken,
    /// A value was required at this position.
    MissingExpression,
    /// A required `:` separator is absent.
    MissingColon,
    /// Multiple comparisons were chained without grouping.
    ChainedComparison,
    /// Malformed selector or misplaced selector trivia.
    InvalidSelector,
    /// Nesting exceeded the parser budget.
    DepthLimitExceeded,
    /// Carriage return appears without a following LF.
    BareCarriageReturn,
    /// Source contains a forbidden bidirectional formatting control.
    BidiControlCharacter,
    /// Source contains a forbidden invisible control.
    ZeroWidthControlCharacter,
    /// Disallowed control character in source text.
    ControlCharacter,
    /// Input or edited source exceeds the byte budget.
    ByteLimitExceeded,
    /// Token or restart checkpoint budget exhausted.
    TokenLimitExceeded,
    /// Too many errors for further recovery.
    ErrorLimitExceeded,
    /// Unrecognized or malformed directive.
    InvalidDirective,
    /// Arguments do not satisfy the directive signature.
    InvalidDirectiveArguments,
    /// Directive is incompatible with its attachment site.
    InvalidDirectiveTarget,
    /// Directive is disallowed in visual rules.
    ForbiddenSkinDirective,
    /// Public export attempts to expose a host binding.
    PublicExportHostBinding,
    /// Wildcard is disallowed in this binding pattern.
    WildcardLetPattern,
    /// Positional argument is invalid in this property list.
    InvalidPositionalProperty,
    /// Required writable parameter has an invalid default.
    DefaultOnRequiredInout,
    /// Identifier violates the naming rules for its role.
    InvalidIdentifier,
    /// A modifier occurs more than once.
    DuplicateModifier,
    /// Interpolation precision is malformed or outside the supported range.
    InvalidPrecision,
    /// Edit endpoints are reversed or invalid UTF-8 boundaries.
    InvalidEdit,
}
impl DiagnosticCode {
    /// The frozen specification's diagnostic identifier, when assigned.
    pub const fn spec_code(&self) -> Option<&'static str> {
        Some(match self {
            Self::InvalidColor => "E103",
            Self::InvalidNumberSuffix => "E104",
            Self::UnterminatedComment => "E105",
            Self::InvalidDirective => "E108",
            Self::PublicExportHostBinding => "E109",
            Self::WildcardLetPattern => "E206",
            Self::InvalidPositionalProperty => "E408",
            Self::DefaultOnRequiredInout => "E414",
            Self::ForbiddenSkinDirective => "E505",
            _ => return None,
        })
    }
}

/// Source problem with a primary location and optional related spans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    pub(crate) code: DiagnosticCode,
    pub(crate) range: TextRange,
    pub(crate) related: Vec<TextRange>,
    pub(crate) inferred: bool,
    pub(crate) message: String,
}

impl Diagnostic {
    /// Creates a primary diagnostic without recovery or related locations.
    pub fn new(code: DiagnosticCode, range: TextRange, message: impl Into<String>) -> Self {
        Self {
            code,
            range,
            related: Vec::new(),
            inferred: false,
            message: message.into(),
        }
    }

    /// Attaches secondary locations that explain the problem.
    #[must_use]
    pub fn with_related(mut self, related: Vec<TextRange>) -> Self {
        self.related = related;
        self
    }

    /// Records whether recovery inferred a missing delimiter.
    #[must_use]
    pub fn with_inferred(mut self, inferred: bool) -> Self {
        self.inferred = inferred;
        self
    }

    /// Takes ownership of the human-readable explanation.
    pub fn into_message(self) -> String {
        self.message
    }

    /// Stable category for programmatic handling.
    pub const fn code(&self) -> DiagnosticCode {
        self.code
    }

    /// Primary byte span, possibly empty for missing syntax.
    pub const fn range(&self) -> TextRange {
        self.range
    }

    /// Additional byte spans that explain the failure.
    pub fn related(&self) -> &[TextRange] {
        &self.related
    }

    /// Whether recovery inferred a missing delimiter at this location.
    pub const fn inferred(&self) -> bool {
        self.inferred
    }

    /// Human-readable explanation of the problem.
    pub fn message(&self) -> &str {
        &self.message
    }

    /// Returns the language specification identifier when one is assigned.
    pub const fn spec_code(&self) -> Option<&'static str> {
        self.code.spec_code()
    }
}
