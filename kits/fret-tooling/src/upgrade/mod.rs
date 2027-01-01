//! Three-way registry import upgrades over exact projection bytes and the Fret CST.

mod merge;
mod syntax;

use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
};

use fret_data::asset::PackageRoots;
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{
    ByteSpan,
    project::{MemoryPackageFs, ProjectCompilation, compile_project},
    registry_lock::{self, ProjectionLock, validate_relative_path},
    sha256,
};

pub use merge::{
    ChangeKind, ConflictKind, MergeResult, SemanticChange, UpgradeConflict, diff, merge,
};

/// Exact file bytes, keyed by portable paths relative to one import package.
pub type FileTree = BTreeMap<String, Vec<u8>>;

/// Source identity from the registry resolution, not from the local directory name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionSource {
    package: String,
    version: String,
    revision: String,
    entry: String,
}

impl ProjectionSource {
    /// Extracts the selected version for dependency resolution.
    pub fn into_version(self) -> String {
        self.version
    }

    /// Identifies a registry revision and its selected entry point.
    pub fn new(package: String, version: String, revision: String, entry: String) -> Self {
        Self {
            package,
            version,
            revision,
            entry,
        }
    }

    /// Registry package identity independent of the installation directory.
    pub fn package(&self) -> &str {
        &self.package
    }

    /// Resolved package version.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Source revision selected by the registry.
    pub fn revision(&self) -> &str {
        &self.revision
    }

    /// Package-relative path to the selected entry.
    pub fn entry(&self) -> &str {
        &self.entry
    }
}

/// Lossless base bytes live in SHA-256-addressed blobs. The CST can be rebuilt
/// from those bytes without a runtime, a registry, or a serialized parser ABI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BaseFileSnapshot {
    sha256: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cst: Option<CstSnapshot>,
}

impl BaseFileSnapshot {
    /// Content address of the exact base file bytes.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// Syntax fingerprint when the base file has a syntax tree.
    pub fn cst(&self) -> Option<&CstSnapshot> {
        self.cst.as_ref()
    }
}

/// Reproducible metadata for a base document’s concrete syntax tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CstSnapshot {
    grammar_revision: u32,
    syntax_sha256: String,
}

impl CstSnapshot {
    /// Language revision used to parse the base bytes.
    pub fn grammar_revision(&self) -> u32 {
        self.grammar_revision
    }

    /// SHA-256 fingerprint of the syntax representation.
    pub fn syntax_sha256(&self) -> &str {
        &self.syntax_sha256
    }
}

/// Pinned source identity and file digests for an installed projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectionSnapshot {
    schema_version: u32,
    /// Registry revision from which the base was captured.
    pub source: ProjectionSource,
    /// Pristine file metadata keyed by package-relative path.
    pub base_files: BTreeMap<String, BaseFileSnapshot>,
    /// Content hashes recorded at installation, before subsequent local edits.
    pub installed_files: BTreeMap<String, String>,
}

impl ProjectionSnapshot {
    fn capture(
        source: ProjectionSource,
        base: &FileTree,
        files: &FileTree,
        side: InputSide,
    ) -> Result<Self, UpgradeError> {
        validate_file_paths(base)?;
        validate_file_paths(files)?;
        validate_source(&source, base)?;
        Ok(Self {
            schema_version: 1,
            source,
            base_files: base_metadata(base, side)?,
            installed_files: hashes(files),
        })
    }
}

/// Inputs for planning, or a candidate image ready for a transaction.
/// `base` is the pristine registry projection. `files` includes user edits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeState {
    files: FileTree,
    lock: Vec<u8>,
    snapshot: Vec<u8>,
    base: FileTree,
}

impl UpgradeState {
    /// Assembles persisted bytes for validation by [`Self::projection`] or [`plan`].
    pub fn new(files: FileTree, lock: Vec<u8>, snapshot: Vec<u8>, base: FileTree) -> Self {
        Self {
            files,
            lock,
            snapshot,
            base,
        }
    }

