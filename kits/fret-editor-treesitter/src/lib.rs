//! Opt-in document syntax for Fret editors. Each session owns its parser and
//! tree. Compiled languages and queries can be shared across views.
#![forbid(unsafe_code)]
#![warn(missing_docs)]

use fret_editor_core::{
    HighlightSpan, HighlightTokenKind as Kind, IncrementalSyntaxSession, Rope, StepBudget,
    StepResult, StyleClass, SyntaxProvider,
};
use std::{fmt, sync::Arc};
use tree_sitter::{Language, LanguageError, Parser, Query, QueryError};

mod session;
pub use session::TreeSitterSession;

/// Semantic and layout treatment of a query capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeSitterCaptureStyle {
    kind: Kind,
    style: StyleClass,
}
impl TreeSitterCaptureStyle {
    /// Associates a palette entry with a layout class.
    pub const fn new(kind: Kind, style: StyleClass) -> Self {
        Self { kind, style }
    }
    /// Semantic palette entry.
    pub const fn kind(self) -> Kind {
        self.kind
    }
    /// Whether this capture can affect metrics.
    pub const fn style(self) -> StyleClass {
        self.style
    }
    /// Standard capture names accept an optional `@` and dotted refinements.
    pub fn for_capture(name: &str) -> Option<Self> {
        let name = name.trim_start_matches('@');
        let kind = match name {
            "string.escape" | "escape" => Kind::Operator,
            "variable.special" | "label" => Kind::TokenRef,
            "constant.builtin" | "variable.builtin" => Kind::Keyword,
            _ => match name.split('.').next()? {
                "keyword" | "boolean" => Kind::Keyword,
                "attribute" | "preproc" => Kind::Directive,
                "type" | "tag" | "constructor" | "namespace" | "module" => Kind::Type,
                "string" | "character" => Kind::String,
                "number" | "float" => Kind::Number,
                "comment" => Kind::Comment,
                "operator" => Kind::Operator,
                "punctuation" => Kind::Punctuation,
                "constant" => Kind::TokenRef,
                "variable" | "function" | "property" | "parameter" | "field" | "method" => {
                    Kind::Identifier
                }
                "error" => Kind::DiagnosticError,
                "warning" => Kind::DiagnosticWarning,
                _ => return None,
            },
        };
        Some(Self::new(kind, StyleClass::PaintOnly))
    }
}

/// Invalid language ABI or query supplied by the host.
#[derive(Debug)]
pub enum TreeSitterError {
    /// Parser rejected the grammar.
    Language(LanguageError),
    /// A named query failed to compile. Includes source location and reason.
    Query(&'static str, QueryError),
}
impl fmt::Display for TreeSitterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Language(error) => error.fmt(f),
            Self::Query(name, error) => write!(f, "{name} query: {error}"),
        }
    }
}
impl std::error::Error for TreeSitterError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Language(e) => Some(e),
            Self::Query(_, e) => Some(e),
        }
    }
}

/// Validated language, editor metadata and compiled queries shared by sessions.
pub struct TreeSitterLanguageConfig {
    id: &'static str,
    name: &'static str,
    language: Language,
    highlights: Query,
    styles: Vec<Option<TreeSitterCaptureStyle>>,
    folds: Option<Query>,
    scopes: Option<Query>,
    brackets: Option<Query>,
    locals: Option<Query>,
    line: Option<&'static str>,
    block: Option<(&'static str, &'static str)>,
    pairs: &'static [(char, char)],
    incremental_splice: bool,
}
fn query_is_local(query: &Query) -> bool {
    (0..query.pattern_count()).all(|i| query.is_pattern_rooted(i) && !query.is_pattern_non_local(i))
}
impl fmt::Debug for TreeSitterLanguageConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TreeSitterLanguageConfig")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}
impl TreeSitterLanguageConfig {
    /// Validate a grammar and compile its highlighting patterns once.
    pub fn new(
        id: &'static str,
        name: &'static str,
        language: Language,
        highlights: &str,
    ) -> Result<Self, TreeSitterError> {
        Parser::new()
            .set_language(&language)
            .map_err(TreeSitterError::Language)?;
        let highlights = Query::new(&language, highlights)
            .map_err(|e| TreeSitterError::Query("highlights", e))?;
        let styles = highlights
            .capture_names()
            .iter()
            .map(|name| TreeSitterCaptureStyle::for_capture(name))
            .collect();
        let incremental_splice = query_is_local(&highlights);
        Ok(Self {
            id,
            name,
            language,
            highlights,
            styles,
            folds: None,
            scopes: None,
            brackets: None,
            locals: None,
            line: None,
            block: None,
            pairs: &[('(', ')'), ('[', ']'), ('{', '}')],
            incremental_splice,
        })
    }
    fn recompute_incremental_splice(&mut self) {
        self.incremental_splice = query_is_local(&self.highlights)
            && self.folds.as_ref().is_none_or(query_is_local)
            && self.scopes.as_ref().is_none_or(query_is_local)
            && self.brackets.as_ref().is_none_or(query_is_local);
    }
    /// Capture multiline declarations with `@scope` or a semantic `@scope.*` tag.
    pub fn with_scopes_query(mut self, source: &str) -> Result<Self, TreeSitterError> {
        self.scopes = Some(
            Query::new(&self.language, source).map_err(|e| TreeSitterError::Query("scopes", e))?,
        );
        self.recompute_incremental_splice();
        Ok(self)
    }
    /// Compile `@fold` or `@fold.*` captures.
    pub fn with_folds_query(mut self, source: &str) -> Result<Self, TreeSitterError> {
        self.folds = Some(
            Query::new(&self.language, source).map_err(|e| TreeSitterError::Query("folds", e))?,
        );
        self.recompute_incremental_splice();
        Ok(self)
    }
    /// Compile `@open` and `@close` captures paired in a single match.
    pub fn with_brackets_query(mut self, source: &str) -> Result<Self, TreeSitterError> {
        self.brackets = Some(
            Query::new(&self.language, source)
                .map_err(|e| TreeSitterError::Query("brackets", e))?,
        );
        self.recompute_incremental_splice();
        Ok(self)
    }
    /// Compile the host's lexical scope and definition patterns.
    pub fn with_locals_query(mut self, source: &str) -> Result<Self, TreeSitterError> {
        self.locals = Some(
            Query::new(&self.language, source).map_err(|e| TreeSitterError::Query("locals", e))?,
        );
        Ok(self)
    }
    /// Optional locals query for host symbol consumers.
    pub fn locals_query(&self) -> Option<&Query> {
        self.locals.as_ref()
    }
    /// Configure comment commands.
    pub fn with_comments(
        mut self,
        line: Option<&'static str>,
        block: Option<(&'static str, &'static str)>,
    ) -> Self {
        self.line = line;
        self.block = block;
        self
    }
    /// Set the delimiter pairs recognized by the editor.
    pub fn with_bracket_pairs(mut self, pairs: &'static [(char, char)]) -> Self {
        self.pairs = pairs;
        self
    }
    /// Override one exact capture name, including a custom capture.
    pub fn with_capture_style(mut self, name: &str, style: TreeSitterCaptureStyle) -> Self {
        if let Some(index) = self
            .highlights
            .capture_index_for_name(name.trim_start_matches('@'))
        {
            self.styles[index as usize] = Some(style);
        }
        self
    }
    /// Returns whether every configured query has only single-rooted, strictly local patterns,
    /// permitting sound incremental subtree splicing across top-level AST child boundaries.
    pub(crate) fn supports_incremental_splice(&self) -> bool {
        self.incremental_splice
    }
}

