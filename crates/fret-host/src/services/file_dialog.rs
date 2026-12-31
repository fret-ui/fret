//! Bounded file-dialog requests. A completion consumes its request exactly once.

use std::{
    cell::RefCell,
    collections::BTreeMap,
    fmt::Debug,
    path::{Path, PathBuf},
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_FILE_DIALOG_REQUEST_ID: AtomicU64 = AtomicU64::new(1);

/// Selection mode of a native file chooser.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileDialogKind {
    /// Choose one existing file.
    OpenSingle,
    /// Choose one or more existing files.
    OpenMultiple,
    /// Select a file destination.
    Save,
    /// Choose a directory.
    PickFolder,
}

/// File request validation or admission failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum FileDialogError {
    /// A native string contains an embedded NUL.
    #[error("dialog text and paths must be free of NUL characters")]
    InteriorNul,
    /// A filter label or extension is invalid.
    #[error("expected a label and one or more bare file extensions")]
    InvalidFilter,
    /// All request slots are occupied.
    #[error("too many pending file dialogs")]
    Capacity,
    /// The request identifier space is exhausted.
    #[error("file dialog request IDs exhausted")]
    Exhausted,
}

fn checked_text(value: impl Into<String>) -> Result<String, FileDialogError> {
    let value = value.into();
    if value.contains('\0') {
        return Err(FileDialogError::InteriorNul);
    }
    Ok(value)
}

fn contains_nul(path: &Path) -> bool {
    path.as_os_str().as_encoded_bytes().contains(&0)
}

/// Display label and normalized extension list for one filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFilter {
    label: String,
    extensions: Vec<String>,
}

impl FileFilter {
    /// Accept bare ASCII extensions and normalize them to lowercase.
    pub fn new(
        label: impl Into<String>,
        extensions: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<Self, FileDialogError> {
        let label = checked_text(label)?;
        let mut normalized = Vec::new();
        for extension in extensions {
            let extension = extension.as_ref();
            if extension.is_empty() || !extension.bytes().all(|c| c.is_ascii_alphanumeric()) {
                return Err(FileDialogError::InvalidFilter);
            }
            normalized.push(extension.to_ascii_lowercase());
        }
        if label.trim().is_empty() || normalized.is_empty() {
            return Err(FileDialogError::InvalidFilter);
        }
        Ok(Self {
            label,
            extensions: normalized,
        })
    }
    /// Label shown by the chooser.
    pub fn label(&self) -> &str {
        &self.label
    }
    /// Normalized extensions without wildcard prefixes.
    pub fn extensions(&self) -> &[String] {
        &self.extensions
    }
}

/// Validated file chooser parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDialogRequest {
    kind: FileDialogKind,
    title: Option<String>,
    default_directory: Option<PathBuf>,
    default_name: Option<String>,
    filters: Vec<FileFilter>,
}

impl FileDialogRequest {
    fn new(kind: FileDialogKind) -> Self {
        Self {
            kind,
            title: None,
            default_directory: None,
            default_name: None,
            filters: Vec::new(),
        }
    }
    /// Request one existing file.
    pub fn open_file() -> Self {
        Self::new(FileDialogKind::OpenSingle)
    }
    /// Request multiple existing files.
    pub fn open_files() -> Self {
        Self::new(FileDialogKind::OpenMultiple)
    }
    /// Request a save destination.
    pub fn save_file() -> Self {
        Self::new(FileDialogKind::Save)
    }
    /// Request one directory.
    pub fn pick_folder() -> Self {
        Self::new(FileDialogKind::PickFolder)
    }
    /// Set a dialog title after checking for embedded NULs.
    pub fn with_title(mut self, title: impl Into<String>) -> Result<Self, FileDialogError> {
        self.title = Some(checked_text(title)?);
        Ok(self)
    }
    /// Suggest the initial directory.
    pub fn with_default_directory(
        mut self,
        directory: impl Into<PathBuf>,
    ) -> Result<Self, FileDialogError> {
        let directory = directory.into();
        if contains_nul(&directory) {
            return Err(FileDialogError::InteriorNul);
        }
        self.default_directory = Some(directory);
        Ok(self)
    }
    /// Suggest a file name for the chooser.
    pub fn with_default_name(mut self, name: impl Into<String>) -> Result<Self, FileDialogError> {
        self.default_name = Some(checked_text(name)?);
        Ok(self)
    }
    /// Append a filter in display order.
    #[must_use]
    pub fn with_filter(mut self, filter: FileFilter) -> Self {
        self.filters.push(filter);
        self
    }
    /// Requested selection mode.
    pub fn kind(&self) -> FileDialogKind {
        self.kind
    }
    /// Optional window title.
    pub fn title(&self) -> Option<&str> {
        self.title.as_deref()
    }
    /// Suggested initial directory.
    pub fn default_directory(&self) -> Option<&Path> {
        self.default_directory.as_deref()
    }
    /// Suggested file name.
    pub fn default_name(&self) -> Option<&str> {
        self.default_name.as_deref()
    }
    /// File filters in display order.
    pub fn filters(&self) -> &[FileFilter] {
        &self.filters
    }
}