    /// Records a local file edit without changing the installed snapshot or pristine base.
    pub fn insert_file(&mut self, path: String, bytes: Vec<u8>) {
        self.files.insert(path, bytes);
    }

    /// Sets the current package files including local edits.
    pub fn with_files(mut self, files: FileTree) -> Self {
        self.files = files;
        self
    }

    /// Current package files including local edits.
    pub fn files(&self) -> &FileTree {
        &self.files
    }

    /// Exact bytes of the registry lockfile.
    pub fn lock(&self) -> &[u8] {
        &self.lock
    }

    /// Serialized projection metadata for this installation.
    pub fn snapshot(&self) -> &[u8] {
        &self.snapshot
    }

    /// Pristine registry files used as the common ancestor.
    pub fn base(&self) -> &FileTree {
        &self.base
    }

    /// Returns `(files, lock, snapshot, base)` without cloning.
    pub fn into_parts(self) -> (FileTree, Vec<u8>, Vec<u8>, FileTree) {
        (self.files, self.lock, self.snapshot, self.base)
    }

    /// Pin a newly installed projection, or seed a legacy lock from trusted,
    /// exact base bytes. Local files need not match the pristine base.
    pub fn capture(
        lock: &[u8],
        source: ProjectionSource,
        base: &FileTree,
        files: &FileTree,
    ) -> Result<Self, UpgradeError> {
        let mappings = registry_lock::read_package_mappings(lock)?;
        let mut lock = ProjectionLock::read(lock)?;
        let package = &source.package;
        let directory = mappings
            .get(package)
            .ok_or_else(|| UpgradeError::Integrity(format!("no import directory for {package}")))?;
        lock.packages.insert(package.clone(), directory.clone());
        if lock.install_projections.contains_key(package) {
            return Err(UpgradeError::Integrity(format!(
                "{package} already has an install projection"
            )));
        }
        Self::pin(
            lock,
            ProjectionSnapshot::capture(source, base, files, InputSide::Base)?,
            base.clone(),
            files.clone(),
        )
    }

    fn pin(
        mut lock: ProjectionLock,
        snapshot: ProjectionSnapshot,
        base: FileTree,
        files: FileTree,
    ) -> Result<Self, UpgradeError> {
        let package = snapshot.source.package.clone();
        let snapshot = serde_json::to_vec(&snapshot)?;
        lock.install_projections.insert(package, sha256(&snapshot));
        Ok(Self {
            files,
            lock: lock.bytes()?,
            snapshot,
            base,
        })
    }

    /// Verify the lock's snapshot address, the exact base file hashes and CST metadata.
    pub fn projection(&self) -> Result<ProjectionSnapshot, UpgradeError> {
        let lock = ProjectionLock::read(&self.lock)?;
        let snapshot: ProjectionSnapshot = serde_json::from_slice(&self.snapshot)?;
        let address = sha256(&self.snapshot);
        if snapshot.schema_version != 1
            || lock.install_projections.get(&snapshot.source.package) != Some(&address)
        {
            return Err(UpgradeError::Integrity(
                "invalid projection snapshot address or schema".into(),
            ));
        }
        validate_file_paths(&self.base)?;
        validate_file_paths(&self.files)?;
        validate_source(&snapshot.source, &self.base)?;
        if snapshot.base_files.len() != self.base.len()
            || self.base.iter().any(|(path, bytes)| {
                snapshot
                    .base_files
                    .get(path)
                    .is_none_or(|file| file.sha256 != sha256(bytes))
            })
            || snapshot.base_files != base_metadata(&self.base, InputSide::Base)?
        {
            return Err(UpgradeError::Integrity(
                "pristine base does not match its projection".into(),
            ));
        }
        validate_paths(snapshot.installed_files.keys().map(String::as_str))?;
        if snapshot
            .installed_files
            .values()
            .any(|digest| !registry_lock::valid_sha256(digest))
        {
            return Err(UpgradeError::Integrity(
                "invalid installed file digest".into(),
            ));
        }
        Ok(snapshot)
    }
}

/// Difference between a recorded installation and its current local file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileDrift {
    path: String,
    installed_sha256: Option<String>,
    local_sha256: Option<String>,
}

