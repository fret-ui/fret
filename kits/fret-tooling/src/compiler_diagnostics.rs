use std::{collections::BTreeMap, fmt, sync::Arc};

use fret_data::{
    BlueprintError, UiBlueprint,
    asset::AssetProvider,
    patch::{CompiledModule, CustomTagSpec},
};
use fret_syntax::{
    SyntaxKind as K,
    ast::{self, AstNode, Expr},
};
use serde::{Deserialize, Serialize};

use crate::{ByteSpan, EditError, Source, TextEdit};

/// Importance assigned to a diagnostic by the checker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    /// Problem that prevents a successful check.
    Error,
    /// Advisory finding that permits checking to continue.
    Warning,
}

/// Editor presentation metadata for a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DiagnosticTag {
    /// Marks the affected source as deprecated.
    Deprecated,
}

/// Secondary source location explaining a diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RelatedSpan {
    pub(crate) uri: String,
    pub(crate) span: ByteSpan,
    pub(crate) message: String,
}

impl RelatedSpan {
    /// Relates a byte range in another document to the primary diagnostic.
    pub fn new(uri: String, span: ByteSpan, message: String) -> Self {
        Self { uri, span, message }
    }

    /// Document containing the related location.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// Half-open UTF-8 byte range in that document.
    pub fn span(&self) -> ByteSpan {
        self.span
    }

    /// Explanation of the relationship to the primary location.
    pub fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn at(
        snapshot: Option<&fret_data::SourceSnapshot>,
        span: fret_data::SourceSpan,
        uri: &str,
        message: &str,
    ) -> Self {
        Self {
            uri: snapshot
                .and_then(fret_data::SourceSnapshot::uri)
                .map_or(uri, |uri| uri.as_str())
                .to_owned(),
            span: span.into(),
            message: message.to_owned(),
        }
    }
}

/// Confidence and completeness of a proposed source change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Applicability {
    /// The supplied edits can be applied automatically.
    MachineApplicable,
    /// The proposed replacement requires review.
    MaybeIncorrect,
    /// The replacement contains values the author must supply.
    HasPlaceholders,
    /// No assessment of the suggested change is available.
    Unspecified,
}

/// Tooling finding with source coordinates and optional remediation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    /// Reporting level for this finding.
    pub severity: Severity,
    /// Diagnostic or lint rule identifier.
    pub code: &'static str,
    #[serde(flatten)]
    lint: Option<LintMetadata>,
    /// Presentation hints such as deprecated usage.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<DiagnosticTag>,
    /// Document containing the primary location.
    pub uri: String,
    /// Source revision for the byte offsets, when known.
    pub version: Option<String>,
    /// Primary half-open range in UTF-8 bytes.
    pub span: ByteSpan,
    /// Explanation of the finding.
    pub message: String,
    /// Proposed correction or help text for the author.
    pub fix: Option<String>,
    #[serde(skip)]
    help_only: bool,
    /// Replacement operations for the affected source revision.
    pub edits: Vec<TextEdit>,
    /// Supporting locations, possibly in other files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub related_spans: Vec<RelatedSpan>,
    #[serde(skip)]
    related_source_versions: BTreeMap<String, String>,
    /// Assessment of whether the supplied fix can be automated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applicability: Option<Applicability>,
    /// One-based display line for text diagnostics.
    #[serde(skip)]
    pub line: usize,
    /// One-based display column for text diagnostics.
    #[serde(skip)]
    pub column: usize,
    #[serde(skip)]
    snippet: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct LintMetadata {
    rule: &'static str,
    group: &'static str,
    help: String,
    rule_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    fix_hint: Option<&'static str>,
}

impl Diagnostic {
    /// Explanation metadata for IDE diagnostics.
    pub fn lint_info(&self) -> Option<(&str, &str, &str)> {
        self.lint
            .as_ref()
            .map(|lint| (lint.rule, lint.group, lint.help.as_str()))
    }

    /// Stable documentation URL when this diagnostic corresponds to a registered lint rule.
    pub fn rule_url(&self) -> Option<&str> {
        self.lint.as_ref().map(|lint| lint.rule_url.as_str())
    }