/// Identity used to correlate one opening with its outcome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FileDialogRequestId(u64);

/// Terminal result for one file chooser request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileDialogOutcome {
    /// Selected local filesystem paths.
    Selected(Vec<PathBuf>),
    /// The user dismissed the chooser.
    Cancelled,
    /// The backend could not accept the request.
    Unavailable,
    /// A native operation failed with the supplied message.
    Error(String),
}

impl FileDialogOutcome {
    fn validate(self, kind: FileDialogKind) -> Self {
        if let Self::Selected(paths) = &self {
            if paths.is_empty() {
                return Self::Cancelled;
            }
            if kind != FileDialogKind::OpenMultiple && paths.len() != 1 {
                return Self::Error("Expected a single path".into());
            }
            if paths
                .iter()
                .any(|p| p.as_os_str().is_empty() || contains_nul(p))
            {
                return Self::Error("Invalid path returned by file dialog".into());
            }
        }
        self
    }
}

/// Backend that accepts identified requests and queues their outcomes.
pub trait FileDialogProvider: Debug {
    /// Whether the backend supports this selection mode.
    fn is_supported(&self, kind: FileDialogKind) -> bool;
    /// Open a chooser and report whether the request was accepted.
    fn open(&mut self, id: FileDialogRequestId, request: &FileDialogRequest) -> bool;
    /// Called after a synchronous refusal is registered for polling.
    fn wake_unavailable(&self) {}
    /// Revoke outcome delivery for one request.
    fn cancel(&mut self, id: FileDialogRequestId);
    /// Drain ready outcomes with their request identities.
    fn poll_completed(&mut self) -> Vec<(FileDialogRequestId, FileDialogOutcome)>;
    /// Drain completions for pending requests when the backend supports filtering.
    fn poll_completed_for(
        &mut self,
        _pending: &[FileDialogRequestId],
    ) -> Vec<(FileDialogRequestId, FileDialogOutcome)> {
        self.poll_completed()
    }
}

/// Fallback provider that declines every file request.
#[derive(Debug, Default)]
pub struct NullFileDialogProvider {
    _private: (),
}

impl FileDialogProvider for NullFileDialogProvider {
    fn is_supported(&self, _: FileDialogKind) -> bool {
        false
    }
    fn open(&mut self, _: FileDialogRequestId, _: &FileDialogRequest) -> bool {
        false
    }
    fn cancel(&mut self, _: FileDialogRequestId) {}
    fn poll_completed(&mut self) -> Vec<(FileDialogRequestId, FileDialogOutcome)> {
        Vec::new()
    }
}

/// Bounded request queue that validates outcomes against their original modes.
#[derive(Debug)]
pub struct FileDialogService {
    provider: Box<dyn FileDialogProvider>,
    capacity: usize,
    pending: BTreeMap<FileDialogRequestId, FileDialogKind>,
    unavailable: Vec<FileDialogRequestId>,
}

impl Default for FileDialogService {
    fn default() -> Self {
        Self::new(NullFileDialogProvider::default())
    }
}

impl FileDialogService {
    /// Create a service with the default queue capacity.
    pub fn new(provider: impl FileDialogProvider + 'static) -> Self {
        Self::with_capacity(provider, 16)
    }
    /// Set the maximum number of outstanding requests.
    pub fn with_capacity(provider: impl FileDialogProvider + 'static, capacity: usize) -> Self {
        Self {
            provider: Box::new(provider),
            capacity,
            pending: BTreeMap::new(),
            unavailable: Vec::new(),
        }
    }
    /// Cancel all requests before replacing the backend.
    pub fn set_provider(&mut self, provider: impl FileDialogProvider + 'static) {
        self.cancel_all();
        self.provider = Box::new(provider);
    }
    /// Check support for a selection mode.
    pub fn is_supported(&self, kind: FileDialogKind) -> bool {
        self.provider.is_supported(kind)
    }
    /// Count outstanding requests including refusals awaiting delivery.
    pub fn pending_count(&self) -> usize {
        self.pending.len() + self.unavailable.len()
    }