impl FileDrift {
    /// Compares the installed and current digests for one file.
    pub fn new(
        path: String,
        installed_sha256: Option<String>,
        local_sha256: Option<String>,
    ) -> Self {
        Self {
            path,
            installed_sha256,
            local_sha256,
        }
    }

    /// Package-relative path affected by local changes.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Recorded digest, absent for a local addition.
    pub fn installed_sha256(&self) -> Option<&str> {
        self.installed_sha256.as_deref()
    }

    /// Current digest, absent for a local deletion.
    pub fn local_sha256(&self) -> Option<&str> {
        self.local_sha256.as_deref()
    }
}

/// File-level inputs and outcome of an upgrade merge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileUpgrade {
    path: String,
    base_sha256: Option<String>,
    before_sha256: Option<String>,
    upstream_sha256: Option<String>,
    after_sha256: Option<String>,
    local_changes: Vec<SemanticChange>,
    upstream_changes: Vec<SemanticChange>,
    conflicts: Vec<UpgradeConflict>,
}

impl FileUpgrade {
    /// Reports local changes without a proposed upstream replacement.
    pub fn local(
        path: String,
        base_sha256: Option<String>,
        local_sha256: Option<String>,
        local_changes: Vec<SemanticChange>,
    ) -> Self {
        Self {
            path,
            base_sha256,
            before_sha256: local_sha256.clone(),
            upstream_sha256: None,
            after_sha256: local_sha256,
            local_changes,
            upstream_changes: Vec::new(),
            conflicts: Vec::new(),
        }
    }

    /// Package-relative path of the merge target.
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Pristine base digest if the file originally existed.
    pub fn base_sha256(&self) -> Option<&str> {
        self.base_sha256.as_deref()
    }

    /// Local content digest before planning, if present.
    pub fn before_sha256(&self) -> Option<&str> {
        self.before_sha256.as_deref()
    }

    /// Incoming registry content digest, if present.
    pub fn upstream_sha256(&self) -> Option<&str> {
        self.upstream_sha256.as_deref()
    }

    /// Candidate content digest, absent for a deletion.
    pub fn after_sha256(&self) -> Option<&str> {
        self.after_sha256.as_deref()
    }

    /// Semantic changes from the base to the installed working copy.
    pub fn local_changes(&self) -> &[SemanticChange] {
        &self.local_changes
    }

    /// Semantic changes from the base to the incoming registry revision.
    pub fn upstream_changes(&self) -> &[SemanticChange] {
        &self.upstream_changes
    }

    /// Differences left unresolved for this file.
    pub fn conflicts(&self) -> &[UpgradeConflict] {
        &self.conflicts
    }
}

/// An immutable publication candidate pinned to one exact local tree and lock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradePlan {
    source: ProjectionSource,
    before: UpgradeState,
    after: UpgradeState,
    drift: Vec<FileDrift>,
    files: Vec<FileUpgrade>,
    input_digest: Option<String>,
}

impl UpgradePlan {
    /// Whether the state is unchanged and no conflicts remain.
    pub fn is_empty(&self) -> bool {
        self.before == self.after && self.conflicts().next().is_none()
    }

    /// Lists edits relative to the recorded installation.
    pub fn local_drift(&self) -> &[FileDrift] {
        &self.drift
    }

    /// Borrows the per-file upgrade results.
    pub fn files(&self) -> &[FileUpgrade] {
        &self.files
    }

    /// Pairs each unresolved conflict with its package-relative path.
    pub fn conflicts(&self) -> impl Iterator<Item = (&str, &UpgradeConflict)> {
        self.files.iter().flat_map(|file| {
            file.conflicts
                .iter()
                .map(|conflict| (file.path.as_str(), conflict))
        })
    }

    /// Borrows the proposed installation state before publication.
    pub fn candidate(&self) -> &UpgradeState {
        &self.after
    }

    /// Records a host input digest for a subsequent freshness check.
    pub fn pin_inputs(&mut self, digest: String) {
        self.input_digest = Some(digest);
    }

