//! Stateful, opt-in prefix compilation through the strict package compiler.
//!
//! Each update prepares one prefix and makes at most two compilation attempts.
//! The second attempt cuts at the CST construct owning a source diagnostic. A
//! failed or regressive update retains the last verified output by `Arc`, without
//! cloning bundles. [`StreamingCompiler::finish`] never uses that fallback.

use std::{borrow::Cow, fmt, sync::Arc};

use fret_syntax::{
    ParseLimits, StreamingOpenSpan, StreamingPrefix, SyntaxKind as K, parse,
    prepare_streaming_prefix,
};

use crate::{
    CompileOptions, CompileOutput, CompilerDiagnostic, MemoryPackageFs, PackageFs, Severity,
    WorkspaceManifest, compile_package,
};

const SOURCE_PATH: &str = "stream.fret";
const MANIFEST: &str = r#"[package]
name = "streaming"
version = "1.0.0"
role = "app"
entry = "stream.fret"
"#;

/// Stable package/provider context shared by every update and the final check.
/// Provider state should remain unchanged during a stream.
pub struct StreamingCompileContext<'a> {
    fs: &'a dyn PackageFs,
    package_root: &'a str,
    source_path: &'a str,
    workspace: Option<&'a WorkspaceManifest>,
    options: CompileOptions,
}

impl fmt::Debug for StreamingCompileContext<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("StreamingCompileContext")
            .field("package_root", &self.package_root)
            .field("source_path", &self.source_path)
            .field("workspace", &self.workspace)
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

impl<'a> StreamingCompileContext<'a> {
    /// `source_path` is the exact normalized provider path of the streamed module,
    /// including `package_root`. Imports, manifests, assets and symlink policy
    /// continue to come from the provider.
    pub fn new(fs: &'a dyn PackageFs, package_root: &'a str, source_path: &'a str) -> Self {
        Self {
            fs,
            package_root,
            source_path,
            workspace: None,
            options: CompileOptions::default(),
        }
    }

    /// Uses the host's workspace for manifest and dependency resolution.
    #[must_use]
    pub fn with_workspace(mut self, workspace: &'a WorkspaceManifest) -> Self {
        self.workspace = Some(workspace);
        self
    }

    /// Applies these compiler options to both previews and the final check.
    #[must_use]
    pub fn with_options(mut self, options: CompileOptions) -> Self {
        self.options = options;
        self
    }
}

/// Metadata for the returned snapshot, not for an unpublished failed candidate.
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct StreamingProgress {
    /// Byte offset after the original source retained by this snapshot.
    pub safe_len: usize,
    /// Retained component and node spans with their closure status.
    pub open_spans: Vec<StreamingOpenSpan>,
    /// A retained argument contains a string closed by prefix completion.
    pub trailing_text_streaming: bool,
    /// Number of synthesized parentheses, brackets, and braces.
    pub auto_closed_delimiters: usize,
    /// The published snapshot was built from a truncated prefix.
    pub truncated_tail: bool,
    /// The outcome reused the previously published snapshot.
    pub used_fallback_snapshot: bool,
    /// Diagnostics from the newest attempts, including errors hidden by fallback.
    pub diagnostics: Vec<CompilerDiagnostic>,
    /// Bytes admitted into the raw, unsanitized input buffer.
    pub buffered_len: usize,
    /// Boundary proposed by the newest sanitizer, even when holding last-good.
    pub attempted_safe_len: usize,
    /// Number of canonical compiler calls in this update (`0..=2`).
    pub compile_attempts: usize,
}

/// `output`, when present, contains no hard errors and owns a verified bundle.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct StreamingCompileOutcome {
    /// The newest accepted bundle or the last accepted bundle on fallback.
    pub output: Option<Arc<CompileOutput>>,
    /// Snapshot provenance and diagnostics for the update.
    pub progress: StreamingProgress,
}

