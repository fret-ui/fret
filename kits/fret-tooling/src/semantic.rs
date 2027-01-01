//! Source-backed Fret indexing, language assistance and rename planning.

mod assist;
mod composition;
pub(crate) mod index;
mod module_scope;
mod projection;
mod rename;

use fret_data::asset::Visibility;
use fret_syntax::{LineIndex, Parse, SyntaxKind, TextRange};

use crate::source::{ByteSpan, Position, TextEdit, sha256};

pub use assist::{Completion, CompletionKind, Hover, complete, hover, hover_projection};
pub(crate) use assist::{DescriptorSite, DescriptorSiteKind};
pub use composition::grouped_forwarding_at;
pub use index::{deprecation, documentation, skin_expression};
pub use module_scope::{ImportedSymbol, SymbolSite};
pub(crate) use projection::{ProjectedTag, imported_document, resolve_projected_tag};
pub use rename::{Projection, RenameDocument, RenameError, plan_rename, plan_rename_with_catalog};

/// Source range represented in both byte and editor coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// Half-open UTF-8 byte range.
    pub bytes: ByteSpan,
    /// Inclusive zero-based UTF-16 position.
    pub start: Position,
    /// Exclusive zero-based UTF-16 position.
    pub end: Position,
}

/// Navigable source range pinned to a document revision.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    pub(crate) uri: String,
    pub(crate) revision: String,
    pub(crate) span: Span,
}

impl Location {
    /// Document containing this range.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Content version used to compute the coordinates.
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// Byte range and corresponding editor positions.
    pub fn span(&self) -> Span {
        self.span
    }

    /// Pins the span to the indexed document revision.
    pub fn new(index: &DocumentIndex, span: Span) -> Self {
        Self {
            uri: index.uri().to_owned(),
            revision: index.revision().to_owned(),
            span,
        }
    }
}

/// Declaration category used for name resolution and editor queries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SymbolKind {
    /// Namespace assigned to an imported module.
    ImportAlias,
    /// Local alias for one selected import.
    SelectiveAlias,
    /// Component available for instantiation.
    Template,
    /// Formal input of a callable or template.
    Param,
    /// Retained mutable value.
    State,
    /// Derived value computed from dependencies.
    Computed,
    /// Namespace grouping host declarations.
    Bus,
    /// Value supplied by the host.
    Extern,
    /// Operation dispatched to the host.
    Action,
    /// Named reference to a UI node.
    Handle,
    /// Nominal enumeration type.
    Enum,
    /// Variant declared by an enumeration.
    EnumCase,
    /// Named structure type.
    Record,
    /// Alternative name for a type.
    TypeAlias,
    /// Generic type introduced by a declaration.
    TypeParameter,
    /// Value shared through a context scope.
    Context,
    /// Callable pure function.
    Function,
    /// Module constant binding.
    Constant,
    /// Named member of a structured value.
    Field,
    /// Event exposed by a component.
    Event,
    /// Computed component output.
    Output,
    /// Reusable visual rule set.
    Skin,
    /// Named collection of token values.
    Theme,
    /// Schema defining available design tokens.
    TokenSchema,
    /// Alternative name for a token schema.
    TokenAlias,
    /// Individual design token.
    Token,
    /// Insertion point for caller content.
    Slot,
    /// Part exposed to callers.
    PublicPart,
    /// Controller part local to its owner.
    PrivatePart,
    /// Local name introduced by a slot fill.
    SlotBinding,
    /// Lexically scoped value binding.
    Local,
    /// Named sequence of animation frames.
    Keyframes,
    /// Named group of key bindings.
    Keymap,
}

/// Indexed declaration with lexical scope and authoring metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    pub(crate) name: String,
    pub(crate) kind: SymbolKind,
    pub(crate) span: Span,
    pub(crate) declaration: Span,
    pub(crate) scope: ByteSpan,
    pub(crate) exported: bool,
    pub(crate) visibility: Visibility,
    pub(crate) documentation: Option<String>,
    pub(crate) deprecation: Option<Deprecation>,
}

impl Symbol {
    /// Projects the declaration name onto a new source span.
    pub fn with_span(mut self, span: Span) -> Self {
        self.span = span;
        self
    }

    /// Declared spelling used for lookup.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Namespace and role of the declaration.
    pub fn kind(&self) -> SymbolKind {
        self.kind
    }

    /// Range of the declared name.
    pub fn span(&self) -> Span {
        self.span
    }

    /// Range of the enclosing declaration.
    pub fn declaration(&self) -> Span {
        self.declaration
    }

    /// Byte interval in which the name is visible.
    pub fn scope(&self) -> ByteSpan {
        self.scope
    }

    /// Whether visibility extends beyond the declaring module.
    pub fn exported(&self) -> bool {
        self.exported
    }

    /// Declared access level including package scope.
    pub fn visibility(&self) -> Visibility {
        self.visibility
    }

    /// Text collected from leading documentation comments.
    pub fn documentation(&self) -> Option<&str> {
        self.documentation.as_deref()
    }