    /// General documented remediation guidance from the lint registry, distinct from machine `fix`.
    pub fn fix_hint(&self) -> Option<&str> {
        self.lint.as_ref().and_then(|lint| lint.fix_hint)
    }

    pub(crate) fn at_source(
        source: &Source,
        span: ByteSpan,
        code: &'static str,
        message: String,
    ) -> Self {
        let mut result = Self::new(
            source.uri(),
            Some(source.version().to_owned()),
            span,
            message,
            Severity::Error,
        );
        result.code = code;
        result.locate(source);
        result
    }

    /// Creates a tagged deprecation warning pinned to a source revision.
    pub fn deprecated_usage(uri: &str, version: &str, span: ByteSpan, message: String) -> Self {
        let mut diagnostic = Self::new(
            uri,
            Some(version.to_owned()),
            span,
            message,
            Severity::Warning,
        );
        diagnostic.mark_deprecated();
        diagnostic
    }

    fn mark_deprecated(&mut self) {
        self.code = "W002_DEPRECATED";
        self.tags.push(DiagnosticTag::Deprecated);
    }

    /// One line with one-based Unicode scalar coordinates. Control characters are removed.
    pub fn compact(&self) -> String {
        let one_line = |value: &str| {
            value
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .replace(char::is_control, "")
        };
        let code = self.code;
        let message = one_line(&self.message);
        let label = if self.help().is_some() { "help" } else { "fix" };
        let fix = self
            .fix
            .as_deref()
            .map_or_else(String::new, |fix| format!(" | {label}: {}", one_line(fix)));
        let uri = self.uri.replace(char::is_control, "");
        format!(
            "{uri}:{}:{} [{code}] {message}{fix}",
            self.line, self.column
        )
    }

    /// Serializes the diagnostic list as a compact JSON array.
    pub fn render_json(diagnostics: &[Self]) -> serde_json::Result<String> {
        serde_json::to_string(diagnostics)
    }

