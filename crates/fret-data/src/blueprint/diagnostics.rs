use std::{fmt, sync::Arc};

use smol_str::SmolStr;

use super::{SourceSnapshot, SourceSpan};
use crate::sandbox::ValidationKind;

#[derive(Debug, Clone, PartialEq, Eq)]
/// A source-located compiler or validation diagnostic.
pub struct Diagnostic {
    /// Byte range and blueprint file identifier.
    pub span: SourceSpan,
    /// Physical source URI, when available.
    pub uri: Option<SmolStr>,
    /// Line reported in the source file.
    pub line: usize,
    /// Column reported in the source line.
    pub column: usize,
    /// Excerpt associated with the diagnostic.
    pub snippet: SmolStr,
    /// Human-readable description of the issue.
    pub message: String,
    /// Suggested replacement or remediation, when available.
    pub suggestion: Option<SmolStr>,
    related: Vec<Diagnostic>,
    source: Arc<SourceSnapshot>,
}

impl Diagnostic {
    pub(crate) fn new(
        source: Arc<SourceSnapshot>,
        span: SourceSpan,
        message: String,
        suggestion: Option<SmolStr>,
    ) -> Self {
        let (line, column, snippet) = source.location(span.start);
        Self {
            span,
            uri: source.uri().map(|uri| uri.as_str().into()),
            line,
            column,
            snippet,
            message,
            suggestion,
            related: Vec::new(),
            source,
        }
    }

    /// Secondary locations in the linked source snapshots.
    pub fn related(&self) -> &[Diagnostic] {
        &self.related
    }

    #[cfg(feature = "source")]
    pub(super) fn with_related(mut self, related: Vec<Self>) -> Self {
        self.related = related;
        self
    }

    /// The exact source pinned by this diagnostic, even after subsequent saves.
    pub fn source(&self) -> &SourceSnapshot {
        &self.source
    }

    /// Formats the canonical file name and one-based Unicode scalar coordinates.
    pub fn location(&self) -> impl fmt::Display + '_ {
        DiagnosticLocation(self)
    }
}

struct DiagnosticLocation<'a>(&'a Diagnostic);

impl fmt::Display for DiagnosticLocation<'_> {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        let diagnostic = self.0;
        write!(
            output,
            "{}:{}:{}",
            diagnostic.uri.as_deref().unwrap_or("<source>"),
            diagnostic.line,
            diagnostic.column,
        )
    }
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        let column = self.column.min(self.snippet.chars().count() + 1);
        write!(
            output,
            "{}: {}\n{}\n{caret:>column$}",
            self.location(),
            self.message,
            self.snippet,
            caret = '^'
        )?;
        if let Some(suggestion) = &self.suggestion {
            write!(output, "\n  {suggestion}")?;
        }
        Ok(())
    }
}

#[derive(Debug)]
/// A blueprint parse, link, validation, or mount failure.
#[non_exhaustive]
pub struct BlueprintError {
    /// Primary source location of the error.
    pub span: SourceSpan,
    /// Human-readable error summary.
    pub message: String,
    /// Additional source-located diagnostics.
    pub diagnostics: Vec<Diagnostic>,
    pub(crate) kind: ValidationKind,
}

impl BlueprintError {
    /// Creates an error with a primary location and message.
    pub fn new(span: SourceSpan, message: impl Into<String>) -> Self {
        Self {
            span,
            message: message.into(),
            diagnostics: Vec::new(),
            kind: ValidationKind::Blueprint,
        }
    }

    /// Returns the structured controller attachment error, when present.
    pub fn control_attachment(&self) -> Option<crate::schema::ControlAttachError> {
        match &self.kind {
            ValidationKind::ControlAttachment(error) => Some(**error),
            _ => None,
        }
    }

    /// Returns whether the host omitted an input seat role required by the blueprint.
    pub fn is_unknown_input_seat_role(&self) -> bool {
        matches!(self.kind, ValidationKind::UnknownInputSeatRole)
    }

    pub(crate) fn with_source(mut self, source: Arc<SourceSnapshot>) -> Self {
        self.diagnostics.push(Diagnostic::new(
            source,
            self.span,
            self.message.clone(),
            None,
        ));
        self
    }
}

impl From<crate::schema::ControlAttachError> for BlueprintError {
    fn from(error: crate::schema::ControlAttachError) -> Self {
        let mut diagnostic = Self::new(error.span(), error.to_string());
        diagnostic.kind = ValidationKind::ControlAttachment(Box::new(error));
        diagnostic
    }
}

impl std::error::Error for BlueprintError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            ValidationKind::ControlAttachment(error) => Some(error.as_ref()),
            _ => None,
        }
    }
}

impl fmt::Display for BlueprintError {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.diagnostics.is_empty() {
            return write!(output, "{} ({:?})", self.message, self.span);
        }
        for (index, diagnostic) in self.diagnostics.iter().enumerate() {
            if index != 0 {
                writeln!(output)?;
            }
            write!(output, "{diagnostic}")?;
        }
        Ok(())
    }
}
