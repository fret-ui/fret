//! Cooperative multi-document search over frozen snapshots.
use crate::*;
use std::collections::BTreeMap;

/// Independent scan and publication limits.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct WorkspaceSearchConfig {
    /// Maximum unique documents, including unresolved handles.
    pub max_files: usize,
    /// Maximum deleted UTF-8 bytes retained for undo.
    pub max_replace_deleted_bytes: usize,
    /// Maximum stored hits in one document.
    pub max_matches_per_file: usize,
    /// Maximum stored hits across the workspace.
    pub max_total_matches: usize,
    /// Maximum replacements across the workspace.
    pub max_replace_matches: usize,
    /// Cumulative expanded replacement bytes.
    pub max_replace_output_bytes: usize,
    /// Total regex safety budget per document.
    pub regex_step_budget: usize,
}
impl Default for WorkspaceSearchConfig {
    fn default() -> Self {
        Self {
            max_files: 10_000,
            max_replace_deleted_bytes: DEFAULT_MAX_REPLACE_OUTPUT_BYTES,
            max_matches_per_file: DEFAULT_MAX_INDEXED_MATCHES,
            max_total_matches: DEFAULT_MAX_INDEXED_MATCHES,
            max_replace_matches: DEFAULT_MAX_REPLACE_MATCHES,
            max_replace_output_bytes: DEFAULT_MAX_REPLACE_OUTPUT_BYTES,
            regex_step_budget: DEFAULT_MAX_STEPS,
        }
    }
}
/// Completed document scan, in registration order.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct WorkspaceFileResult {
    doc: DocumentKey,
    base_revision: u64,
    matches: Vec<SearchMatch>,
    outcome: ScanOutcome,
}
impl WorkspaceFileResult {
    /// Document key.
    pub fn doc(&self) -> DocumentKey {
        self.doc
    }
    /// Revision at registration.
    pub fn base_revision(&self) -> u64 {
        self.base_revision
    }
    /// Non-overlapping byte ranges in the frozen snapshot.
    pub fn matches(&self) -> &[SearchMatch] {
        &self.matches
    }
    /// Terminal scanner status.
    pub fn outcome(&self) -> ScanOutcome {
        self.outcome
    }
    /// Some matches may be missing.
    pub fn truncated(&self) -> bool {
        !self.outcome.is_complete()
    }
}
/// Progress of completed files.
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct WorkspaceSearchSummary {
    /// Registered documents.
    pub total_files: usize,
    /// Finished scans.
    pub completed_files: usize,
    /// Documents with indexed hits.
    pub matched_files: usize,
    /// Indexed hits.
    pub total_matches: usize,
    /// A scan or index limit was reached.
    pub truncated: bool,
}
/// Preflighted changes, still subject to store admission.
#[derive(Debug, Default)]
pub struct WorkspaceReplacePlan {
    edits: Vec<(DocumentKey, u64, ChangeSet)>,
    matches: usize,
}
impl WorkspaceReplacePlan {
    /// Document, required revision and canonical changes in registration order.
    pub fn edits(&self) -> &[(DocumentKey, u64, ChangeSet)] {
        &self.edits
    }
    /// Total matches covered by the plan.
    pub fn replaced_matches(&self) -> usize {
        self.matches
    }
    /// Count of affected documents.
    pub fn replaced_files(&self) -> usize {
        self.edits.len()
    }
}
/// Atomic publication receipt. An empty plan has no batch.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct WorkspaceReplaceOutcome {
    /// Group identifier for undo and redo.
    pub batch_id: Option<BatchGroupId>,
    /// Published documents.
    pub replaced_files: usize,
    /// Planned matches in the published batch.
    pub replaced_matches: usize,
    /// Exact store outcomes, including follow-up errors.
    pub outcome: Option<BatchCommitReceipt>,
}
/// Search or store precondition failure before any publication.
#[derive(Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorkspaceReplaceError {
    /// Manual snapshots need an explicit owner for replacement.
    UnboundStore,
    /// Document keys are local to their original store.
    StoreMismatch {
        /// Bound store.
        expected: StoreId,
        /// Supplied store.
        actual: StoreId,
    },
    /// Missing, partial or truncated enumeration.
    Incomplete,
    /// Match count or expanded bytes exceeded the configured budget.
    OutputBudgetExceeded,
    /// Snapshot changed since registration.
    RevisionConflict {
        /// Stale document.
        doc: DocumentKey,
        /// Required revision.
        expected: u64,
        /// Current revision.
        actual: u64,
    },
    /// Document no longer registered in the store.
    DocumentMissing(DocumentKey),
    /// Invalid replacement range or size.
    Change(ChangeError),
    /// Atomic admission failed.
    Batch(BatchCommitError),
}
impl std::fmt::Display for WorkspaceReplaceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for WorkspaceReplaceError {}