    /// Renders diagnostics as OASIS SARIF v2.1.0 with stable rule URLs and fix hints.
    pub fn render_sarif(diagnostics: &[Self], tool_version: &str) -> serde_json::Result<String> {
        use std::collections::BTreeSet;

        let mut seen_rules = BTreeSet::new();
        let mut rules = Vec::new();
        for item in diagnostics {
            if !seen_rules.insert(item.code) {
                continue;
            }
            if let Some(spec) = fret_compiler::find_lint_rule(item.code) {
                let doc = spec.explanation();
                let default_level = match spec.default_level() {
                    fret_compiler::LintLevel::Allow => "none",
                    fret_compiler::LintLevel::Warn => "warning",
                    fret_compiler::LintLevel::Deny | fret_compiler::LintLevel::Forbid => "error",
                };
                let url = spec.doc_url();
                let mut rule = serde_json::Map::new();
                rule.insert("id".into(), serde_json::Value::String(spec.name().into()));
                rule.insert("name".into(), serde_json::Value::String(spec.name().into()));
                rule.insert(
                    "shortDescription".into(),
                    serde_json::json!({ "text": spec.summary() }),
                );
                if let Some(doc) = doc {
                    rule.insert(
                        "fullDescription".into(),
                        serde_json::json!({ "text": doc.rationale }),
                    );
                    rule.insert(
                        "help".into(),
                        serde_json::json!({
                            "text": format!("{}\n\nRun: fret check --explain {}", doc.fix, spec.name()),
                        }),
                    );
                }
                rule.insert("helpUri".into(), serde_json::Value::String(url));
                rule.insert(
                    "defaultConfiguration".into(),
                    serde_json::json!({ "level": default_level }),
                );
                let mut props = serde_json::Map::new();
                props.insert(
                    "group".into(),
                    serde_json::Value::String(spec.group().as_str().into()),
                );
                props.insert("tags".into(), serde_json::json!([spec.group().as_str()]));
                if let Some(doc) = doc {
                    props.insert("fixHint".into(), serde_json::Value::String(doc.fix.into()));
                }
                rule.insert("properties".into(), serde_json::Value::Object(props));
                rules.push(serde_json::Value::Object(rule));
            } else {
                rules.push(serde_json::json!({
                    "id": item.code,
                }));
            }
        }

        let results: Vec<_> = diagnostics
            .iter()
            .map(|item| {
                let level = match item.severity {
                    Severity::Error => "error",
                    Severity::Warning => "warning",
                };
                let mut region = serde_json::Map::new();
                region.insert("startLine".into(), serde_json::json!(item.line.max(1)));
                region.insert("startColumn".into(), serde_json::json!(item.column.max(1)));
                if item.span.end > item.span.start {
                    region.insert("byteOffset".into(), serde_json::json!(item.span.start));
                    region.insert(
                        "byteLength".into(),
                        serde_json::json!(item.span.end - item.span.start),
                    );
                }
                let mut result = serde_json::Map::new();
                result.insert("ruleId".into(), serde_json::Value::String(item.code.into()));
                result.insert("level".into(), serde_json::Value::String(level.into()));
                result.insert(
                    "message".into(),
                    serde_json::json!({ "text": item.message }),
                );
                result.insert(
                    "locations".into(),
                    serde_json::json!([{
                        "physicalLocation": {
                            "artifactLocation": { "uri": item.uri.replace('\\', "/") },
                            "region": serde_json::Value::Object(region),
                        }
                    }]),
                );
                if !item.related_spans.is_empty() {
                    let related: Vec<_> = item
                        .related_spans
                        .iter()
                        .enumerate()
                        .map(|(index, span)| {
                            let mut rel_region = serde_json::Map::new();
                            rel_region
                                .insert("byteOffset".into(), serde_json::json!(span.span.start));
                            rel_region.insert(
                                "byteLength".into(),
                                serde_json::json!(span.span.end.saturating_sub(span.span.start)),
                            );
                            serde_json::json!({
                                "id": index + 1,
                                "message": { "text": span.message },
                                "physicalLocation": {
                                    "artifactLocation": { "uri": span.uri.replace('\\', "/") },
                                    "region": serde_json::Value::Object(rel_region),
                                }
                            })
                        })
                        .collect();
                    result.insert("relatedLocations".into(), serde_json::Value::Array(related));
                }
                let mut props = serde_json::Map::new();
                if let Some(url) = item.rule_url() {
                    props.insert("ruleUrl".into(), serde_json::Value::String(url.into()));
                }
                if let Some(hint) = item.fix_hint() {
                    props.insert("fixHint".into(), serde_json::Value::String(hint.into()));
                }
                if let Some(fix) = &item.fix {
                    props.insert("fix".into(), serde_json::Value::String(fix.clone()));
                }
                if !props.is_empty() {
                    result.insert("properties".into(), serde_json::Value::Object(props));
                }
                serde_json::Value::Object(result)
            })
            .collect();

        serde_json::to_string(&serde_json::json!({
            "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
            "version": "2.1.0",
            "runs": [{
                "tool": {
                    "driver": {
                        "name": "fret",
                        "version": tool_version,
                        "informationUri": "https://fret-ui.dev",
                        "rules": rules,
                    }
                },
                "results": results,
            }]
        }))
    }

    /// Guidance for authoring decisions that have no mechanical edit.
    pub fn help(&self) -> Option<&str> {
        self.fix
            .as_deref()
            .filter(|_| self.help_only && self.edits.is_empty())
    }

    pub(crate) fn set_help(&mut self, help: String) {
        self.fix = Some(help);
        self.help_only = true;
    }

    fn set_compiler_suggestion(&mut self, suggestion: String, source: Option<&str>) {
        if self.code == "E205"
            && let Some(edit) = source.and_then(|text| size_bound_edit(text, self.span))
        {
            self.fix = Some(suggestion);
            self.applicability = Some(Applicability::MachineApplicable);
            self.edits.push(edit);
        } else {
            self.set_help(suggestion);
        }
    }