    /// Rejects a missing or mismatched pinned input digest.
    pub fn verify_inputs(&self, digest: &str) -> Result<(), UpgradeError> {
        if self.input_digest.as_deref() != Some(digest) {
            return Err(UpgradeError::Stale);
        }
        Ok(())
    }

    /// Builds the rollback image and digest of the expected replacement.
    pub fn receipt(&self) -> Result<UpgradeReceipt, UpgradeError> {
        Ok(UpgradeReceipt {
            before: self.before.clone(),
            after_sha256: state_digest(&self.after)?,
        })
    }
}

/// Side of a document involved in a syntax diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSide {
    /// Pristine common ancestor from the registry.
    Base,
    /// Current installation including user edits.
    Local,
    /// Incoming registry revision.
    Upstream,
}

/// Parse failure attributed to a specific merge input.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{side:?} source at byte {}: {code:?}: {message}", span.start)]
pub struct SyntaxError {
    side: InputSide,
    code: fret_syntax::DiagnosticCode,
    span: ByteSpan,
    message: String,
}

impl SyntaxError {
    /// Sets the revision that failed parsing.
    pub fn with_side(mut self, side: InputSide) -> Self {
        self.side = side;
        self
    }

    /// Revision that failed parsing.
    pub fn side(&self) -> InputSide {
        self.side
    }

    /// Parser classification of the failure.
    pub fn code(&self) -> fret_syntax::DiagnosticCode {
        self.code
    }

    /// Half-open byte range in the failing input.
    pub fn span(&self) -> ByteSpan {
        self.span
    }

    /// Parser explanation for the author.
    pub fn message(&self) -> &str {
        &self.message
    }
}