/// One compiled query, one resumable scanner and an ordered set of snapshots.
#[derive(Debug)]
pub struct SearchWorkspace {
    over_limit: bool,
    owner: Option<StoreId>,
    total_bytes: u64,
    compiled: CompiledSearchQuery,
    config: WorkspaceSearchConfig,
    files: Vec<(DocumentKey, Rope, u64)>,
    indices: BTreeMap<DocumentKey, usize>,
    missing: std::collections::BTreeSet<DocumentKey>,
    results: Vec<WorkspaceFileResult>,
    current: Option<SearchStepper>,
    summary: WorkspaceSearchSummary,
    total_lines: u64,
    completed_lines: u64,
    completed_bytes: u64,
    progress: (usize, usize),
    used: StepBudget,
}
impl SearchWorkspace {
    /// Compile a workspace query.
    pub fn new(query: SearchQuery, config: WorkspaceSearchConfig) -> Result<Self, RegexError> {
        Ok(Self::with_compiled(
            CompiledSearchQuery::compile(query)?,
            config,
        ))
    }
    /// Reuse an existing program without recompiling it.
    pub fn with_compiled(compiled: CompiledSearchQuery, config: WorkspaceSearchConfig) -> Self {
        Self {
            compiled,
            config,
            over_limit: false,
            owner: None,
            total_bytes: 0,
            files: Vec::new(),
            indices: BTreeMap::new(),
            missing: Default::default(),
            results: Vec::new(),
            current: None,
            summary: Default::default(),
            total_lines: 0,
            completed_lines: 0,
            completed_bytes: 0,
            progress: (0, 0),
            used: StepBudget::new(0, 0, 0),
        }
    }
    /// Capture documents from the store. Missing keys remain tracked for preflight.
    pub fn from_store(
        store: &EditorStore,
        docs: impl IntoIterator<Item = DocumentKey>,
        query: SearchQuery,
        config: WorkspaceSearchConfig,
    ) -> Result<Self, RegexError> {
        let mut search = Self::new(query, config)?;
        search.owner = Some(store.id());
        for doc in docs {
            if !search.admit(doc) {
                break;
            }
            if let Some(d) = store.document(doc) {
                search.add_document(doc, d.rope().clone(), d.revision());
            } else {
                search.missing.insert(doc);
            }
        }
        Ok(search)
    }
    /// Bind manually registered snapshots once. A workspace cannot change owners.
    pub fn bind_store(&mut self, id: StoreId) -> Result<(), WorkspaceReplaceError> {
        let expected = *self.owner.get_or_insert(id);
        if id != expected {
            return Err(WorkspaceReplaceError::StoreMismatch {
                expected,
                actual: id,
            });
        }
        Ok(())
    }
    /// Combined size of registered documents, including shared snapshots.
    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }
    /// Combined logical lines, before conversion to cooperative progress units.
    pub fn total_lines(&self) -> u64 {
        self.total_lines
    }
    /// Combined high-water marks, including partial and truncated scans.
    pub fn scanned_bytes(&self) -> u64 {
        self.completed_bytes.saturating_add(self.progress.1 as u64)
    }
    fn admit(&mut self, doc: DocumentKey) -> bool {
        if self.files.len() + self.missing.len() < self.config.max_files
            || self.indices.contains_key(&doc)
            || self.missing.contains(&doc)
        {
            return true;
        }
        self.over_limit = true;
        self.summary.truncated = true;
        false
    }
    /// Register a frozen snapshot. Replacing a scanned entry invalidates the scan.
    pub fn add_document(&mut self, doc: DocumentKey, rope: Rope, base_revision: u64) {
        if !self.admit(doc) {
            return;
        }
        self.missing.remove(&doc);
        let i = *self.indices.entry(doc).or_insert(self.files.len());
        if let Some((_, old, _)) = self.files.get(i) {
            self.total_lines -= old.line_count() as u64;
            self.total_bytes -= old.len_bytes() as u64;
        }
        self.total_lines = self.total_lines.saturating_add(rope.line_count() as u64);
        self.total_bytes = self.total_bytes.saturating_add(rope.len_bytes() as u64);
        if i == self.files.len() {
            self.files.push((doc, rope, base_revision));
        } else {
            self.files[i] = (doc, rope, base_revision);
            if i <= self.results.len() {
                self.results.clear();
                self.current = None;
                self.summary = WorkspaceSearchSummary {
                    truncated: self.over_limit,
                    ..Default::default()
                };
                self.completed_lines = 0;
                self.completed_bytes = 0;
                self.progress = (0, 0);
            }
        }
        self.summary.total_files = self.files.len();
    }
    /// Shared search program.
    pub fn compiled(&self) -> &CompiledSearchQuery {
        &self.compiled
    }
    /// Completed scans.
    pub fn results(&self) -> &[WorkspaceFileResult] {
        &self.results
    }
    /// Current counts.
    pub fn summary(&self) -> WorkspaceSearchSummary {
        self.summary
    }
    /// Terminal, including a global cap.
    pub fn is_complete(&self) -> bool {
        self.results.len() == self.files.len()
            || self.summary.truncated && self.summary.total_matches >= self.config.max_total_matches
    }
    /// At least one incomplete enumeration.
    pub fn is_truncated(&self) -> bool {
        self.summary.truncated
    }
    /// Exact aggregate charge from the last slice.
    pub fn last_work(&self) -> StepBudget {
        self.used
    }
    /// Advance scans under one shared slice, retaining unfinished work.
    pub fn step(&mut self, budget: StepBudget) -> StepResult<WorkspaceSearchSummary> {
        let mut left = budget;
        while !self.is_complete() && !left.paused() {
            let (doc, rope, revision) = &self.files[self.results.len()];
            let stepper = self
                .current
                .get_or_insert_with(|| SearchStepper::with_compiled(rope, self.compiled.clone()));
            if stepper.finished() {
                stepper.rebind(rope);
            }
            stepper.set_max_indexed_matches(
                self.config
                    .max_matches_per_file
                    .min(self.config.max_total_matches - self.summary.total_matches),
            );
            stepper.set_step_budget(self.config.regex_step_budget);
            let result = stepper.step(left);
            let work = stepper.last_work();
            left.max_lines -= work.max_lines;
            left.max_bytes -= work.max_bytes;
            left.max_steps -= work.max_steps;
            match result {
                StepResult::Yielded {
                    processed_lines,
                    scanned_bytes,
                    ..
                } => {
                    self.progress = (processed_lines, scanned_bytes);
                    break;
                }
                StepResult::Done(outcome) => {
                    let matches = stepper.take_matches();
                    self.summary.total_matches += matches.len();
                    self.summary.completed_files += 1;
                    self.summary.matched_files += usize::from(!matches.is_empty());
                    self.summary.truncated |= !outcome.is_complete();
                    self.results.push(WorkspaceFileResult {
                        doc: *doc,
                        base_revision: *revision,
                        matches,
                        outcome,
                    });
                    self.completed_bytes = self
                        .completed_bytes
                        .saturating_add(stepper.scanned_bytes() as u64);
                    self.completed_lines = self
                        .completed_lines
                        .saturating_add(stepper.processed_lines() as u64);
                    self.progress = (0, 0);
                }
            }
        }
        self.used = StepBudget::new(
            budget.max_lines - left.max_lines,
            budget.max_bytes - left.max_bytes,
            budget.max_steps - left.max_steps,
        );
        if self.is_complete() {
            StepResult::Done(self.summary)
        } else {
            StepResult::Yielded {
                processed_lines: usize::try_from(
                    self.completed_lines.saturating_add(self.progress.0 as u64),
                )
                .unwrap_or(usize::MAX),
                total_lines: usize::try_from(self.total_lines).unwrap_or(usize::MAX),
                scanned_bytes: usize::try_from(self.scanned_bytes()).unwrap_or(usize::MAX),
            }
        }
    }
    /// Validate every snapshot before expanding captures under a cumulative budget.
    pub fn plan_replace_all(
        &self,
        store: &EditorStore,
        replacement: &str,
    ) -> Result<WorkspaceReplacePlan, WorkspaceReplaceError> {
        use WorkspaceReplaceError as E;
        let expected = self.owner.ok_or(E::UnboundStore)?;
        if store.id() != expected {
            return Err(E::StoreMismatch {
                expected,
                actual: store.id(),
            });
        }
        if !self.is_complete() || self.is_truncated() {
            return Err(E::Incomplete);
        }
        if let Some(&doc) = self.missing.first() {
            return Err(E::DocumentMissing(doc));
        }
        let limit = self
            .config
            .max_replace_output_bytes
            .min(MAX_BATCH_EDIT_BYTES);
        let template_limit = if matches!(self.compiled.query(), SearchQuery::Regex { .. }) {
            MAX_TEMPLATE_INSPECTION_BYTES
        } else {
            limit
        };
        if self.summary.total_matches > self.config.max_replace_matches
            || replacement.len() > template_limit
            || self
                .summary
                .total_matches
                .checked_mul(replacement.len())
                .is_none_or(|n| n > template_limit)
        {
            return Err(E::OutputBudgetExceeded);
        }
        for &(doc, ref rope, expected) in &self.files {
            let d = store.document(doc).ok_or(E::DocumentMissing(doc))?;
            if d.revision() != expected || d.rope().id() != rope.id() {
                return Err(E::RevisionConflict {
                    doc,
                    expected,
                    actual: d.revision(),
                });
            }
        }
        let deleted = self
            .results
            .iter()
            .flat_map(|f| &f.matches)
            .try_fold(0usize, |n, m| n.checked_add(m.end - m.start))
            .filter(|&n| n <= self.config.max_replace_deleted_bytes)
            .ok_or(E::OutputBudgetExceeded)?;
        let mut plan = WorkspaceReplacePlan::default();
        let limit = limit.min(
            MAX_BATCH_EDIT_BYTES
                .checked_sub(deleted)
                .ok_or(E::OutputBudgetExceeded)?,
        );
        let mut bytes = limit;
        let mut session = SearchSession::new();
        session.bind_program(self.compiled.clone());
        let mut scratch = RegexScratch::new();
        session.set_step_budget(self.config.regex_step_budget);
        for (file, (_, rope, _)) in self.results.iter().zip(&self.files) {
            if file.matches.is_empty() {
                continue;
            }
            if matches!(self.compiled.query(), SearchQuery::Literal { .. }) {
                let count = file.matches.len();
                let size = replacement
                    .len()
                    .checked_mul(count)
                    .filter(|&n| n <= bytes && n <= MAX_ROPE_BYTES)
                    .ok_or(E::OutputBudgetExceeded)?;
                let changes = ChangeSet::from_edits(
                    rope.len_bytes(),
                    file.matches
                        .iter()
                        .map(|m| TextEdit::replace(m.start, m.end, replacement)),
                )
                .map_err(E::Change)?;
                bytes -= size;
                plan.matches += count;
                plan.edits.push((file.doc, file.base_revision, changes));
                continue;
            }
            session.set_replace_budget(self.config.max_replace_matches - plan.matches, bytes);
            let Some((count, changes)) = session
                .plan_replace_changes_with_scratch(rope, replacement, &mut scratch)
                .map_err(|e| match e {
                    ReplaceError::Change(e) => E::Change(e),
                    ReplaceError::OutputBudgetExceeded => E::OutputBudgetExceeded,
                    _ => E::Incomplete,
                })?
            else {
                return Err(E::Incomplete);
            };
            if count != file.matches.len() {
                return Err(E::Incomplete);
            }
            bytes -= changes.inserted_text().len();
            plan.matches += count;
            if !changes.is_empty() {
                plan.edits.push((file.doc, file.base_revision, changes));
            }
        }
        deleted
            .checked_add(limit - bytes)
            .filter(|&n| n <= MAX_BATCH_EDIT_BYTES)
            .ok_or(E::OutputBudgetExceeded)?;
        Ok(plan)
    }
    /// Submit a single reversible batch, or skip publication for an empty plan.
    pub fn apply_replace_all(
        &self,
        store: &mut EditorStore,
        replacement: &str,
        time_ms: u64,
    ) -> Result<WorkspaceReplaceOutcome, WorkspaceReplaceError> {
        let plan = self.plan_replace_all(store, replacement)?;
        let replaced_files = plan.edits.len();
        if replaced_files == 0 {
            return Ok(Default::default());
        }
        let edits = plan
            .edits
            .into_iter()
            .map(|(doc, rev, changes)| {
                BatchEdit::new(
                    doc,
                    rev,
                    Transaction::new(changes, EditOrigin::UserInput, time_ms)
                        .with_history(HistoryPolicy::RecordSeparate),
                )
            })
            .collect();
        let receipt = store
            .commit_batch_limited(
                edits,
                self.config.max_replace_output_bytes,
                self.config.max_replace_deleted_bytes,
            )
            .map_err(|e| match e {
                BatchCommitError::Rejected(_, TransactionError::BatchBudgetExceeded) => {
                    WorkspaceReplaceError::OutputBudgetExceeded
                }
                other => WorkspaceReplaceError::Batch(other),
            })?;
        Ok(WorkspaceReplaceOutcome {
            batch_id: Some(receipt.batch_id()),
            replaced_files,
            replaced_matches: plan.matches,
            outcome: Some(receipt),
        })
    }
}