    /// Map linked compiler paths to the exact loaded source revisions before publishing.
    pub fn resolve_related_sources<'a>(&mut self, lookup: impl Fn(&str) -> Option<&'a Source>) {
        self.resolve_related_targets(|path| {
            lookup(path).map(|source| (source.uri().to_owned(), Some(source.version().to_owned())))
        });
    }

    pub(crate) fn resolve_related_targets(
        &mut self,
        mut lookup: impl FnMut(&str) -> Option<(String, Option<String>)>,
    ) {
        for related in &mut self.related_spans {
            if related.uri != self.uri
                && let Some((uri, version)) = lookup(&related.uri)
            {
                related.uri = uri;
                if let Some(version) = version {
                    self.related_source_versions
                        .insert(related.uri.clone(), version);
                }
            }
        }
    }

    /// Content revision for resolving a related span against the corresponding source.
    pub fn related_span_version(&self, related: &RelatedSpan) -> Option<&str> {
        if related.uri == self.uri {
            self.version.as_deref()
        } else {
            self.related_source_versions
                .get(&related.uri)
                .map(String::as_str)
        }
    }

    /// Creates an error for a URI without a resolved version or location.
    pub fn unresolved(uri: &str, message: impl Into<String>) -> Self {
        Self::new(
            uri,
            None,
            ByteSpan::default(),
            message.into(),
            Severity::Error,
        )
    }

    fn new(
        uri: &str,
        version: Option<String>,
        span: ByteSpan,
        message: String,
        severity: Severity,
    ) -> Self {
        Self {
            severity,
            code: "E000_COMPILER",
            lint: None,
            tags: Vec::new(),
            uri: uri.into(),
            version,
            span,
            message,
            fix: None,
            help_only: false,
            edits: Vec::new(),
            related_spans: Vec::new(),
            related_source_versions: BTreeMap::new(),
            applicability: None,
            line: 1,
            column: 1,
            snippet: None,
        }
    }

    pub(crate) fn from_compiler(
        diagnostic: fret_compiler::CompilerDiagnostic,
        uri: &str,
        source: Option<&Source>,
    ) -> Self {
        let severity = match diagnostic.severity {
            fret_compiler::Severity::Error => Severity::Error,
            fret_compiler::Severity::Warning => Severity::Warning,
        };
        let span = diagnostic
            .span
            .map_or(ByteSpan::default(), |(start, end)| ByteSpan {
                start: start as usize,
                end: end as usize,
            });
        let mut result = Self::new(
            uri,
            source.map(|source| source.version().to_owned()),
            span,
            diagnostic.message,
            severity,
        );
        result.related_spans = diagnostic
            .related_spans
            .iter()
            .map(|related| RelatedSpan {
                uri: if related.path == diagnostic.path {
                    uri.to_owned()
                } else {
                    related.path.clone()
                },
                span: ByteSpan {
                    start: related.span.0 as usize,
                    end: related.span.1 as usize,
                },
                message: related.message.clone(),
            })
            .collect();
        result.set_compiler_code(&diagnostic.code);
        if let Some(suggestion) = diagnostic.suggestion {
            result.set_compiler_suggestion(suggestion, source.map(Source::text));
        }
        if let Some(source) = source {
            result.locate(source);
        }
        result
    }

    fn set_compiler_code(&mut self, code: &str) -> bool {
        if code == "deprecated" {
            self.mark_deprecated();
            return true;
        }
        self.code = compiler_code(code);
        self.lint = fret_compiler::find_lint_rule(code).map(|spec| LintMetadata {
            rule: spec.name(),
            group: spec.group().as_str(),
            help: format!("fret check --explain {}", spec.name()),
            rule_url: spec.doc_url(),
            fix_hint: spec.explanation().map(|doc| doc.fix),
        });
        self.code != "E000_COMPILER"
    }

    fn locate(&mut self, source: &Source) {
        if let Some((line, column, snippet)) = source.diagnostic_line(self.span.start) {
            self.line = line;
            self.column = column;
            self.snippet = Some(snippet.to_owned());
        }
    }
}

pub(crate) fn size_bound_axis(property: &str) -> Option<&'static str> {
    match property {
        "min_w" | "max_w" => Some("w"),
        "min_h" | "max_h" => Some("h"),
        _ => None,
    }
}

