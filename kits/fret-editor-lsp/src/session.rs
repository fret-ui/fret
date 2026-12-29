//! A single transport-independent LSP client connection.
use crate::*;
use fret_editor_core::{
    ChangeDesc, DocumentKey, EditorStore, RebaseResult, Rope, RopeId, StoreDelta, StoreId,
};
use ls_types::{
    InitializeResult, OneOf, ServerCapabilities, TextDocumentSyncCapability, TextDocumentSyncKind,
    Uri,
};
use serde_json::{Value, from_value, json};
use std::{
    collections::{HashMap, HashSet},
    ops::Range,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

static NEXT_CONNECTION_GEN: AtomicU64 = AtomicU64::new(1);

/// Negotiated document services.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LspCapability {
    /// Server-pushed diagnostics.
    Diagnostics,
    /// `textDocument/completion`.
    Completion,
    /// `textDocument/hover`.
    Hover,
    /// `textDocument/documentSymbol`.
    DocumentSymbol,
    /// `textDocument/definition`.
    Definition,
    /// `textDocument/references`.
    References,
    /// `textDocument/inlayHint`.
    InlayHint,
    /// `textDocument/rename`.
    Rename,
    /// `textDocument/prepareRename`.
    PrepareRename,
    /// `textDocument/codeAction`.
    CodeAction,
    /// `textDocument/formatting`.
    Formatting,
    /// `textDocument/semanticTokens/full`.
    SemanticTokensFull,
    /// `textDocument/semanticTokens/range`.
    SemanticTokensRange,
    /// `textDocument/semanticTokens/full/delta`.
    SemanticTokensDelta,
    /// `textDocument/codeLens`.
    CodeLens,
    /// `textDocument/signatureHelp`.
    SignatureHelp,
}
impl LspCapability {
    fn method(self) -> &'static str {
        match self {
            Self::Diagnostics => "textDocument/publishDiagnostics",
            Self::Completion => "textDocument/completion",
            Self::Hover => "textDocument/hover",
            Self::DocumentSymbol => "textDocument/documentSymbol",
            Self::Definition => "textDocument/definition",
            Self::References => "textDocument/references",
            Self::InlayHint => "textDocument/inlayHint",
            Self::Rename => "textDocument/rename",
            Self::PrepareRename => "textDocument/prepareRename",
            Self::CodeAction => "textDocument/codeAction",
            Self::Formatting => "textDocument/formatting",
            Self::SemanticTokensFull => "textDocument/semanticTokens/full",
            Self::SemanticTokensRange => "textDocument/semanticTokens/range",
            Self::SemanticTokensDelta => "textDocument/semanticTokens/full/delta",
            Self::CodeLens => "textDocument/codeLens",
            Self::SignatureHelp => "textDocument/signatureHelp",
        }
    }
    fn channel(self) -> Self {
        if self == Self::SemanticTokensDelta {
            Self::SemanticTokensFull
        } else {
            self
        }
    }
}
/// Capabilities negotiated from the server.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct NegotiatedCapabilities {
    /// Server accepts open and close notifications.
    pub open_close: bool,
    /// Server accepts save notifications.
    pub save: bool,
    /// Include the document in save notifications.
    pub save_text: bool,
    /// Text synchronization mode.
    pub sync_kind: TextDocumentSyncKind,
    /// Completion support.
    pub completion: bool,
    /// Hover support.
    pub hover: bool,
    /// Document symbols.
    pub document_symbol: bool,
    /// Definition support.
    pub definition: bool,
    /// References support.
    pub references: bool,
    /// Inlay hints.
    pub inlay_hint: bool,
    /// Rename support.
    pub rename: bool,
    /// Prepare-rename support.
    pub prepare_rename: bool,
    /// Code actions.
    pub code_action: bool,
    /// Formatting support.
    pub formatting: bool,
    /// Full semantic tokens.
    pub semantic_tokens_full: bool,
    /// Range semantic tokens.
    pub semantic_tokens_range: bool,
    /// Delta semantic tokens.
    pub semantic_tokens_delta: bool,
    /// Code lens.
    pub code_lens: bool,
    /// Signature help.
    pub signature_help: bool,
    /// Negotiated semantic-token legend, if any.
    pub semantic_tokens_legend: Option<ls_types::SemanticTokensLegend>,
}
impl Default for NegotiatedCapabilities {
    fn default() -> Self {
        Self {
            open_close: false,
            save: false,
            save_text: false,
            sync_kind: TextDocumentSyncKind::NONE,
            completion: false,
            hover: false,
            document_symbol: false,
            definition: false,
            references: false,
            inlay_hint: false,
            rename: false,
            prepare_rename: false,
            code_action: false,
            formatting: false,
            semantic_tokens_full: false,
            semantic_tokens_range: false,
            semantic_tokens_delta: false,
            code_lens: false,
            signature_help: false,
            semantic_tokens_legend: None,
        }
    }
}
impl NegotiatedCapabilities {
    /// Parses server capabilities into stable booleans.
    #[must_use]
    pub fn from_server(cap: &ServerCapabilities) -> Self {
        let sync_kind = match cap.text_document_sync.as_ref() {
            Some(TextDocumentSyncCapability::Kind(kind)) => *kind,
            Some(TextDocumentSyncCapability::Options(options)) => {
                options.change.unwrap_or(TextDocumentSyncKind::NONE)
            }
            None => TextDocumentSyncKind::NONE,
        };
        use ls_types::{
            SemanticTokensFullOptions as Full, SemanticTokensServerCapabilities as Provider,
            TextDocumentSyncSaveOptions as Save,
        };
        let options = cap.semantic_tokens_provider.as_ref().map(|p| match p {
            Provider::SemanticTokensOptions(o) => o,
            Provider::SemanticTokensRegistrationOptions(o) => &o.semantic_tokens_options,
        });
        let full = options.and_then(|o| o.full.as_ref());
        let save = match &cap.text_document_sync {
            Some(TextDocumentSyncCapability::Options(o)) => o.save.as_ref(),
            _ => None,
        };
        Self {
            open_close: match &cap.text_document_sync {
                Some(TextDocumentSyncCapability::Options(o)) => o.open_close.unwrap_or(false),
                Some(TextDocumentSyncCapability::Kind(k)) => *k != TextDocumentSyncKind::NONE,
                None => false,
            },
            sync_kind,
            save: matches!(save, Some(Save::Supported(true) | Save::SaveOptions(_))),
            save_text: matches!(save,Some(Save::SaveOptions(o)) if o.include_text==Some(true)),
            semantic_tokens_full: matches!(full, Some(Full::Bool(true) | Full::Delta { .. })),
            semantic_tokens_delta: matches!(full, Some(Full::Delta { delta: Some(true) })),
            semantic_tokens_range: options.is_some_and(|o| o.range == Some(true)),
            semantic_tokens_legend: options.map(|o| o.legend.clone()),
            hover: matches!(
                cap.hover_provider,
                Some(
                    ls_types::HoverProviderCapability::Simple(true)
                        | ls_types::HoverProviderCapability::Options(_)
                )
            ),
            code_action: matches!(
                cap.code_action_provider,
                Some(
                    ls_types::CodeActionProviderCapability::Simple(true)
                        | ls_types::CodeActionProviderCapability::Options(_)
                )
            ),
            prepare_rename: matches!(&cap.rename_provider,Some(OneOf::Right(o)) if o.prepare_provider==Some(true)),
            completion: cap.completion_provider.is_some(),
            document_symbol: matches!(
                cap.document_symbol_provider,
                Some(OneOf::Left(true) | OneOf::Right(_))
            ),
            definition: matches!(
                cap.definition_provider,
                Some(OneOf::Left(true) | OneOf::Right(_))
            ),
            references: matches!(
                cap.references_provider,
                Some(OneOf::Left(true) | OneOf::Right(_))
            ),
            inlay_hint: matches!(
                cap.inlay_hint_provider,
                Some(OneOf::Left(true) | OneOf::Right(_))
            ),
            rename: matches!(
                cap.rename_provider,
                Some(OneOf::Left(true) | OneOf::Right(_))
            ),
            formatting: matches!(
                cap.document_formatting_provider,
                Some(OneOf::Left(true) | OneOf::Right(_))
            ),
            code_lens: cap.code_lens_provider.is_some(),
            signature_help: cap.signature_help_provider.is_some(),
        }
    }
    fn supports(&self, capability: LspCapability) -> bool {
        match capability {
            LspCapability::Diagnostics => false,
            LspCapability::Completion => self.completion,
            LspCapability::Hover => self.hover,
            LspCapability::DocumentSymbol => self.document_symbol,
            LspCapability::Definition => self.definition,
            LspCapability::References => self.references,
            LspCapability::InlayHint => self.inlay_hint,
            LspCapability::Rename => self.rename,
            LspCapability::PrepareRename => self.prepare_rename,
            LspCapability::CodeAction => self.code_action,
            LspCapability::Formatting => self.formatting,
            LspCapability::SemanticTokensFull => self.semantic_tokens_full,
            LspCapability::SemanticTokensRange => self.semantic_tokens_range,
            LspCapability::SemanticTokensDelta => self.semantic_tokens_delta,
            LspCapability::CodeLens => self.code_lens,
            LspCapability::SignatureHelp => self.signature_help,
        }
    }
}
/// Identity fence attached to every asynchronous request.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct LspRequestContext {
    pub(crate) store: StoreId,
    request_byte: Option<usize>,
    // Maps the immutable request snapshot up to the start of the remaining log.
    mapping_prefix: Option<ChangeDesc>,
    mapping_revision: u64,
    /// Connection generation.
    pub(crate) connection_gen: u64,
    /// Target URI.
    pub(crate) uri: Uri,
    /// Open incarnation.
    pub(crate) open_gen: u64,
    /// Kernel document identity.
    pub(crate) doc_key: DocumentKey,
    /// Revision used to decode the response.
    pub(crate) revision: u64,
    /// LSP document version.
    pub(crate) lsp_version: i32,
    /// JSON-RPC request id.
    pub(crate) request_id: JsonRpcId,
    /// Immutable response coordinate snapshot.
    pub(crate) base_rope_snapshot: Rope,
    /// Provider generation.
    pub(crate) provider_gen: u64,
    /// Optional semantic result identity.
    pub(crate) optional_result_id: Option<String>,
    /// Capability requested.
    pub(crate) capability: LspCapability,
    workspace: HashMap<Uri, DocumentStamp>,
    snapshot_bytes: usize,
}
impl LspRequestContext {
    fn retained_bytes(&self) -> usize {
        self.snapshot_bytes.saturating_add(
            self.mapping_prefix
                .as_ref()
                .map_or(0, ChangeDesc::retained_bytes),
        )
    }
    fn extend_mapping(&mut self, suffix: RebaseResult) -> bool {
        match suffix {
            RebaseResult::Current => true,
            RebaseResult::Composed(desc) => {
                self.mapping_prefix = Some(match &self.mapping_prefix {
                    Some(prefix) => {
                        let Ok(composed) = prefix.compose(&desc) else {
                            return false;
                        };
                        composed
                    }
                    None => desc,
                });
                true
            }
            _ => false,
        }
    }
    // A delete/undo loop has identical endpoints but its individual maps can
    // collapse ranges. Keep only the changes leading up to the loop.
    fn skip_equivalent_interval(&mut self, live: &fret_editor_core::Document, start: u64) -> bool {
        if self.base_rope_snapshot == *live.rope() {
            self.mapping_prefix = None;
        } else if self.mapping_revision != start
            && !self.extend_mapping(
                live.revision_log()
                    .rebase_text_between(self.mapping_revision, start),
            )
        {
            return false;
        }
        self.mapping_revision = live.revision();
        true
    }
    /// Strict request anchor for completion responses.
    pub fn request_byte(&self) -> Option<usize> {
        self.request_byte
    }
    /// Request-time `connection_gen`.
    pub fn connection_gen(&self) -> u64 {
        self.connection_gen
    }
    /// Request-time `uri`.
    pub fn uri(&self) -> &Uri {
        &self.uri
    }
    /// Request-time `open_gen`.
    pub fn open_gen(&self) -> u64 {
        self.open_gen
    }
    /// Request-time `doc_key`.
    pub fn doc_key(&self) -> DocumentKey {
        self.doc_key
    }
    /// Request-time `revision`.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Request-time `lsp_version`.
    pub fn lsp_version(&self) -> i32 {
        self.lsp_version
    }
    /// Request-time `request_id`.
    pub fn request_id(&self) -> &JsonRpcId {
        &self.request_id
    }
    /// Request-time `base_rope_snapshot`.
    pub fn base_rope_snapshot(&self) -> &Rope {
        &self.base_rope_snapshot
    }
    /// Request-time `provider_gen`.
    pub fn provider_gen(&self) -> u64 {
        self.provider_gen
    }
    /// Request-time `optional_result_id`.
    pub fn optional_result_id(&self) -> Option<&str> {
        self.optional_result_id.as_deref()
    }
    /// Request-time `capability`.
    pub fn capability(&self) -> LspCapability {
        self.capability
    }
}
/// A code lens with a live byte range.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct CodeLensEntry {
    /// Current byte range.
    pub range: Range<usize>,
    /// Resolved command, if available.
    pub command: Option<ls_types::Command>,
    /// Provider resolve payload.
    pub data: Option<Value>,
}
/// One declaration in source order.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct DocumentSymbolEntry {
    /// Display name.
    pub name: String,
    /// Declaration range.
    pub range: Range<usize>,
    /// Identifier range.
    pub selection: Range<usize>,
    /// Server symbol kind.
    pub kind: Option<ls_types::SymbolKind>,
    /// Nesting depth.
    pub depth: usize,
}
/// A hint with a rebased byte anchor.
#[derive(Debug, Clone)]
pub struct InlayHintEntry {
    anchor: Range<usize>,
    hint: ls_types::InlayHint,
}
impl InlayHintEntry {
    /// Live byte anchor.
    pub fn anchor(&self) -> usize {
        self.anchor.start
    }
    /// Original provider data.
    pub fn hint(&self) -> &ls_types::InlayHint {
        &self.hint
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DocumentStamp {
    store: StoreId,
    key: DocumentKey,
    open_gen: u64,
    provider_gen: u64,
    version: i32,
    revision: u64,
    rope_id: RopeId,
}
// Responses can be projected onto a live edit before its didChange arrives.
// Each channel may have been published against a different intermediate text.
#[derive(Debug)]
struct Projection<T> {
    entries: Vec<T>,
    intermediate: bool,
}
impl<T> Default for Projection<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            intermediate: false,
        }
    }
}
impl<T> Projection<T> {
    fn clear(&mut self) {
        self.entries.clear();
        self.intermediate = false;
    }
    fn discard_intermediate(&mut self) {
        if self.intermediate {
            self.clear();
        }
    }
}
#[derive(Debug)]
struct PublishedDiagnostics {
    rope: Rope,
    version: Option<i32>,
    diagnostics: Vec<ls_types::Diagnostic>,
}
impl PublishedDiagnostics {
    fn restore(&self, store: &mut DiagnosticStore) {
        store.replace_lsp(&self.rope, self.diagnostics.iter().cloned(), self.version);
    }
}
/// Results retained for a single open document.
#[derive(Debug)]
pub struct OpenDocument {
    // The only strong reference. Dropping or replacing it revokes all menu clones.
    completion: Option<std::sync::Arc<()>>,
    store: StoreId,
    key: DocumentKey,
    open_gen: u64,
    provider_gen: u64,
    local_revision: u64,
    local_rope: Rope,
    synced_revision: u64,
    synced_version: i32,
    synced_rope: Rope,
    versionless_allowed: bool,
    invalidated_version: Option<i32>,
    diagnostics: DiagnosticStore,
    published_diagnostics: Option<PublishedDiagnostics>,
    // A publication may arrive after a local commit but before didChange.
    diagnostic_base: Option<(u64, Rope)>,
    semantic: SemanticTokenBuffer,
    lenses: Projection<CodeLensEntry>,
    symbols: Projection<DocumentSymbolEntry>,
    hints: Projection<InlayHintEntry>,
    latest: HashMap<LspCapability, i64>,
    resync: HashSet<LspCapability>,
}
impl OpenDocument {
    fn sync_diagnostics(&mut self, live: &fret_editor_core::Document) {
        let base = self.diagnostic_base.take();
        if let Some(published) = &self.published_diagnostics
            && &published.rope == live.rope()
        {
            published.restore(&mut self.diagnostics);
            self.resync.remove(&LspCapability::Diagnostics);
            return;
        }
        let (revision, rope) = base
            .as_ref()
            .map_or((self.local_revision, &self.local_rope), |(r, rope)| {
                (*r, rope)
            });
        match rebase(live, revision, rope) {
            RebaseResult::Current => {}
            RebaseResult::Composed(desc) => self.diagnostics.remap(rope, live.rope(), &desc),
            _ => {
                self.diagnostics = Default::default();
                self.resync.insert(LspCapability::Diagnostics);
            }
        }
    }