    /// Metadata from a deprecation suffix, if present.
    pub fn deprecation(&self) -> Option<&Deprecation> {
        self.deprecation.as_ref()
    }
}

/// User-facing details of a deprecated declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Deprecation {
    pub(crate) note: Option<String>,
    pub(crate) since: Option<String>,
}

impl Deprecation {
    /// Optional migration advice supplied by the author.
    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }

    /// Version at which the declaration became deprecated.
    pub fn since(&self) -> Option<&str> {
        self.since.as_deref()
    }

    /// Formats the deprecation notice for Markdown hover text.
    pub fn markdown(&self) -> String {
        let mut text = String::from("**Deprecated**");
        if let Some(since) = &self.since {
            text.push_str(" since ");
            text.push_str(since);
        }
        if let Some(note) = &self.note {
            text.push_str("\n\n");
            text.push_str(note);
        }
        text
    }
}

/// Syntactic use that determines how a reference resolves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceKind {
    /// Namespace used to qualify an imported name.
    ImportAlias,
    /// Name selected from an imported module.
    ImportItem,
    /// Component or tag at an instantiation site.
    Node,
    /// Read of a value in an expression.
    Value,
    /// Reference to a declared constant.
    Constant,
    /// Target of a writable operation.
    Write,
    /// Function invoked by an expression.
    Call,
    /// Action targeted by an emission.
    Action,
    /// Use of a named node reference.
    Handle,
    /// Schema or alias at the head of a token path.
    TokenRoot,
    /// Token addressed through a path.
    Token,
    /// Type used by an annotation or argument.
    Type,
    /// Qualifier identifying a type namespace.
    TypeQualifier,
    /// Context named at a provider or consumer.
    Context,
    /// Variant selected by an expression or pattern.
    EnumCase,
    /// Skin applied at a use site.
    Skin,
    /// Theme selected for a subtree.
    Theme,
    /// Animation sequence selected for playback.
    Keyframes,
    /// Argument naming a formal parameter.
    Param,
    /// Event named by a handler.
    Event,
    /// Read of a component output port.
    Output,
    /// Slot named by caller-supplied content.
    Slot,
    /// Reference to a part exposed by a component.
    PublicPart,
    /// Inner part referenced by an export.
    PartExport,
}

/// Identifier occurrence awaiting or participating in resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    /// Referenced spelling without its optional qualifier.
    pub name: String,
    /// Namespace or owner preceding the referenced name.
    pub qualifier: Option<String>,
    /// Lookup context for this occurrence.
    pub kind: ReferenceKind,
    /// Source range of the occurrence.
    pub span: Span,
    pub(crate) owner: Option<String>,
    slot_payload: bool,
}

/// Imported module and its contribution to the document scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    pub(crate) path: String,
    pub(crate) span: Span,
    pub(crate) alias: Option<String>,
    pub(crate) scope: ByteSpan,
    pub(crate) exported: bool,
    pub(crate) visibility: Visibility,
    pub(crate) selection: Option<Vec<ImportSelection>>,
}

impl Import {
    /// Module path extracted from the import.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Source location of the import path.
    pub fn span(&self) -> Span {
        self.span
    }

    /// Local namespace alias when present.
    pub fn alias(&self) -> Option<&str> {
        self.alias.as_deref()
    }

    /// Byte range in which the import contributes names.
    pub fn scope(&self) -> ByteSpan {
        self.scope
    }

    /// Whether the import is re-exported beyond this module.
    pub fn exported(&self) -> bool {
        self.exported
    }

    /// Access level of the imported surface.
    pub fn visibility(&self) -> Visibility {
        self.visibility
    }

    /// Explicitly selected names, absent for an unfiltered import.
    pub fn selection(&self) -> Option<&[ImportSelection]> {
        self.selection.as_deref()
    }
}

/// One name selected from an imported module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportSelection {
    pub(crate) name: String,
    pub(crate) span: Span,
    pub(crate) alias: Option<Span>,
}

impl ImportSelection {
    /// Spelling in the source module.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Location of the selected identifier.
    pub fn span(&self) -> Span {
        self.span
    }

    /// Location of the optional local spelling.
    pub fn alias(&self) -> Option<Span> {
        self.alias
    }
}

/// Indexed syntax construct with an optional identifying name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Construct {
    pub(crate) kind: SyntaxKind,
    pub(crate) span: Span,
    pub(crate) name: Option<String>,
    pub(crate) name_span: Option<Span>,
}

impl Construct {
    /// Grammar production represented by the construct.
    pub fn kind(&self) -> SyntaxKind {
        self.kind
    }

    /// Range covering the complete construct.
    pub fn span(&self) -> Span {
        self.span
    }

    /// Identifying spelling when this construct is named.
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    /// Location of the identifying spelling.
    pub fn name_span(&self) -> Option<Span> {
        self.name_span
    }
}

/// One physical source revision, with CST-derived declarations and references.
#[derive(Clone, Debug)]
pub struct DocumentIndex {
    uri: String,
    revision: String,
    parse: Parse,
    lines: LineIndex,
    imports: Vec<Import>,
    symbols: Vec<Symbol>,
    references: Vec<Reference>,
    constructs: Vec<Construct>,
}