/// Failure verifying, staging or publishing a package upgrade.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum UpgradeError {
    /// Registry lock validation failed.
    #[error(transparent)]
    Lock(#[from] registry_lock::LockReadError),
    /// Projection metadata could not be encoded or decoded.
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    /// A package-relative path is invalid.
    #[error(transparent)]
    Path(#[from] registry_lock::InvalidRelativePath),
    /// Host storage reported an I/O failure.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// Projection data failed an integrity check.
    #[error("projection integrity: {0}")]
    Integrity(String),
    /// A source file failed to parse.
    #[error("{path}: {error}")]
    Syntax {
        /// Relative path of the failing input.
        path: String,
        /// Parser diagnostic with the affected side.
        error: SyntaxError,
    },
    /// Unresolved merge conflicts prevent publication.
    #[error("unresolved upgrade conflicts")]
    Conflicts,
    /// Pinned inputs or installed state changed after planning.
    #[error("the installed tree or lock changed since the transaction was prepared")]
    Stale,
    /// Staged files differ from the planned bytes.
    #[error("staged file bytes differ from the planned candidate")]
    StageMismatch,
    /// The proposed package failed validation.
    #[error("{path}: candidate validation failed: {message}")]
    Validation {
        /// Path associated with the failure.
        path: String,
        /// Explanation from candidate validation.
        message: String,
    },
}

/// Compute the file and CST changes without touching any filesystem.
pub fn plan(
    current: &UpgradeState,
    upstream: &ProjectionSource,
    files: &FileTree,
) -> Result<UpgradePlan, UpgradeError> {
    let snapshot = current.projection()?;
    validate_file_paths(files)?;
    validate_source(upstream, files)?;
    if snapshot.source.package != upstream.package {
        return Err(UpgradeError::Integrity(
            "upstream package differs from the install".into(),
        ));
    }
    let local_hashes = hashes(&current.files);
    let drift = path_union([&snapshot.installed_files, &local_hashes])
        .into_iter()
        .filter_map(|path| {
            let installed = snapshot.installed_files.get(path);
            let local = local_hashes.get(path);
            (installed != local).then(|| FileDrift {
                path: path.to_owned(),
                installed_sha256: installed.cloned(),
                local_sha256: local.cloned(),
            })
        })
        .collect();
    if snapshot.source == *upstream && current.base != *files {
        return Err(UpgradeError::Integrity(
            "different base bytes for the same upstream revision".into(),
        ));
    }
    let mut plan = UpgradePlan {
        source: upstream.clone(),
        before: current.clone(),
        after: current.clone(),
        drift,
        files: Vec::new(),
        input_digest: None,
    };
    if snapshot.source == *upstream {
        return Ok(plan);
    }
    let mut output = FileTree::new();
    for path in path_union([&current.base, &current.files, files]) {
        let base = current.base.get(path);
        let local = current.files.get(path);
        let remote = files.get(path);
        let mut report = FileUpgrade {
            path: path.into(),
            base_sha256: snapshot
                .base_files
                .get(path)
                .map(|file| file.sha256.clone()),
            before_sha256: local_hashes.get(path).cloned(),
            upstream_sha256: remote.map(|bytes| sha256(bytes)),
            after_sha256: None,
            local_changes: Vec::new(),
            upstream_changes: Vec::new(),
            conflicts: Vec::new(),
        };
        let merged = merge_file(path, [base, local, remote], &mut report)?;
        if let Some(bytes) = merged {
            report.after_sha256 = Some(sha256(&bytes));
            output.insert(path.to_owned(), bytes);
        }
        if base != local || base != remote {
            plan.files.push(report);
        }
    }
    let next = ProjectionSnapshot::capture(upstream.clone(), files, &output, InputSide::Upstream)?;
    let mut lock = ProjectionLock::read(&current.lock)?;
    let address = sha256(&serde_json::to_vec(&next)?);
    let directory = &lock.packages[&upstream.package];
    let generation = format!(".fret-import-{address}");
    let directory = directory
        .rsplit_once('/')
        .map_or(generation.clone(), |(parent, _)| {
            format!("{parent}/{generation}")
        });
    validate_relative_path(&directory)?;
    lock.packages.insert(upstream.package.clone(), directory);
    plan.after = UpgradeState::pin(lock, next, files.clone(), output)?;
    Ok(plan)
}

fn merge_file(
    path: &str,
    [base, local, upstream]: [Option<&Vec<u8>>; 3],
    report: &mut FileUpgrade,
) -> Result<Option<Vec<u8>>, UpgradeError> {
    if is_fret(path)
        && let (Some(base), Some(local), Some(upstream)) = (base, local, upstream)
        && (base != local || base != upstream)
    {
        let result =
            merge::merge_bytes(base, local, upstream).map_err(|error| UpgradeError::Syntax {
                path: path.into(),
                error,
            })?;
        report.local_changes = result.local_changes;
        report.upstream_changes = result.upstream_changes;
        report.conflicts = result.conflicts;
        return Ok(Some(result.output.into_bytes()));
    }
    if is_fret(path) {
        let delta = |revised: Option<&Vec<u8>>, side| {
            merge::diff_bytes(base.map(Vec::as_slice), revised.map(Vec::as_slice), side).map_err(
                |error| UpgradeError::Syntax {
                    path: path.into(),
                    error,
                },
            )
        };
        if base != local {
            report.local_changes = delta(local, InputSide::Local)?;
        }
        if base != upstream {
            report.upstream_changes = delta(upstream, InputSide::Upstream)?;
        }
    }
    if local == upstream || upstream == base {
        return Ok(local.cloned());
    }
    if local == base {
        return Ok(upstream.cloned());
    }
    let describe = |bytes: Option<&Vec<u8>>| {
        bytes.map(|bytes| {
            if is_fret(path) {
                String::from_utf8(bytes.clone()).unwrap_or_else(|_| sha256(bytes))
            } else {
                sha256(bytes)
            }
        })
    };
    report.conflicts.push(UpgradeConflict {
        address: Vec::new(),
        kind: if local.is_none() || upstream.is_none() {
            ConflictKind::DeleteEdit
        } else if base.is_none() {
            ConflictKind::AddAdd
        } else {
            ConflictKind::EditEdit
        },
        base: describe(base),
        local: describe(local),
        upstream: describe(upstream),
    });
    Ok(local.cloned())
}

/// A staging handle owns only unpublished files and must discard them on drop.
/// `publish` compares `expected` again and makes the replacement visible as one
/// transaction. On error, it must leave the previous image visible.
pub trait UpgradeFs {
    /// Unpublished replacement whose contents are discarded on drop.
    type Stage;

    /// Reads the complete visible installation and its pinned metadata.
    fn read(&self) -> Result<UpgradeState, UpgradeError>;
    /// Creates isolated staging storage for a proposed replacement.
    fn stage(&mut self, replacement: &UpgradeState) -> io::Result<Self::Stage>;
    /// Stores exact bytes at a relative path in the unpublished stage.
    fn write(&mut self, stage: &mut Self::Stage, path: &str, bytes: &[u8]) -> io::Result<()>;
    /// Reads back all staged files for comparison with the candidate.
    fn read_stage(&self, stage: &Self::Stage) -> io::Result<FileTree>;
    /// Rechecks the expected state and atomically publishes the verified replacement.
    fn publish(
        &mut self,
        stage: Self::Stage,
        expected: &UpgradeState,
        replacement: &UpgradeState,
    ) -> Result<(), UpgradeError>;
}

/// Exact rollback image and the published image it is allowed to replace.
/// A host may persist this receipt to make rollback available after restart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpgradeReceipt {
    before: UpgradeState,
    after_sha256: String,
}