    fn stamp(&self) -> DocumentStamp {
        DocumentStamp {
            store: self.store,
            key: self.key,
            open_gen: self.open_gen,
            provider_gen: self.provider_gen,
            version: self.synced_version,
            revision: self.local_revision,
            rope_id: self.local_rope.id(),
        }
    }
    fn synchronized(&self) -> bool {
        self.local_rope == self.synced_rope
    }
    /// Editor identity.
    pub fn key(&self) -> DocumentKey {
        self.key
    }
    /// Server version.
    pub fn lsp_version(&self) -> i32 {
        self.synced_version
    }
    /// Last revision sent to the server.
    pub fn revision(&self) -> u64 {
        self.synced_revision
    }
    /// Last observed editor revision, including empty commits.
    pub fn local_revision(&self) -> u64 {
        self.local_revision
    }
    /// Last synchronized text.
    pub fn rope(&self) -> &Rope {
        &self.synced_rope
    }
    /// Check store, revision, exact local identity and server content.
    pub fn matches(&self, store: &EditorStore) -> bool {
        self.store == store.id()
            && self.synchronized()
            && store.document(self.key).is_some_and(|d| {
                d.revision() == self.local_revision && d.rope().id() == self.local_rope.id()
            })
    }
    /// Published code lenses.
    pub fn lenses(&self) -> &[CodeLensEntry] {
        &self.lenses.entries
    }
    /// Published symbols.
    pub fn symbols(&self) -> &[DocumentSymbolEntry] {
        &self.symbols.entries
    }
    /// Published hints.
    pub fn hints(&self) -> &[InlayHintEntry] {
        &self.hints.entries
    }
    /// Most recent diagnostics.
    pub fn diagnostics(&self) -> &DiagnosticStore {
        &self.diagnostics
    }
    /// Last valid full or delta token stream.
    pub fn semantic_tokens(&self) -> &SemanticTokenBuffer {
        &self.semantic
    }
    /// True until a fresh response has been applied.
    pub fn needs_resync(&self, c: LspCapability) -> bool {
        self.resync.contains(&c.channel())
    }
}
/// Decoded response with document coordinates expressed as current UTF-8 bytes.
#[derive(Debug)]
#[non_exhaustive]
pub enum LspResult {
    /// Candidate insertions.
    Completion(CompletionBatch),
    /// Provider documentation and optional highlight.
    Hover(ls_types::Hover, Option<Range<usize>>),
    /// Navigation targets. External files retain their own protocol coordinates.
    Locations(Vec<(ls_types::Location, Option<Range<usize>>)>),
    /// Rename selection, absent for default behavior.
    PrepareRename(Option<Range<usize>>),
    /// Guarded workspace changes.
    Rename(ls_types::WorkspaceEdit),
    /// Quick fixes or commands.
    CodeAction(ls_types::CodeActionResponse),
    /// Formatting edits in this document.
    Formatting(Vec<(Range<usize>, String)>),
    /// Absolute semantic spans.
    Highlights(Vec<SemanticHighlightSpan>),
    /// Call documentation.
    SignatureHelp(ls_types::SignatureHelp),
    /// Results are accessible on the open document.
    Published,
    /// Null response.
    Empty,
}
/// Reason for replacing a request with a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResyncReason {
    /// Change history expired.
    RevisionEvicted,
    /// A full token stream is required.
    FallbackToFull,
}
/// Protocol output delivered to the host.
#[derive(Debug)]
#[non_exhaustive]
pub enum LspEvent {
    /// Ready for didOpen.
    Initialized,
    /// Server acknowledged shutdown.
    Shutdown,
    /// Updated diagnostics.
    Diagnostics(Uri),
    /// A completed document request.
    Response(Box<LspRequestContext>, Box<LspResult>),
    /// Server rejected a request.
    Error {
        /// Original JSON-RPC id.
        request_id: JsonRpcId,
        /// Document and method for document requests.
        context: Option<Box<LspRequestContext>>,
        /// Provider error.
        error: JsonRpcError,
    },
    /// Message outside the supported document protocol.
    Other(JsonRpcMessage),
    /// Response no longer has authority.
    DiscardedStale {
        /// Original id.
        request_id: JsonRpcId,
    },
    /// A mutation arrived after a local change.
    StaleEdit(Uri),
    /// Host should issue a fresh request after syncing the current document.
    ResyncRequired {
        /// Open URI.
        uri: Uri,
        /// Store key.
        doc_key: DocumentKey,
        /// Service to refresh.
        capability: LspCapability,
        /// Missing prerequisite.
        reason: ResyncReason,
    },
}
/// Errors detected locally.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum LspClientError {
    /// The connection cannot accept this operation in its current phase.
    #[error("connection is not running")]
    NotRunning,
    /// Pending requests or snapshots would exceed the configured budget.
    #[error("pending request budget exhausted")]
    PendingLimit,
    /// Unrepresentable, inverted or conflicting write coordinates.
    #[error("invalid document edits")]
    InvalidEdit,
    /// Service unavailable on this server.
    #[error("unsupported capability {0:?}")]
    UnsupportedCapability(LspCapability),
    /// Missing or mismatched attachment.
    #[error("unknown document")]
    UnknownDocument,
    /// Document has unsynchronized edits.
    #[error("synchronize document before requesting results")]
    OutOfSync,
    /// No usable delta base.
    #[error("request full semantic tokens first")]
    MissingResultId,
    /// Exhausted version counter.
    #[error("protocol counter exhausted")]
    Overflow,
    /// Invalid data.
    #[error(transparent)]
    InvalidMessage(#[from] serde_json::Error),
    /// Encoding was not offered.
    #[error("server must support UTF-16")]
    Encoding,
}
/// Connection-wide limits for unanswered requests.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct LspClientConfig {
    /// Maximum number of simultaneously pending document requests.
    pub max_pending_requests: usize,
    /// Logical bytes of request snapshots, retained mappings, URI keys and workspace stamps.
    pub max_snapshot_bytes: usize,
}
impl Default for LspClientConfig {
    fn default() -> Self {
        Self {
            max_pending_requests: 64,
            max_snapshot_bytes: 64 * 1024 * 1024,
        }
    }
}
#[derive(Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Uninitialized,
    Initializing(JsonRpcId),
    Running,
    ShuttingDown(JsonRpcId),
    Exited,
}
/// Transport-independent client. Drain outbound messages in order after each operation.
#[derive(Debug, Default)]
pub struct LspClientState {
    connection_gen: u64,
    seq: i64,
    open_gen: u64,
    phase: Phase,
    limits: LspClientConfig,
    uri_version_floor: HashMap<Uri, i32>,
    capabilities: NegotiatedCapabilities,
    open: HashMap<Uri, OpenDocument>,
    pending: HashMap<JsonRpcId, LspRequestContext>,
    out: Vec<JsonRpcMessage>,
    mapper: SemanticTokenMapper,
}
impl LspClientState {
    /// Empty connection.
    pub fn new() -> Self {
        Self::default()
    }
    /// Empty connection with explicit retention limits.
    pub fn with_config(limits: LspClientConfig) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }
    /// Capture this value when attaching the transport, before queuing incoming messages.
    pub fn connection_gen(&self) -> u64 {
        self.connection_gen
    }
    pub(crate) fn running(&self) -> Result<(), LspClientError> {
        (self.phase == Phase::Running)
            .then_some(())
            .ok_or(LspClientError::NotRunning)
    }
    /// Current count and logical snapshot bytes.
    pub fn pending_usage(&self) -> (usize, usize) {
        (
            self.pending.len(),
            self.pending
                .values()
                .map(LspRequestContext::retained_bytes)
                .sum(),
        )
    }
    /// Release a pending snapshot and ask the peer to cancel the work.
    pub fn cancel_request(&mut self, id: &JsonRpcId) -> bool {
        if self.phase != Phase::Running || self.pending.remove(id).is_none() {
            return false;
        }
        self.notify("$/cancelRequest", json!({"id":id}));
        true
    }
    /// Change the token palette.
    pub fn set_mapper(&mut self, mapper: SemanticTokenMapper) {
        self.mapper = mapper;
    }
    /// Last negotiated server capabilities.
    pub fn capabilities(&self) -> &NegotiatedCapabilities {
        &self.capabilities
    }
    /// One attachment by URI.
    pub fn document(&self, uri: &Uri) -> Option<&OpenDocument> {
        self.open.get(uri)
    }
    /// Reverse lookup of a tracked key.
    pub fn uri(&self, key: DocumentKey) -> Option<&Uri> {
        self.open.iter().find(|(_, d)| d.key == key).map(|(u, _)| u)
    }
    /// Take queued messages for host delivery.
    pub fn take_outbound(&mut self) -> Vec<JsonRpcMessage> {
        std::mem::take(&mut self.out)
    }
    fn send(&mut self, method: &str, params: Value) -> Result<JsonRpcId, LspClientError> {
        self.seq = self.seq.checked_add(1).ok_or(LspClientError::Overflow)?;
        let id = JsonRpcId::Number(self.seq);
        self.out.push(JsonRpcMessage::Request(JsonRpcRequest {
            jsonrpc: "2.0".into(),
            id: id.clone(),
            method: method.into(),
            params: (!params.is_null()).then_some(params),
        }));
        Ok(id)
    }
    fn notify(&mut self, method: &str, params: Value) {
        self.out
            .push(JsonRpcMessage::Notification(JsonRpcNotification {
                jsonrpc: "2.0".into(),
                method: method.into(),
                params: (!params.is_null()).then_some(params),
            }));
    }
    /// Start or replace a connection. Reopen documents after initialization.
    pub fn initialize(&mut self, root: Option<&Uri>) -> Result<(), LspClientError> {
        self.connection_gen = NEXT_CONNECTION_GEN
            .try_update(Relaxed, Relaxed, |n| n.checked_add(1))
            .map_err(|_| LspClientError::Overflow)?;
        self.open.clear();
        self.pending.clear();
        self.out.clear();
        self.uri_version_floor.clear();
        self.capabilities = Default::default();
        let params = json!({
            "processId": null, "rootUri": root,
            "capabilities": {
                "general": {"positionEncodings": ["utf-16"]},
                "workspace": {"workspaceEdit": {"documentChanges": true}},
                "textDocument": {
                    "synchronization":{"didSave":true},
                    "completion": {"completionItem": {"snippetSupport": false,"insertReplaceSupport":true}},
                    "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                    "rename": {"prepareSupport": true},
                    "publishDiagnostics": {"dataSupport": true, "versionSupport": true},
                    "codeAction": {"dataSupport": true, "codeActionLiteralSupport": {
                        "codeActionKind": {"valueSet": ["quickfix", "refactor.rewrite"]}
                    }},
                    "signatureHelp": {"signatureInformation": {"parameterInformation": {"labelOffsetSupport": true}}},
                    "semanticTokens": {
                        "requests": {"full": {"delta": true}, "range": true},
                        "formats": ["relative"],
                        "tokenTypes": ["namespace", "type", "class", "enum", "interface", "struct",
                            "typeParameter", "parameter", "variable", "property", "enumMember",
                            "event", "function", "method", "macro", "keyword", "modifier",
                            "comment", "string", "number", "regexp", "operator", "decorator"],
                        "tokenModifiers": ["declaration", "definition", "readonly", "static", "deprecated",
                            "abstract", "async", "modification", "documentation", "defaultLibrary"]
                    }
                }
            }
        });
        self.phase = Phase::Initializing(self.send("initialize", params)?);
        Ok(())
    }
    /// Begin shutdown. A successful response queues exit.
    pub fn shutdown(&mut self) -> Result<(), LspClientError> {
        self.running()?;
        for d in self.open.values_mut() {
            d.completion = None;
        }
        self.phase = Phase::ShuttingDown(self.send("shutdown", Value::Null)?);
        Ok(())
    }
    /// Publish a document snapshot.
    pub fn did_open(
        &mut self,
        store: &EditorStore,
        uri: Uri,
        key: DocumentKey,
        language: &str,
    ) -> Result<(), LspClientError> {
        self.running()?;
        let d = store.document(key).ok_or(LspClientError::UnknownDocument)?;
        if self.open.contains_key(&uri)
            || self.uri(key).is_some()
            || self.open.values().any(|d| d.store != store.id())
        {
            return Err(LspClientError::OutOfSync);
        }
        let floor = self.uri_version_floor.entry(uri.clone()).or_default();
        let version = floor.checked_add(1).ok_or(LspClientError::Overflow)?;
        *floor = version;
        self.open_gen = self
            .open_gen
            .checked_add(1)
            .ok_or(LspClientError::Overflow)?;
        if self.capabilities.open_close {
            self.notify(
                "textDocument/didOpen",
                json!({
                    "textDocument": {"uri":uri, "languageId":language, "version":version,
                        "text":d.rope().chunks().collect::<String>()}
                }),
            );
        }
        self.open.insert(
            uri,
            OpenDocument {
                completion: None,
                store: store.id(),
                key,
                open_gen: self.open_gen,
                provider_gen: 0,
                local_rope: d.rope().clone(),
                local_revision: d.revision(),
                synced_rope: d.rope().clone(),
                synced_revision: d.revision(),
                synced_version: version,
                versionless_allowed: version == 1,
                invalidated_version: None,
                diagnostics: Default::default(),
                diagnostic_base: None,
                published_diagnostics: None,
                semantic: Default::default(),
                lenses: Default::default(),
                symbols: Default::default(),
                hints: Default::default(),
                latest: Default::default(),
                resync: Default::default(),
            },
        );
        Ok(())
    }
    /// Publish a committed transaction. A missed transition requires a complete snapshot.
    pub fn did_change(
        &mut self,
        store: &EditorStore,
        uri: &Uri,
        delta: &StoreDelta,
    ) -> Result<(), LspClientError> {
        self.sync_document(store, uri, Some(delta))
    }
    /// Publish the final store snapshot after reactions or missed observer callbacks.
    pub fn resync_from_store(
        &mut self,
        uri: &str,
        store: &EditorStore,
    ) -> Result<(), LspClientError> {
        let uri = uri.parse().map_err(|_| LspClientError::UnknownDocument)?;
        self.sync_document(store, &uri, None)
    }
    fn sync_document(
        &mut self,
        store: &EditorStore,
        uri: &Uri,
        delta: Option<&StoreDelta>,
    ) -> Result<(), LspClientError> {
        self.running()?;
        let d = self
            .open
            .get_mut(uri)
            .ok_or(LspClientError::UnknownDocument)?;
        let live = store
            .document(d.key)
            .ok_or(LspClientError::UnknownDocument)?;
        if d.store != store.id() || live.revision() < d.local_revision {
            return Err(LspClientError::OutOfSync);
        }
        let mut incremental = None;
        if let Some(delta) = delta {
            if delta.store_id() != d.store
                || delta.doc() != d.key
                || delta.revision() != live.revision()
                || delta.revision() <= d.local_revision
                || delta.after_rope_id() != live.rope().id()
            {
                return Err(LspClientError::OutOfSync);
            }
            if delta.revision() == d.local_revision + 1 {
                let changes = delta.transaction().changes();
                if delta.before_rope_id() != d.local_rope.id()
                    || changes.length() != d.local_rope.len_bytes()
                {
                    return Err(LspClientError::OutOfSync);
                }
                if d.synchronized() {
                    incremental = Some(changes);
                }
            }
        }
        if live.revision() != d.local_revision {
            d.completion = None;
        }
        // Content-equivalent commits advance only the local identity. In particular,
        // remapping through a same-text replacement would incorrectly retire diagnostics.
        if live.rope() == &d.local_rope {
            if d.diagnostic_base.is_some() || d.needs_resync(LspCapability::Diagnostics) {
                d.sync_diagnostics(live);
            }
            d.hints.discard_intermediate();
            d.symbols.discard_intermediate();
            d.lenses.discard_intermediate();
            if d.local_revision != live.revision() {
                let mut remaining = self.limits.max_snapshot_bytes
                    - self
                        .pending
                        .values()
                        .map(LspRequestContext::retained_bytes)
                        .sum::<usize>();
                self.pending.retain(|_, ctx| {
                    if ctx.uri != *uri || ctx.open_gen != d.open_gen || mutates(ctx.capability) {
                        return true;
                    }
                    remaining += ctx.retained_bytes();
                    if !ctx.skip_equivalent_interval(live, d.local_revision)
                        || ctx.retained_bytes() > remaining
                    {
                        d.resync.insert(ctx.capability.channel());
                        return false;
                    }
                    remaining -= ctx.retained_bytes();
                    true
                });
            }
            d.local_rope = live.rope().clone();
            d.local_revision = live.revision();
            return Ok(());
        }
        let kind = self.capabilities.sync_kind;
        let events = if !matches!(
            kind,
            TextDocumentSyncKind::INCREMENTAL | TextDocumentSyncKind::FULL
        ) {
            vec![]
        } else if let Some(changes) = incremental {
            encode_did_change(&d.local_rope, live.rope(), changes, kind)
        } else {
            vec![codec::full_change(live.rope())]
        };
        if !events.is_empty() {
            d.synced_version = d
                .synced_version
                .checked_add(1)
                .ok_or(LspClientError::Overflow)?;
            self.uri_version_floor.insert(uri.clone(), d.synced_version);
            d.synced_rope = live.rope().clone();
            d.synced_revision = live.revision();
        }
        d.sync_diagnostics(live);
        d.hints.clear();
        d.symbols.clear();
        d.lenses.clear();
        d.local_rope = live.rope().clone();
        d.local_revision = live.revision();
        let version = d.synced_version;
        if !events.is_empty() {
            self.notify(
                "textDocument/didChange",
                json!({"textDocument":{"uri":uri,"version":version},"contentChanges":events}),
            );
        }
        Ok(())
    }
    /// Publish a save according to the server's negotiated options.
    pub fn did_save(&mut self, uri: &Uri) -> Result<(), LspClientError> {
        self.running()?;
        let d = self.open.get(uri).ok_or(LspClientError::UnknownDocument)?;
        if self.capabilities.save {
            let mut params = json!({"textDocument":{"uri":uri}});
            if self.capabilities.save_text {
                params["text"] = Value::String(d.local_rope.chunks().collect());
            }
            self.notify("textDocument/didSave", params);
        }
        Ok(())
    }
    /// Retire an attachment and its retained snapshots.
    pub fn did_close(&mut self, uri: &Uri) -> Result<(), LspClientError> {
        self.running()?;
        self.open
            .remove(uri)
            .ok_or(LspClientError::UnknownDocument)?;
        self.pending.retain(|_, c| c.uri != *uri);
        if self.capabilities.open_close {
            self.notify("textDocument/didClose", json!({"textDocument":{"uri":uri}}));
        }
        Ok(())
    }
    /// Supersede outstanding provider work without closing the file.
    pub fn invalidate_provider(&mut self, uri: &Uri) {
        if let Some(d) = self.open.get_mut(uri) {
            d.completion = None;
            d.provider_gen += 1;
            d.invalidated_version = Some(d.synced_version);
            d.versionless_allowed = false;
            d.semantic = Default::default();
            d.diagnostic_base = None;
            d.published_diagnostics = None;
            d.diagnostics = Default::default();
            d.lenses.clear();
            d.symbols.clear();
            d.hints.clear();
            d.resync.clear();
            self.pending.retain(|_, ctx| ctx.uri != *uri);
        }
    }
    /// Request code lenses.
    pub fn request_code_lens(&mut self, uri: &Uri) -> Result<JsonRpcId, LspClientError> {
        self.request(uri, LspCapability::CodeLens, json!({}))
    }
    /// Request a delta against the last successful full stream.
    pub fn request_semantic_tokens_delta(
        &mut self,
        uri: &Uri,
    ) -> Result<JsonRpcId, LspClientError> {
        self.request(uri, LspCapability::SemanticTokensDelta, json!({}))
    }
    /// Queue a negotiated service with additional LSP parameters in last-synced coordinates.
    pub fn request(
        &mut self,
        uri: &Uri,
        capability: LspCapability,
        mut params: Value,
    ) -> Result<JsonRpcId, LspClientError> {
        self.running()?;
        if !self.capabilities.supports(capability) {
            return Err(LspClientError::UnsupportedCapability(capability));
        }
        let d = self.open.get(uri).ok_or(LspClientError::UnknownDocument)?;
        if !d.synchronized() {
            return Err(LspClientError::OutOfSync);
        }
        let obj = params.as_object_mut().ok_or(LspClientError::OutOfSync)?;
        let request_byte = if capability == LspCapability::Completion {
            let pos = obj
                .get("position")
                .cloned()
                .and_then(|v| from_value(v).ok())
                .ok_or(LspClientError::InvalidEdit)?;
            Some(codec::strict_position(&d.local_rope, pos).ok_or(LspClientError::InvalidEdit)?)
        } else {
            None
        };
        let result_id = if capability == LspCapability::SemanticTokensDelta {
            Some(
                d.semantic
                    .result_id()
                    .filter(|_| !d.needs_resync(capability))
                    .ok_or(LspClientError::MissingResultId)?,
            )
        } else {
            None
        };
        let workspace_request = matches!(
            capability,
            LspCapability::Rename | LspCapability::CodeAction
        );
        let mut retained_bytes = d
            .local_rope
            .len_bytes()
            .saturating_add(uri.as_str().len())
            .saturating_add(result_id.map_or(0, str::len));
        if workspace_request {
            for u in self.open.keys() {
                retained_bytes = retained_bytes
                    .saturating_add(size_of::<(Uri, DocumentStamp)>())
                    .saturating_add(u.as_str().len());
            }
        }
        let prior = self
            .pending
            .values()
            .find(|p| &p.uri == uri && p.capability.channel() == capability.channel());
        let (count, bytes) = self.pending_usage();
        if count - usize::from(prior.is_some()) >= self.limits.max_pending_requests
            || retained_bytes
                > self
                    .limits
                    .max_snapshot_bytes
                    .saturating_sub(bytes - prior.map_or(0, LspRequestContext::retained_bytes))
        {
            return Err(LspClientError::PendingLimit);
        }
        obj.insert("textDocument".into(), json!({"uri":uri}));
        if let Some(id) = result_id {
            obj.insert("previousResultId".into(), json!(id));
        }
        let optional_result_id = result_id.map(str::to_owned);
        if let Some(id) = prior.map(|p| p.request_id.clone()) {
            self.cancel_request(&id);
        }
        let workspace = if workspace_request {
            self.open
                .iter()
                .map(|(u, d)| (u.clone(), d.stamp()))
                .collect()
        } else {
            HashMap::new()
        };
        let request_id = self.send(capability.method(), params)?;
        let d = self
            .open
            .get_mut(uri)
            .ok_or(LspClientError::UnknownDocument)?;
        if request_byte.is_some() {
            d.completion = Some(std::sync::Arc::new(()));
        }
        self.pending.insert(
            request_id.clone(),
            LspRequestContext {
                store: d.store,
                request_byte,
                mapping_prefix: None,
                mapping_revision: d.local_revision,
                connection_gen: self.connection_gen,
                uri: uri.clone(),
                open_gen: d.open_gen,
                doc_key: d.key,
                revision: d.local_revision,
                lsp_version: d.synced_version,
                request_id: request_id.clone(),
                base_rope_snapshot: d.local_rope.clone(),
                snapshot_bytes: retained_bytes,
                provider_gen: d.provider_gen,
                optional_result_id,
                capability,
                workspace,
            },
        );
        Ok(request_id)
    }
    /// Check both the issuing client and the latest request for this open document.
    pub fn is_completion_batch_valid(&self, batch: &CompletionBatch) -> bool {
        self.phase == Phase::Running
            && self.connection_gen == batch.connection_gen
            && self.open.get(&batch.uri).is_some_and(|d| {
                d.store == batch.store
                    && d.key == batch.key
                    && d.open_gen == batch.open_gen
                    && d.provider_gen == batch.provider_gen
                    && d.local_revision == batch.revision
                    && d.local_rope.id() == batch.rope_id
                    && d.latest
                        .get(&LspCapability::Completion)
                        .is_some_and(|id| batch.request_id == JsonRpcId::Number(*id))
                    && d.completion
                        .as_ref()
                        .is_some_and(|a| batch.authority.ptr_eq(&std::sync::Arc::downgrade(a)))
            })
    }
    /// Consume a message against the authoritative store. None denotes a stale notification.
    pub fn receive(
        &mut self,
        store: &EditorStore,
        connection_gen: u64,
        message: JsonRpcMessage,
    ) -> Result<Option<LspEvent>, LspClientError> {
        if connection_gen != self.connection_gen {
            return Ok(None);
        }
        match message {
            JsonRpcMessage::Notification(n) if n.method == "textDocument/publishDiagnostics" => {
                if self.phase != Phase::Running {
                    return Ok(None);
                }
                let p: ls_types::PublishDiagnosticsParams =
                    from_value(n.params.unwrap_or_default())?;
                let Some(d) = self.open.get_mut(&p.uri) else {
                    return Ok(None);
                };
                // An unversioned publication cannot identify a prior open or provider.
                // After either boundary, require an unambiguous version until reconnect.
                let valid = match p.version {
                    Some(v) => v == d.synced_version && Some(v) != d.invalidated_version,
                    None => d.versionless_allowed,
                };
                if !valid || store.id() != d.store || !d.synchronized() {
                    return Ok(None);
                }
                let Some(live) = store.document(d.key) else {
                    return Ok(None);
                };
                if self.capabilities.sync_kind == TextDocumentSyncKind::NONE
                    && live.rope() != &d.synced_rope
                {
                    return Ok(None);
                }
                let published = PublishedDiagnostics {
                    rope: d.local_rope.clone(),
                    version: p.version,
                    diagnostics: p.diagnostics,
                };
                let mut diagnostics = DiagnosticStore::new();
                published.restore(&mut diagnostics);
                d.published_diagnostics = Some(published);
                match rebase(live, d.local_revision, &d.local_rope) {
                    RebaseResult::Current => {}
                    RebaseResult::Composed(desc) => {
                        diagnostics.remap(&d.local_rope, live.rope(), &desc)
                    }
                    _ => {
                        return Ok(Some(d.require(
                            p.uri,
                            LspCapability::Diagnostics,
                            ResyncReason::RevisionEvicted,
                        )));
                    }
                }
                d.diagnostic_base = (live.revision() != d.local_revision)
                    .then(|| (live.revision(), live.rope().clone()));
                d.diagnostics = diagnostics;
                d.resync.remove(&LspCapability::Diagnostics);
                Ok(Some(LspEvent::Diagnostics(p.uri)))
            }
            JsonRpcMessage::Response(r) => self.response(store, r).map(Some),
            other => Ok(Some(LspEvent::Other(other))),
        }
    }
    fn workspace_matches(
        &self,
        store: &EditorStore,
        ctx: &LspRequestContext,
        edit: &ls_types::WorkspaceEdit,
    ) -> bool {
        use ls_types::{DocumentChangeOperation, DocumentChanges};
        let current = |uri: &Uri| {
            self.open
                .get(uri)
                .is_some_and(|d| ctx.workspace.get(uri) == Some(&d.stamp()) && d.matches(store))
        };
        let versioned = |d: &ls_types::TextDocumentEdit| {
            let doc = &d.text_document;
            current(&doc.uri)
                && doc
                    .version
                    .is_none_or(|v| ctx.workspace[&doc.uri].version == v)
        };
        current(&ctx.uri)
            && match &edit.document_changes {
                Some(DocumentChanges::Edits(ds)) => ds.iter().all(versioned),
                Some(DocumentChanges::Operations(ops)) => ops.iter().all(|op| match op {
                    DocumentChangeOperation::Edit(d) => versioned(d),
                    _ => true, // Resource operations are rejected by the batch planner.
                }),
                None => edit.changes.as_ref().is_none_or(|m| m.keys().all(current)),
            }
    }
    /// Recheck the original request fence when the user accepts a deferred rename or quick fix.
    /// This also protects unversioned `changes` after additional synchronized edits.
    pub fn apply_response_edit(
        &self,
        store: &mut EditorStore,
        ctx: &LspRequestContext,
        edit: &ls_types::WorkspaceEdit,
    ) -> Result<fret_editor_core::BatchCommitReceipt, WorkspaceEditError> {
        let current = self.open.get(&ctx.uri).is_some_and(|d| {
            self.connection_gen == ctx.connection_gen
                && d.provider_gen == ctx.provider_gen
                && d.key == ctx.doc_key
                && d.synced_version == ctx.lsp_version
                && d.local_rope.id() == ctx.base_rope_snapshot.id()
                && d.latest
                    .get(&ctx.capability)
                    .is_some_and(|seq| ctx.request_id == JsonRpcId::Number(*seq))
        });
        if !current
            || !matches!(
                ctx.capability,
                LspCapability::Rename | LspCapability::CodeAction
            )
            || !self.workspace_matches(store, ctx, edit)
        {
            return Err(WorkspaceEditError::RevisionMismatch(ctx.uri.clone()));
        }
        self.apply_workspace_edit(store, edit)
    }
    fn response(
        &mut self,
        store: &EditorStore,
        response: JsonRpcResponse,
    ) -> Result<LspEvent, LspClientError> {
        let Some(id) = response.id else {
            return Err(LspClientError::UnknownDocument);
        };
        let mut value = response.result.unwrap_or_default();
        if matches!(&self.phase, Phase::Initializing(i) if i == &id) {
            self.phase = Phase::Uninitialized;
            if let Some(e) = response.error {
                return Ok(LspEvent::Error {
                    request_id: id,
                    context: None,
                    error: e,
                });
            }
            // LSP 3.17 allows an options object. ls-types 0.0.6 models only a boolean.
            if let Some(range) = value.pointer_mut("/capabilities/semanticTokensProvider/range")
                && range.is_object()
            {
                *range = Value::Bool(true);
            }
            let init: InitializeResult = from_value(value)?;
            if init
                .capabilities
                .position_encoding
                .as_ref()
                .is_some_and(|e| *e != ls_types::PositionEncodingKind::UTF16)
            {
                return Err(LspClientError::Encoding);
            }
            self.capabilities = NegotiatedCapabilities::from_server(&init.capabilities);
            self.phase = Phase::Running;
            self.notify("initialized", json!({}));
            return Ok(LspEvent::Initialized);
        }
        if matches!(&self.phase, Phase::ShuttingDown(i) if i == &id) {
            self.phase = Phase::Exited;
            self.open.clear();
            self.pending.clear();
            self.uri_version_floor.clear();
            self.notify("exit", Value::Null);
            if let Some(e) = response.error {
                return Ok(LspEvent::Error {
                    request_id: id,
                    context: None,
                    error: e,
                });
            }
            return Ok(LspEvent::Shutdown);
        }
        let stale = LspEvent::DiscardedStale {
            request_id: id.clone(),
        };
        if self.phase != Phase::Running {
            return Ok(stale);
        }
        let Some(mut ctx) = self.pending.remove(&id) else {
            return Ok(stale);
        };
        let JsonRpcId::Number(seq) = id else {
            return Ok(stale);
        };
        let cap = ctx.capability;
        let channel = cap.channel();
        let Some(d) = self.open.get_mut(&ctx.uri) else {
            return Ok(stale);
        };
        let Some(live) = store.document(ctx.doc_key) else {
            return Ok(stale);
        };
        if store.id() != d.store
            || d.key != ctx.doc_key
            || ctx.connection_gen != self.connection_gen
            || ctx.provider_gen != d.provider_gen
            || ctx.open_gen != d.open_gen
            || d.latest.get(&channel).is_some_and(|s| *s >= seq)
        {
            return Ok(stale);
        }
        d.latest.insert(channel, seq);
        if let Some(error) = response.error {
            return Ok(LspEvent::Error {
                request_id: id,
                context: Some(Box::new(ctx)),
                error,
            });
        }
        if !d.synchronized()
            || (self.capabilities.sync_kind == TextDocumentSyncKind::NONE
                && live.rope() != &d.synced_rope)
        {
            return Ok(stale);
        }
        if mutates(cap)
            && (!d.matches(store)
                || d.local_revision != ctx.revision
                || d.local_rope.id() != ctx.base_rope_snapshot.id()
                || d.synced_version != ctx.lsp_version)
        {
            return Ok(LspEvent::StaleEdit(ctx.uri));
        }
        if ctx.base_rope_snapshot == *live.rope() {
            ctx.mapping_prefix = None;
        } else if !ctx.extend_mapping(live.revision_log().rebase_text_since(ctx.mapping_revision)) {
            return Ok(d.require(ctx.uri, channel, ResyncReason::RevisionEvicted));
        }
        let desc = ctx.mapping_prefix.take();
        let coords = Coordinates {
            base: &ctx.base_rope_snapshot,
            live: live.rope(),
            desc: desc.as_ref(),
        };
        let mut result = if matches!(
            cap,
            LspCapability::SemanticTokensFull
                | LspCapability::SemanticTokensDelta
                | LspCapability::SemanticTokensRange
        ) {
            let recovery = if self.capabilities.semantic_tokens_full {
                LspCapability::SemanticTokensFull
            } else {
                LspCapability::SemanticTokensRange
            };
            let mut buffer = SemanticTokenBuffer::default();
            let outcome = if value.is_null() {
                Some(buffer.stage_full(None, vec![], ctx.revision))
            } else if cap == LspCapability::SemanticTokensDelta {
                from_value(value).ok().map(|r| {
                    buffer.stage_delta(
                        &d.semantic,
                        ctx.optional_result_id.as_deref(),
                        r,
                        ctx.revision,
                    )
                })
            } else {
                from_value::<RawSemanticTokensResponse>(value)
                    .ok()
                    .map(|r| buffer.stage_full(r.result_id, r.data, ctx.revision))
            };
            if outcome != Some(SemanticDeltaOutcome::Applied) {
                d.resync.insert(channel);
                return Ok(d.require(ctx.uri, recovery, ResyncReason::FallbackToFull));
            }
            let legend = self
                .capabilities
                .semantic_tokens_legend
                .as_ref()
                .ok_or(LspClientError::UnsupportedCapability(cap))?;
            let Some(mut spans) = buffer.decode(coords.base, legend, &self.mapper) else {
                d.resync.insert(channel);
                return Ok(d.require(ctx.uri, recovery, ResyncReason::FallbackToFull));
            };
            if let Some(desc) = &desc {
                let mut cursor = desc.map_cursor();
                spans.retain_mut(|s| {
                    use fret_editor_core::MapAssoc;
                    let start = cursor.map_pos(s.span.start, MapAssoc::After);
                    let end = cursor.map_pos(s.span.end, MapAssoc::Before);
                    if start >= end {
                        return false;
                    }
                    s.span.start = coords.live.snap_boundary_floor(start);
                    s.span.end = coords.live.snap_boundary_ceil(end);
                    true
                });
            }
            if cap != LspCapability::SemanticTokensRange {
                d.semantic = buffer;
                d.resync.remove(&LspCapability::SemanticTokensRange);
            }
            LspResult::Highlights(spans)
        } else {
            d.decode(&ctx, &coords, value)?
        };
        d.resync.remove(&channel);
        let valid = match &mut result {
            LspResult::Rename(edit) => self.workspace_matches(store, &ctx, edit),
            LspResult::CodeAction(actions) => {
                actions.retain(|a| match a {
                    ls_types::CodeActionOrCommand::CodeAction(a) => a
                        .edit
                        .as_ref()
                        .is_none_or(|e| self.workspace_matches(store, &ctx, e)),
                    _ => true,
                });
                true
            }
            _ => true,
        };
        if !valid {
            return Ok(LspEvent::StaleEdit(ctx.uri));
        }
        Ok(LspEvent::Response(Box::new(ctx), Box::new(result)))
    }
}
fn rebase(live: &fret_editor_core::Document, revision: u64, base: &Rope) -> RebaseResult {
    if revision <= live.revision() && base == live.rope() {
        RebaseResult::Current
    } else {
        live.revision_log().rebase_text_since(revision)
    }
}
fn mutates(c: LspCapability) -> bool {
    matches!(
        c,
        LspCapability::Rename
            | LspCapability::Formatting
            | LspCapability::CodeAction
            | LspCapability::Completion
    )
}
struct Coordinates<'a> {
    base: &'a Rope,
    live: &'a Rope,
    desc: Option<&'a ChangeDesc>,
}
impl Coordinates<'_> {
    fn remap<'a>(&self, ranges: impl Iterator<Item = &'a mut Range<usize>>) {
        if let Some(desc) = self.desc {
            let mut cursor = desc.map_cursor();
            crate::diagnostics::map_ranges(
                ranges.map(|r| {
                    let point = r.start == r.end;
                    (r, point)
                }),
                self.base,
                self.live,
                |pos, assoc| cursor.map_pos(pos, assoc),
            );
        }
    }
    fn range(&self, r: ls_types::Range) -> Range<usize> {
        let mut range = lsp_range_to_byte_range(self.base, r);
        self.remap(std::iter::once(&mut range));
        range
    }
    fn symbols(
        &self,
        items: Vec<ls_types::DocumentSymbol>,
        depth: usize,
        out: &mut Vec<DocumentSymbolEntry>,
    ) {
        for s in items {
            out.push(DocumentSymbolEntry {
                name: s.name,
                kind: Some(s.kind),
                range: lsp_range_to_byte_range(self.base, s.range),
                selection: lsp_range_to_byte_range(self.base, s.selection_range),
                depth,
            });
            if let Some(children) = s.children {
                self.symbols(children, depth + 1, out);
            }
        }
    }
}
impl OpenDocument {
    fn require(&mut self, uri: Uri, capability: LspCapability, reason: ResyncReason) -> LspEvent {
        self.resync.insert(capability);
        LspEvent::ResyncRequired {
            uri,
            doc_key: self.key,
            capability,
            reason,
        }
    }
    fn decode(
        &mut self,
        ctx: &LspRequestContext,
        c: &Coordinates<'_>,
        v: Value,
    ) -> Result<LspResult, LspClientError> {
        use LspCapability::*;
        use ls_types::{
            DocumentSymbolResponse as Symbols, GotoDefinitionResponse as DefinitionList,
            PrepareRenameResponse as Prepare,
        };
        if v.is_null() {
            match ctx.capability {
                DocumentSymbol => self.symbols.clear(),
                CodeLens => self.lenses.clear(),
                InlayHint => self.hints.clear(),
                _ => {}
            }
            return Ok(LspResult::Empty);
        }
        Ok(match ctx.capability {
            DocumentSymbol => {
                let mut symbols = Vec::new();
                match from_value(v)? {
                    Symbols::Nested(items) => c.symbols(items, 0, &mut symbols),
                    Symbols::Flat(items) => {
                        for item in items {
                            if item.location.uri == ctx.uri {
                                let range = lsp_range_to_byte_range(c.base, item.location.range);
                                symbols.push(DocumentSymbolEntry {
                                    name: item.name,
                                    kind: Some(item.kind),
                                    selection: range.clone(),
                                    range,
                                    depth: 0,
                                });
                            }
                        }
                    }
                }
                c.remap(
                    symbols
                        .iter_mut()
                        .flat_map(|s| [&mut s.range, &mut s.selection]),
                );
                self.symbols.entries = symbols;
                self.symbols.intermediate = c.live != &self.local_rope;
                LspResult::Published
            }
            CodeLens => {
                self.lenses.entries = from_value::<Vec<ls_types::CodeLens>>(v)?
                    .into_iter()
                    .map(|l| CodeLensEntry {
                        range: lsp_range_to_byte_range(c.base, l.range),
                        command: l.command,
                        data: l.data,
                    })
                    .collect();
                c.remap(self.lenses.entries.iter_mut().map(|l| &mut l.range));
                self.lenses.intermediate = c.live != &self.local_rope;
                LspResult::Published
            }
            InlayHint => {
                self.hints.entries = from_value::<Vec<ls_types::InlayHint>>(v)?
                    .into_iter()
                    .map(|mut hint| {
                        let b = lsp_position_to_byte(c.base, hint.position);
                        let anchor = b..b;
                        if c.desc.is_some() {
                            hint.text_edits = None;
                        }
                        InlayHintEntry { anchor, hint }
                    })
                    .collect();
                c.remap(self.hints.entries.iter_mut().map(|h| &mut h.anchor));
                self.hints.intermediate = c.live != &self.local_rope;
                LspResult::Published
            }
            Hover => {
                let h: ls_types::Hover = from_value(v)?;
                let r = h.range.map(|r| c.range(r));
                LspResult::Hover(h, r)
            }
            Completion => LspResult::Completion(CompletionBatch::decode(
                v,
                ctx,
                std::sync::Arc::downgrade(
                    self.completion.as_ref().ok_or(LspClientError::OutOfSync)?,
                ),
            )?),
            Definition | References => {
                let locations = match from_value(v)? {
                    DefinitionList::Scalar(l) => vec![l],
                    DefinitionList::Array(a) => a,
                    DefinitionList::Link(a) => a
                        .into_iter()
                        .map(|l| ls_types::Location::new(l.target_uri, l.target_selection_range))
                        .collect(),
                };
                let mut locations: Vec<_> = locations
                    .into_iter()
                    .map(|l| {
                        let range =
                            (l.uri == ctx.uri).then(|| lsp_range_to_byte_range(c.base, l.range));
                        (l, range)
                    })
                    .collect();
                c.remap(locations.iter_mut().filter_map(|(_, r)| r.as_mut()));
                LspResult::Locations(locations)
            }
            PrepareRename => LspResult::PrepareRename(match from_value(v)? {
                Prepare::Range(r) | Prepare::RangeWithPlaceholder { range: r, .. } => {
                    Some(c.range(r))
                }
                Prepare::DefaultBehavior { .. } => None,
            }),
            SignatureHelp => LspResult::SignatureHelp(from_value(v)?),
            Rename => LspResult::Rename(from_value(v)?),
            CodeAction => LspResult::CodeAction(from_value(v)?),
            Formatting => {
                let edits = from_value::<Vec<ls_types::TextEdit>>(v)?;
                LspResult::Formatting(
                    codec::ordered_edits(c.base, edits).ok_or(LspClientError::InvalidEdit)?,
                )
            }
            _ => unreachable!("token streams and notifications are handled separately"),
        })
    }
}