fn size_bound_edit(source: &str, span: ByteSpan) -> Option<TextEdit> {
    use crate::semantic::bytes;

    let parsed = fret_syntax::parse(source);
    if !parsed.is_ok() {
        return None;
    }
    let site = parsed.root().descendants().find(|node| {
        matches!(node.kind(), K::Actual | K::Property) && bytes(node.range()) == span
    })?;
    let (key, value) = if let Some(actual) = ast::Actual::cast(site.clone()) {
        let binding = actual.binding()?;
        if binding.mode() != Some(ast::BindingMode::Read) {
            return None;
        }
        (actual.key()?, binding.expression()?)
    } else {
        let property = ast::Property::cast(site.clone())?;
        (property.key()?, property.value()?)
    };
    let mut parent = site.parent()?;
    while parent.kind() == K::WhenBlock {
        parent = parent.parent()?;
    }
    let node = ast::Node::cast(parent.parent()?.clone())?;
    let property = key.identifier()?;
    let axis = size_bound_axis(property.text())?;
    let conflicts = |other: ast::SurfaceKey| {
        other.syntax().range() != key.syntax().range()
            && other.identifier().is_some_and(|identifier| {
                let other = identifier.text();
                other == axis
                    || matches!(other, "size" | "skin")
                    || size_bound_axis(other) == Some(axis)
            })
    };
    if node.actuals().is_some_and(|actuals| {
        actuals.spreads().next().is_some()
            || actuals
                .arguments()
                .filter_map(|arg| arg.key())
                .any(&conflicts)
    }) || node.items().any(|item| {
        if item.syntax().kind() == K::WhenBlock {
            item.syntax()
                .descendants()
                .filter_map(ast::Property::cast)
                .filter_map(|p| p.key())
                .any(&conflicts)
        } else {
            ast::Property::cast(item.syntax().clone())
                .and_then(|p| p.key())
                .is_some_and(&conflicts)
        }
    }) {
        return None;
    }

    let Expr::Literal(value) = value else {
        return None;
    };
    let length = value
        .value()
        .filter(|token| token.kind() == K::NumCandidate)?;
    let text = length.text();
    let unit = text.find(|c: char| !(c.is_ascii_digit() || matches!(c, '_' | '.')))?;
    let (number, unit) = text.split_at(unit);
    if !matches!(unit, "dp" | "px" | "rem" | "vw" | "vh" | "vmin" | "vmax")
        || !number.replace('_', "").parse::<f32>().ok()?.is_finite()
    {
        return None;
    }
    let clamp = if property.text().starts_with("min_") {
        format!("clamp({text}, .fit, .unbounded)")
    } else {
        format!("clamp(0dp, .fit, {text})")
    };
    let key = bytes(property.range());
    let value = bytes(length.range());
    let separator = source.get(key.end..value.start)?;
    Some(TextEdit {
        start: key.start,
        end: value.end,
        replacement: format!("{axis}{separator}{clamp}"),
    })
}

pub(crate) fn compiler_code(code: &str) -> &'static str {
    const CODES: &[&str] = &[
        "E101", "E102", "E103", "E104", "E105", "E108", "E109", "E201", "E202", "E204", "E205",
        "E206", "E207", "E210", "E211", "E212", "E213", "E214", "E215", "E216", "E301", "E309",
        "E310", "E407", "E408", "E409", "E410", "E411", "E412", "E413", "E414", "E415", "E416",
        "E417", "E504", "E505", "E507", "E601", "E602", "E603", "E604", "E605", "E606", "E607",
        "E608", "E609", "E610", "E611", "E612", "E613", "E614", "E615", "E616", "W601", "W602",
        "W603",
    ];
    CODES
        .iter()
        .copied()
        .find(|&known| known == code)
        .or_else(|| fret_compiler::find_lint_rule(code).map(|rule| rule.name()))
        .unwrap_or("E000_COMPILER")
}

impl fmt::Display for Diagnostic {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        let severity = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(output, "{severity}: {}", self.compact())?;
        if let Some(snippet) = &self.snippet {
            let column = self.column.min(snippet.chars().count() + 1);
            write!(output, "\n{snippet}\n{:>column$}", '^')?;
        }
        Ok(())
    }
}

/// Adapts parser, loader, and compiler diagnostics to one public wire format.
pub fn check_error(error: &BlueprintError, uri: &str, _tags: &[CustomTagSpec]) -> Vec<Diagnostic> {
    check_error_with_file_uris(error, uri, &BTreeMap::new())
}