#[cfg(test)]
#[test]
fn shared_deletions_are_charged_per_document_before_expansion() {
    let mut store = EditorStore::new();
    let rope = Rope::from_text(&format!(
        "{}{}",
        "a".repeat(65536),
        "b".repeat((1 << 20) - 65536)
    ));
    let keys: Vec<_> = (0..4097)
        .map(|_| store.open_rope(rope.clone(), SettlementMode::Standalone))
        .collect();
    let mut search = SearchWorkspace::from_store(
        &store,
        keys.iter().copied(),
        SearchQuery::literal("a".repeat(65536), Default::default()),
        Default::default(),
    )
    .unwrap();
    // Reuse one real scan of the shared snapshot to isolate preflight from a 4 GiB scan.
    let mut stepper = SearchStepper::with_compiled(&rope, search.compiled().clone());
    assert!(matches!(
        stepper.step(StepBudget::UNLIMITED),
        StepResult::Done(ScanOutcome::Complete)
    ));
    assert_eq!(stepper.matches(), [SearchMatch::new(0, 65536)]);
    for &doc in &keys {
        search.results.push(WorkspaceFileResult {
            doc,
            base_revision: 0,
            matches: stepper.matches().to_vec(),
            outcome: ScanOutcome::Complete,
        });
    }
    search.summary.completed_files = keys.len();
    search.summary.total_matches = keys.len();
    assert_eq!(
        search.apply_replace_all(&mut store, "", 0).unwrap_err(),
        WorkspaceReplaceError::OutputBudgetExceeded
    );
    assert!(
        keys.iter()
            .all(|&k| store.document(k).unwrap().revision() == 0)
    );
}