/// Accumulates UTF-8 chunks without changing complete-file compilation policy.
/// Input is capped at [`ParseLimits::default`]'s byte ceiling. Once exceeded,
/// subsequent pushes hold last-good and `finish` rejects the stream explicitly.
#[derive(Debug)]
pub struct StreamingCompiler<'a> {
    context: Option<StreamingCompileContext<'a>>,
    standalone: MemoryPackageFs,
    source: String,
    exceeded_limit: bool,
    last_good: Option<Arc<CompileOutput>>,
    last_published_source: Option<String>,
    last_prepared_source: Option<String>,
    last_attempt_diagnostics: Vec<CompilerDiagnostic>,
    last_progress: StreamingProgress,
}

impl Default for StreamingCompiler<'_> {
    fn default() -> Self {
        let mut standalone = MemoryPackageFs::new();
        standalone.insert_text("fret.toml", MANIFEST);
        Self {
            context: None,
            standalone,
            source: String::new(),
            exceeded_limit: false,
            last_good: None,
            last_published_source: None,
            last_prepared_source: None,
            last_attempt_diagnostics: Vec::new(),
            last_progress: StreamingProgress::default(),
        }
    }
}

impl<'a> StreamingCompiler<'a> {
    /// Compiles a standalone App with an in-memory manifest.
    pub fn new() -> Self {
        Self::default()
    }

    /// Uses the host's canonical package resolution, registry, and compile policy.
    pub fn with_context(context: StreamingCompileContext<'a>) -> Self {
        Self {
            context: Some(context),
            ..Self::default()
        }
    }

    /// The original UTF-8 source admitted to the stream buffer.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The most recent published bundle, if compilation has succeeded.
    pub fn last_good(&self) -> Option<&Arc<CompileOutput>> {
        self.last_good.as_ref()
    }

    /// Appends one whole UTF-8 chunk. Oversized chunks are rejected atomically.
    #[must_use]
    pub fn push_chunk(&mut self, chunk: &str) -> StreamingCompileOutcome {
        if self.exceeded_limit
            || chunk.len()
                > (ParseLimits::default().max_bytes as usize).saturating_sub(self.source.len())
        {
            self.exceeded_limit = true;
            return self.hold(vec![self.limit_diagnostic()], 0, 0);
        }
        self.source.push_str(chunk);
        let prepared = prepare_streaming_prefix(&self.source);
        let attempted_safe_len = prepared.safe_len;
        if self.last_good.is_some()
            && self.last_published_source.as_deref() == Some(prepared.source.as_str())
        {
            self.last_prepared_source = Some(prepared.source.clone());
            self.last_attempt_diagnostics = self.last_progress.diagnostics.clone();
            return self.reuse_published(prepared, attempted_safe_len);
        }
        if self.last_prepared_source.as_deref() == Some(prepared.source.as_str()) {
            return self.hold(self.last_attempt_diagnostics.clone(), attempted_safe_len, 0);
        }
        let mut output = self.compile(&prepared.source);
        let mut diagnostics = output.diagnostics.clone();
        if successful(&output) {
            self.last_prepared_source = Some(prepared.source.clone());
            self.last_attempt_diagnostics = diagnostics.clone();
            return self.publish(prepared, output, diagnostics, attempted_safe_len, 1);
        }
        if let Some(cut) = self.backoff_cut(&prepared, &output.diagnostics) {
            let earlier = prepare_streaming_prefix(&self.source[..cut]);
            if earlier.source != prepared.source {
                if self.last_published_source.as_deref() == Some(earlier.source.as_str()) {
                    self.last_prepared_source = Some(prepared.source);
                    self.last_attempt_diagnostics = diagnostics.clone();
                    return self.hold(diagnostics, attempted_safe_len, 1);
                }
                output = self.compile(&earlier.source);
                diagnostics.extend(output.diagnostics.iter().cloned());
                self.last_prepared_source = Some(prepared.source);
                self.last_attempt_diagnostics = diagnostics.clone();
                if successful(&output) {
                    return self.publish(earlier, output, diagnostics, attempted_safe_len, 2);
                }
                return self.hold(diagnostics, attempted_safe_len, 2);
            }
        }
        self.last_prepared_source = Some(prepared.source);
        self.last_attempt_diagnostics = diagnostics.clone();
        self.hold(diagnostics, attempted_safe_len, 1)
    }