/// A cloneable provider. Parsing state is private to each document session.
#[derive(Debug, Clone)]
pub struct TreeSitterGrammar(Arc<TreeSitterLanguageConfig>);
impl TreeSitterGrammar {
    /// Install a validated configuration.
    pub fn new(config: impl Into<Arc<TreeSitterLanguageConfig>>) -> Self {
        Self(config.into())
    }
    /// Shared configuration for creating typed sessions.
    pub fn config(&self) -> &Arc<TreeSitterLanguageConfig> {
        &self.0
    }
    /// The bundled Fret grammar and its checked-in queries.
    #[cfg(feature = "lang-fret")]
    pub fn fret() -> Self {
        use tree_sitter_fret as fret;
        static CONFIG: std::sync::OnceLock<Arc<TreeSitterLanguageConfig>> =
            std::sync::OnceLock::new();
        Self(
            CONFIG
                .get_or_init(|| {
                    let config = TreeSitterLanguageConfig::new(
                        "fret",
                        "Fret",
                        fret::LANGUAGE.into(),
                        fret::HIGHLIGHTS_QUERY,
                    )
                    .and_then(|c| c.with_folds_query(fret::FOLDS_QUERY))
                    .and_then(|c| c.with_scopes_query("
                        [(component_declaration) (skin_declaration) (theme_declaration) (tokens_declaration)] @scope.component
                        (function_declaration) @scope.function
                        [(struct_declaration) (enum_declaration)] @scope.type
                        (mod_override) @scope.module
                        [(keymap_declaration) (choreography) (keyframes_declaration) (node_body) (handler_body)] @scope.block"))
                    .and_then(|c| c.with_brackets_query(fret::BRACKETS_QUERY))
                    .and_then(|c| c.with_locals_query(fret::LOCALS_QUERY))
                    .expect("bundled Fret grammar and queries must agree");
                    Arc::new(
                        config
                            .with_comments(Some("//"), Some(("/*", "*/")))
                            .with_bracket_pairs(&[('(', ')'), ('[', ']'), ('{', '}'), ('<', '>')]),
                    )
                })
                .clone(),
        )
    }
}
impl SyntaxProvider for TreeSitterGrammar {
    fn id(&self) -> &'static str {
        self.0.id
    }
    fn name(&self) -> &'static str {
        self.0.name
    }
    fn line_comment(&self) -> Option<&'static str> {
        self.0.line
    }
    fn block_comment(&self) -> Option<(&'static str, &'static str)> {
        self.0.block
    }
    fn bracket_pairs(&self) -> &'static [(char, char)] {
        self.0.pairs
    }
    fn create_session(&self) -> Option<Box<dyn IncrementalSyntaxSession>> {
        Some(Box::new(TreeSitterSession::new(self.0.clone())))
    }
    fn tokenize_line(&self, line: &str, _: u64, emit: &mut dyn FnMut(HighlightSpan)) -> u64 {
        let mut session = TreeSitterSession::new(self.0.clone());
        if let StepResult::Done(pass) = session.step(&Rope::from_text(line), StepBudget::UNLIMITED)
        {
            pass.iter_spans().for_each(emit);
        }
        0
    }
    // A negative CST lookup must not trigger a lexical scan of unrelated lines.
    fn matching_bracket(&self, _: &Rope, _: usize, _: usize) -> Option<usize> {
        None
    }
    fn expand_selection(&self, _: &Rope, range: std::ops::Range<usize>) -> std::ops::Range<usize> {
        range
    }
}