impl UpgradeReceipt {
    /// Whether the current installation exactly matches the pre-upgrade image.
    pub fn is_restored(&self, current: &UpgradeState) -> bool {
        current == &self.before
    }
}

/// Stage and compile a self-contained package.
pub fn apply(
    fs: &mut impl UpgradeFs,
    plan: &UpgradePlan,
) -> Result<Option<UpgradeReceipt>, UpgradeError> {
    apply_checked(fs, plan, |source, files| {
        let mut fs = MemoryPackageFs::new();
        for (path, bytes) in files {
            fs.insert_bytes(path, bytes.clone());
        }
        validate_compilation(
            source,
            compile_project(&fs, Path::new(""), |path| path.display().to_string()),
        )
    })
}

/// Stage exact bytes and run package validation before publishing.
pub fn apply_checked(
    fs: &mut impl UpgradeFs,
    plan: &UpgradePlan,
    validate: impl FnOnce(&ProjectionSource, &FileTree) -> Result<(), UpgradeError>,
) -> Result<Option<UpgradeReceipt>, UpgradeError> {
    if plan.conflicts().next().is_some() {
        return Err(UpgradeError::Conflicts);
    }
    let current = fs.read()?;
    if current == plan.after {
        return Ok(None);
    }
    if current != plan.before {
        return Err(UpgradeError::Stale);
    }
    let stage = stage(fs, &plan.after)?;
    let staged = fs.read_stage(&stage)?;
    if staged != plan.after.files {
        return Err(UpgradeError::StageMismatch);
    }
    if !staged.contains_key(&plan.source.entry) {
        return Err(UpgradeError::Validation {
            path: plan.source.entry.clone(),
            message: "the upgraded entry is missing".into(),
        });
    }
    for (path, bytes) in staged.iter().filter(|(path, _)| is_fret(path)) {
        syntax::parse(bytes, InputSide::Local).map_err(|error| UpgradeError::Validation {
            path: path.clone(),
            message: error.to_string(),
        })?;
    }
    validate(&plan.source, &staged)?;
    let receipt = plan.receipt()?;
    fs.publish(stage, &current, &plan.after)?;
    Ok(Some(receipt))
}

/// Restore exact pre-apply bytes without trying to recompile the old local tree.
pub fn rollback(fs: &mut impl UpgradeFs, receipt: &UpgradeReceipt) -> Result<(), UpgradeError> {
    let current = fs.read()?;
    if receipt.is_restored(&current) {
        return Ok(());
    }
    if state_digest(&current)? != receipt.after_sha256
        || current.projection()?.source.package != receipt.before.projection()?.source.package
    {
        return Err(UpgradeError::Stale);
    }
    let stage = stage(fs, &receipt.before)?;
    if fs.read_stage(&stage)? != receipt.before.files {
        return Err(UpgradeError::StageMismatch);
    }
    fs.publish(stage, &current, &receipt.before)
}