    /// Unsupported and declined requests also reserve space until polled or cancelled.
    pub fn open(
        &mut self,
        request: &FileDialogRequest,
    ) -> Result<FileDialogRequestId, FileDialogError> {
        if self.pending_count() >= self.capacity {
            return Err(FileDialogError::Capacity);
        }
        let id = FileDialogRequestId(
            NEXT_FILE_DIALOG_REQUEST_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    value.checked_add(1)
                })
                .map_err(|_| FileDialogError::Exhausted)?,
        );
        if self.is_supported(request.kind) && self.provider.open(id, request) {
            self.pending.insert(id, request.kind);
        } else {
            self.unavailable.push(id);
            self.provider.wake_unavailable();
        }
        Ok(id)
    }
    /// Revoke one outstanding request and report whether it existed.
    pub fn cancel(&mut self, id: FileDialogRequestId) -> bool {
        if self.pending.remove(&id).is_some() {
            self.provider.cancel(id);
            return true;
        }
        if let Some(index) = self.unavailable.iter().position(|&other| other == id) {
            self.unavailable.remove(index);
            return true;
        }
        false
    }
    /// Cancel all pending requests and discard queued refusals.
    pub fn cancel_all(&mut self) {
        self.unavailable.clear();
        for id in std::mem::take(&mut self.pending).into_keys() {
            self.provider.cancel(id);
        }
    }
    /// Take completed outcomes once, discarding stale or duplicate deliveries.
    pub fn poll_outcomes(&mut self) -> Vec<(FileDialogRequestId, FileDialogOutcome)> {
        let pending: Vec<_> = self.pending.keys().copied().collect();
        let mut results = self.provider.poll_completed_for(&pending);
        results.retain_mut(|(id, outcome)| {
            let Some(kind) = self.pending.remove(id) else {
                return false;
            };
            *outcome = std::mem::replace(outcome, FileDialogOutcome::Cancelled).validate(kind);
            true
        });
        results.extend(
            self.unavailable
                .drain(..)
                .map(|id| (id, FileDialogOutcome::Unavailable)),
        );
        results
    }
}

impl Drop for FileDialogService {
    fn drop(&mut self) {
        self.cancel_all();
    }
}

#[derive(Debug, Default)]
struct DialogQueue {
    opened: Vec<(FileDialogRequestId, FileDialogRequest)>,
    cancelled: Vec<FileDialogRequestId>,
    completed: Vec<(FileDialogRequestId, FileDialogOutcome)>,
}

/// Shared test handle. Late and duplicate completions are deliberately allowed.
#[derive(Debug, Default, Clone)]
pub struct QueuedFileDialogProvider(Rc<RefCell<DialogQueue>>);

impl QueuedFileDialogProvider {
    /// Snapshot requests opened by the test provider.
    pub fn opened(&self) -> Vec<(FileDialogRequestId, FileDialogRequest)> {
        self.0.borrow().opened.clone()
    }
    /// Snapshot request IDs cancelled by the service.
    pub fn cancelled(&self) -> Vec<FileDialogRequestId> {
        self.0.borrow().cancelled.clone()
    }
    /// Queue an outcome for a simulated request.
    pub fn complete(&self, id: FileDialogRequestId, outcome: FileDialogOutcome) {
        self.0.borrow_mut().completed.push((id, outcome));
    }
}

impl FileDialogProvider for QueuedFileDialogProvider {
    fn is_supported(&self, _: FileDialogKind) -> bool {
        true
    }
    fn open(&mut self, id: FileDialogRequestId, request: &FileDialogRequest) -> bool {
        self.0.borrow_mut().opened.push((id, request.clone()));
        true
    }
    fn cancel(&mut self, id: FileDialogRequestId) {
        self.0.borrow_mut().cancelled.push(id);
    }
    fn poll_completed(&mut self) -> Vec<(FileDialogRequestId, FileDialogOutcome)> {
        std::mem::take(&mut self.0.borrow_mut().completed)
    }
    fn poll_completed_for(
        &mut self,
        pending: &[FileDialogRequestId],
    ) -> Vec<(FileDialogRequestId, FileDialogOutcome)> {
        let pending: std::collections::BTreeSet<_> = pending.iter().copied().collect();
        let mut queue = self.0.borrow_mut();
        let mut selected = Vec::new();
        let mut retained = Vec::with_capacity(queue.completed.len());
        for completion in queue.completed.drain(..) {
            if pending.contains(&completion.0) {
                selected.push(completion);
            } else {
                retained.push(completion);
            }
        }
        queue.completed = retained;
        selected
    }
}