impl DocumentIndex {
    /// Parses and indexes one physical document, retaining recovered syntax.
    pub fn new(uri: impl Into<String>, source: &str) -> Self {
        Self::from_parse(uri, fret_syntax::parse(source))
    }

    /// Index an existing module parse, including any recovered items.
    pub fn from_parse(uri: impl Into<String>, parse: Parse) -> Self {
        Self::build(uri.into(), parse, None)
    }

    fn build(uri: String, parse: Parse, previous: Option<(&Self, usize)>) -> Self {
        let mut index = Self {
            uri,
            revision: sha256(parse.source().as_bytes()),
            lines: parse.line_index(),
            parse,
            imports: Vec::new(),
            symbols: Vec::new(),
            references: Vec::new(),
            constructs: Vec::new(),
        };
        index.collect(previous);
        index
    }

    /// Returns the physical document identity used by projections.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Returns the SHA-256 version of the indexed source.
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// Borrows the text backing all indexed ranges.
    pub fn source(&self) -> &str {
        self.parse.source()
    }

    /// Borrows the syntax snapshot used to build this index.
    pub fn parse(&self) -> &Parse {
        &self.parse
    }

    /// Lists module imports and re-exports in the indexed revision.
    pub fn imports(&self) -> &[Import] {
        &self.imports
    }

    /// Borrows declarations and their scope metadata.
    pub fn symbols(&self) -> &[Symbol] {
        &self.symbols
    }

    /// Find a declaration at its authored name. An implicit outer slot uses
    /// the fill key as its location, while that token names the inner slot.
    pub fn declaration_at(&self, offset: usize) -> Option<SymbolSite<'_>> {
        self.symbols
            .iter()
            .position(|symbol| {
                hits(symbol.span.bytes, offset)
                    && symbol.declaration.bytes.start <= symbol.span.bytes.start
            })
            .map(|id| SymbolSite { index: self, id })
    }

    /// Borrows recorded identifier uses and their lookup roles.
    pub fn references(&self) -> &[Reference] {
        &self.references
    }

    /// Returns syntax sites collected for structural queries.
    pub fn constructs(&self) -> &[Construct] {
        &self.constructs
    }

    /// Converts a zero-based UTF-16 position to a UTF-8 byte boundary.
    pub fn byte_offset(&self, position: Position) -> Option<usize> {
        let offset = self.lines.utf16_offset(fret_syntax::Position {
            line: position.line.try_into().ok()?,
            column: position.character.try_into().ok()?,
        })?;
        Some(offset as usize)
    }

    /// Converts a UTF-8 byte boundary to a zero-based UTF-16 position.
    pub fn position(&self, offset: usize) -> Option<Position> {
        let position = self.lines.utf16_position(offset.try_into().ok()?)?;
        Some(Position {
            line: position.line as usize,
            character: position.column as usize,
        })
    }

    /// Adds editor coordinates to a syntax range if both endpoints resolve.
    pub fn span(&self, range: TextRange) -> Option<Span> {
        let bytes = bytes(range);
        Some(Span {
            bytes,
            start: self.position(bytes.start)?,
            end: self.position(bytes.end)?,
        })
    }

    /// Checks the revision and byte boundaries before incrementally rebuilding the index.
    pub fn reparse(
        &self,
        revision: &str,
        edit: &TextEdit,
    ) -> Result<Self, crate::source::EditError> {
        use crate::source::EditError;

        if revision != self.revision() {
            return Err(EditError::Stale);
        }
        let invalid = EditError::InvalidSpan {
            start: edit.start,
            end: edit.end,
        };
        self.source()
            .get(edit.start..edit.end)
            .ok_or(invalid.clone())?;
        let start = u32::try_from(edit.start).map_err(|_| invalid.clone())?;
        let end = u32::try_from(edit.end).map_err(|_| invalid)?;
        let parse = fret_syntax::reparse_incremental(
            &self.parse,
            fret_syntax::TextEdit::new(TextRange::new(start, end), edit.replacement.clone()),
        );
        match parse
            .diagnostics()
            .last()
            .map(|diagnostic| diagnostic.code())
        {
            Some(fret_syntax::DiagnosticCode::ByteLimitExceeded) => {
                return Err(EditError::ByteLimitExceeded);
            }
            Some(fret_syntax::DiagnosticCode::InvalidEdit) => {
                return Err(EditError::InvalidSpan {
                    start: edit.start,
                    end: edit.end,
                });
            }
            _ => {}
        }
        Ok(Self::build(
            self.uri.clone(),
            parse,
            Some((self, edit.start)),
        ))
    }
}

pub(crate) fn bytes(range: TextRange) -> ByteSpan {
    ByteSpan {
        start: range.start as usize,
        end: range.end as usize,
    }
}

fn covers(span: ByteSpan, offset: usize) -> bool {
    span.start <= offset && offset <= span.end
}

fn hits(span: ByteSpan, offset: usize) -> bool {
    span.start <= offset && offset < span.end
}