/// Resolves file IDs for package-compiled snapshots that carry no embedded URI.
pub fn check_error_with_file_uris(
    error: &BlueprintError,
    uri: &str,
    file_uris: &BTreeMap<u32, &str>,
) -> Vec<Diagnostic> {
    if error.diagnostics.is_empty() {
        let uri = file_uris.get(&error.span.file_id).copied().unwrap_or(uri);
        let mut result = Diagnostic::unresolved(uri, &error.message);
        result.span = error.span.into();
        apply_code_prefix(&mut result);
        return vec![result];
    }
    error
        .diagnostics
        .iter()
        .map(|diagnostic| adapt_source_with_file_uris(diagnostic, uri, file_uris, Severity::Error))
        .collect()
}

fn adapt_source_with_file_uris(
    diagnostic: &fret_data::Diagnostic,
    uri: &str,
    file_uris: &BTreeMap<u32, &str>,
    severity: Severity,
) -> Diagnostic {
    let primary_uri = file_uris
        .get(&diagnostic.span.file_id)
        .copied()
        .unwrap_or(uri);
    let mut result = adapt_source(diagnostic, primary_uri, severity);
    for related in diagnostic.related() {
        let fallback = file_uris
            .get(&related.span.file_id)
            .copied()
            .unwrap_or(primary_uri);
        let span = RelatedSpan::at(
            Some(related.source()),
            related.span,
            fallback,
            &related.message,
        );
        result
            .related_source_versions
            .insert(span.uri.clone(), crate::sha256(related.source().bytes()));
        result.related_spans.push(span);
    }
    result
}

fn adapt_source(diagnostic: &fret_data::Diagnostic, uri: &str, severity: Severity) -> Diagnostic {
    let bytes = diagnostic.source().bytes();
    let mut result = Diagnostic::new(
        diagnostic.uri.as_deref().unwrap_or(uri),
        Some(crate::sha256(bytes)),
        diagnostic.span.into(),
        diagnostic.message.clone(),
        severity,
    );
    result.line = diagnostic.line;
    result.column = diagnostic.column;
    result.snippet = Some(diagnostic.snippet.to_string());
    apply_code_prefix(&mut result);
    if let Some(suggestion) = &diagnostic.suggestion {
        result.set_compiler_suggestion(suggestion.to_string(), std::str::from_utf8(bytes).ok());
    }
    result
}

fn apply_code_prefix(result: &mut Diagnostic) {
    let Some((prefix, message)) = result.message.split_once(": ") else {
        return;
    };
    let prefix = prefix.to_owned();
    let message = message.to_owned();
    if result.set_compiler_code(&prefix) {
        result.message = message;
    }
}

/// Applies only machine edits produced by diagnostics from the same source version.
pub fn apply_fixes(source: &Source, diagnostics: &[Diagnostic]) -> Result<Source, EditError> {
    let mut edits = Vec::new();
    for diagnostic in diagnostics.iter().filter(|diagnostic| {
        diagnostic.uri == source.uri()
            && !diagnostic.edits.is_empty()
            && matches!(
                diagnostic.applicability,
                None | Some(Applicability::MachineApplicable)
            )
    }) {
        if diagnostic.version.as_deref() != Some(source.version()) {
            return Err(EditError::Stale);
        }
        edits.extend_from_slice(&diagnostic.edits);
    }
    edits.sort_unstable_by(|a, b| {
        (a.start, a.end, &a.replacement).cmp(&(b.start, b.end, &b.replacement))
    });
    edits.dedup();
    source.apply(source.version(), &edits)
}

/// Validates the compiled source bundle against the host's tag set.
pub fn check_blueprint(
    blueprint: &UiBlueprint,
    _provider: &mut dyn AssetProvider,
    tags: &[CustomTagSpec],
) -> (Option<Arc<CompiledModule>>, Vec<Diagnostic>) {
    let uri = blueprint
        .source_snapshot(0)
        .and_then(|source| source.uri())
        .map_or("<source>", |uri| uri.as_str());
    match blueprint.clone().compile(tags) {
        Ok(module) => {
            let empty = BTreeMap::new();
            let diagnostics = module
                .type_graph()
                .warnings()
                .iter()
                .map(|warning| adapt_source_with_file_uris(warning, uri, &empty, Severity::Warning))
                .collect();
            (Some(module), diagnostics)
        }
        Err(error) => (None, check_error(&error, uri, tags)),
    }
}