    /// Checks the raw input using exactly the complete-file compiler. No prefix
    /// repair, semantic backoff, last-good substitution, or lint suppression.
    #[must_use]
    pub fn finish(&self) -> CompileOutput {
        if self.exceeded_limit {
            return CompileOutput {
                diagnostics: vec![self.limit_diagnostic()],
                ..CompileOutput::default()
            };
        }
        self.compile(&self.source)
    }

    fn compile(&self, source: &str) -> CompileOutput {
        if let Some(context) = &self.context
            && context.fs.is_symlink_escape(context.source_path)
        {
            return CompileOutput {
                diagnostics: vec![CompilerDiagnostic::error(
                    "E604",
                    context.source_path,
                    None,
                    "streaming source escapes the package through a symlink",
                )],
                ..CompileOutput::default()
            };
        }
        match &self.context {
            Some(StreamingCompileContext {
                fs,
                package_root,
                source_path,
                workspace,
                options,
            }) => compile_package(
                &SourceOverlay {
                    fs: *fs,
                    source_path,
                    source,
                },
                package_root,
                *workspace,
                options,
            ),
            None => compile_package(
                &SourceOverlay {
                    fs: &self.standalone,
                    source_path: SOURCE_PATH,
                    source,
                },
                "",
                None,
                &CompileOptions::default(),
            ),
        }
    }

    fn source_path(&self) -> &str {
        self.context
            .as_ref()
            .map_or(SOURCE_PATH, |context| context.source_path)
    }

    fn limit_diagnostic(&self) -> CompilerDiagnostic {
        CompilerDiagnostic::error(
            "E100",
            self.source_path(),
            None,
            "streaming source byte limit exceeded; final input was not retained",
        )
    }

    fn backoff_cut(
        &self,
        prepared: &StreamingPrefix,
        diagnostics: &[CompilerDiagnostic],
    ) -> Option<usize> {
        let position = diagnostics
            .iter()
            .filter(|diagnostic| {
                diagnostic.severity == Severity::Error && diagnostic.path == self.source_path()
            })
            .filter_map(|diagnostic| diagnostic.span.map(|span| span.0))
            .min()?;
        parse(&prepared.source)
            .root()
            .descendants()
            .filter(|node| {
                matches!(
                    node.kind(),
                    K::Node
                        | K::Actual
                        | K::Import
                        | K::State
                        | K::Let
                        | K::PureAlias
                        | K::Extern
                        | K::Computed
                        | K::ConstDecl
                        | K::IfNode
                        | K::ForNode
                        | K::WhenBlock
                        | K::Directive
                        | K::DirectiveAttachment
                ) && node.range().start <= position
                    && position < node.range().end
                    && (node.range().start as usize) < prepared.safe_len
            })
            .map(|node| node.range().start as usize)
            .max()
    }

    fn publish(
        &mut self,
        prepared: StreamingPrefix,
        output: CompileOutput,
        diagnostics: Vec<CompilerDiagnostic>,
        attempted_safe_len: usize,
        compile_attempts: usize,
    ) -> StreamingCompileOutcome {
        if self.last_good.is_some() && prepared.safe_len < self.last_progress.safe_len {
            return self.hold(diagnostics, attempted_safe_len, compile_attempts);
        }
        let StreamingPrefix {
            source,
            safe_len,
            auto_closed_delimiters,
            trailing_text_streaming,
            open_spans,
            truncated_tail,
            ..
        } = prepared;
        let progress = StreamingProgress {
            safe_len,
            open_spans,
            trailing_text_streaming,
            auto_closed_delimiters,
            truncated_tail: truncated_tail || safe_len < self.source.len(),
            used_fallback_snapshot: false,
            diagnostics,
            buffered_len: self.source.len(),
            attempted_safe_len,
            compile_attempts,
        };
        self.last_good = Some(Arc::new(output));
        self.last_published_source = Some(source);
        self.last_progress = progress.clone();
        StreamingCompileOutcome {
            output: self.last_good.clone(),
            progress,
        }
    }