fn stage<F: UpgradeFs>(fs: &mut F, state: &UpgradeState) -> Result<F::Stage, UpgradeError> {
    let mut stage = fs.stage(state)?;
    for (path, bytes) in &state.files {
        fs.write(&mut stage, path, bytes)?;
    }
    Ok(stage)
}

fn state_digest(state: &UpgradeState) -> Result<String, serde_json::Error> {
    Ok(sha256(&serde_json::to_vec(&(
        hashes(&state.files),
        sha256(&state.lock),
        sha256(&state.snapshot),
        hashes(&state.base),
    ))?))
}

/// Converts canonical compiler failures into upgrade validation errors.
pub fn validate_compilation(
    source: &ProjectionSource,
    compilation: Option<ProjectCompilation>,
) -> Result<(), UpgradeError> {
    let Some(compilation) = compilation else {
        return Err(UpgradeError::Validation {
            path: source.entry.clone(),
            message: "cannot read candidate package".into(),
        });
    };
    if let Some(error) = compilation
        .diagnostics
        .into_iter()
        .find(|item| item.severity == crate::Severity::Error)
    {
        return Err(UpgradeError::Validation {
            message: error.compact(),
            path: error.uri,
        });
    }
    Ok(())
}

fn validate_source(source: &ProjectionSource, files: &FileTree) -> Result<(), UpgradeError> {
    PackageRoots::new()
        .insert(&source.package)
        .map_err(registry_lock::LockReadError::from)?;
    validate_relative_path(&source.entry)?;
    if source.version.trim().is_empty()
        || source.revision.trim().is_empty()
        || !is_fret(&source.entry)
        || !files.contains_key(&source.entry)
    {
        return Err(UpgradeError::Integrity(
            "projection needs a version, revision, and .fret entry".into(),
        ));
    }
    Ok(())
}

fn base_metadata(
    files: &FileTree,
    side: InputSide,
) -> Result<BTreeMap<String, BaseFileSnapshot>, UpgradeError> {
    files
        .iter()
        .map(|(path, bytes)| {
            let cst = if is_fret(path) {
                let parsed = syntax::parse(bytes, side).map_err(|error| UpgradeError::Syntax {
                    path: path.clone(),
                    error,
                })?;
                Some(CstSnapshot {
                    grammar_revision: 1,
                    syntax_sha256: syntax::digest(&parsed.root()),
                })
            } else {
                None
            };
            Ok((
                path.clone(),
                BaseFileSnapshot {
                    sha256: sha256(bytes),
                    cst,
                },
            ))
        })
        .collect()
}

fn hashes(files: &FileTree) -> BTreeMap<String, String> {
    files
        .iter()
        .map(|(path, bytes)| (path.clone(), sha256(bytes)))
        .collect()
}

fn path_union<V, const N: usize>(trees: [&BTreeMap<String, V>; N]) -> BTreeSet<&str> {
    trees
        .into_iter()
        .flat_map(|tree| tree.keys().map(String::as_str))
        .collect()
}

fn is_fret(path: &str) -> bool {
    path.rsplit_once('.')
        .is_some_and(|(_, extension)| extension.eq_ignore_ascii_case("fret"))
}

fn validate_file_paths(tree: &FileTree) -> Result<(), UpgradeError> {
    validate_paths(tree.keys().map(String::as_str))
}

fn validate_paths<'a>(paths: impl Iterator<Item = &'a str>) -> Result<(), UpgradeError> {
    let mut seen = BTreeMap::new();
    for path in paths {
        validate_relative_path(path)?;
        for end in path
            .match_indices('/')
            .map(|(end, _)| end)
            .chain([path.len()])
        {
            let prefix = &path[..end];
            let file = end == path.len();
            if let Some((previous, previous_file)) =
                seen.insert(prefix.to_lowercase(), (prefix, file))
                && (previous != prefix || previous_file || file)
            {
                return Err(UpgradeError::Integrity(format!(
                    "file paths collide at {prefix:?} and {previous:?}"
                )));
            }
        }
    }
    Ok(())
}