    fn reuse_published(
        &mut self,
        prepared: StreamingPrefix,
        attempted_safe_len: usize,
    ) -> StreamingCompileOutcome {
        let diagnostics = self.last_progress.diagnostics.clone();
        if prepared.safe_len < self.last_progress.safe_len {
            return self.hold(diagnostics, attempted_safe_len, 0);
        }
        let StreamingPrefix {
            source: _,
            safe_len,
            auto_closed_delimiters,
            trailing_text_streaming,
            open_spans,
            truncated_tail,
            ..
        } = prepared;
        let progress = StreamingProgress {
            safe_len,
            open_spans,
            trailing_text_streaming,
            auto_closed_delimiters,
            truncated_tail: truncated_tail || safe_len < self.source.len(),
            used_fallback_snapshot: true,
            diagnostics,
            buffered_len: self.source.len(),
            attempted_safe_len,
            compile_attempts: 0,
        };
        self.last_progress = progress.clone();
        StreamingCompileOutcome {
            output: self.last_good.clone(),
            progress,
        }
    }

    fn hold(
        &self,
        diagnostics: Vec<CompilerDiagnostic>,
        attempted_safe_len: usize,
        compile_attempts: usize,
    ) -> StreamingCompileOutcome {
        StreamingCompileOutcome {
            output: self.last_good.clone(),
            progress: StreamingProgress {
                used_fallback_snapshot: self.last_good.is_some(),
                diagnostics,
                buffered_len: self.source.len(),
                attempted_safe_len,
                compile_attempts,
                ..self.last_progress.clone()
            },
        }
    }
}

fn successful(output: &CompileOutput) -> bool {
    output.fretb.is_some()
        && output
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.severity != Severity::Error)
}

struct SourceOverlay<'a> {
    fs: &'a dyn PackageFs,
    source_path: &'a str,
    source: &'a str,
}

impl SourceOverlay<'_> {
    fn add_entry(&self, dir: &str, entries: Option<Vec<String>>) -> Option<Vec<String>> {
        let relative = if dir.is_empty() {
            Some(self.source_path)
        } else {
            self.source_path
                .strip_prefix(dir)
                .and_then(|path| path.strip_prefix('/'))
        };
        let Some(entry) = relative.and_then(|path| path.split('/').next()) else {
            return entries;
        };
        let mut entries = entries.unwrap_or_default();
        if !entries.iter().any(|existing| existing == entry) {
            entries.push(entry.to_owned());
            entries.sort();
        }
        Some(entries)
    }
}

impl PackageFs for SourceOverlay<'_> {
    fn lint_root(&self) -> &str {
        self.fs.lint_root()
    }

    fn list_dir(&self, dir: &str) -> Option<Vec<String>> {
        self.add_entry(dir, self.fs.list_dir(dir))
    }

    fn list_import_dir(&self, dir: &str) -> Option<Vec<String>> {
        self.fs
            .list_import_dir(dir)
            .and_then(|entries| self.add_entry(dir, Some(entries)))
    }

    fn read_bytes(&self, path: &str) -> Option<Vec<u8>> {
        if path == self.source_path {
            Some(self.source.as_bytes().to_vec())
        } else {
            self.fs.read_bytes(path)
        }
    }

    fn source_bytes(&self, path: &str) -> Option<Cow<'_, [u8]>> {
        if path == self.source_path {
            Some(Cow::Borrowed(self.source.as_bytes()))
        } else {
            self.fs.source_bytes(path)
        }
    }

    fn source_text(&self, path: &str) -> Option<Cow<'_, str>> {
        if path == self.source_path {
            Some(Cow::Borrowed(self.source))
        } else {
            self.fs.source_text(path)
        }
    }

    fn shared_source(&self, path: &str) -> Option<Arc<str>> {
        if path == self.source_path {
            None
        } else {
            self.fs.shared_source(path)
        }
    }

    fn asset_image_extent(&self, path: &str) -> Option<(u32, u32)> {
        self.fs.asset_image_extent(path)
    }

    fn is_symlink_escape(&self, path: &str) -> bool {
        self.fs.is_symlink_escape(path)
    }
}
