use super::*;
use fret_editor_core::{Document, RopeId};
use std::ops::Range;

/// Source metadata. Coordinates refer to the original hunk snapshot.
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CitationSpec {
    /// Unique within the session.
    pub id: CitationId,
    /// Human-readable source.
    pub title: String,
    /// Opaque locator, never opened by the kit.
    pub uri: String,
    /// Original supporting passage.
    pub excerpt: String,
    /// Nonempty byte range in the base document.
    pub original_range: Range<usize>,
}
impl std::fmt::Debug for CitationSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CitationSpec")
            .field("id", &self.id)
            .field("original_range", &self.original_range)
            .field("title_bytes", &self.title.len())
            .field("uri_bytes", &self.uri.len())
            .field("excerpt_bytes", &self.excerpt.len())
            .finish()
    }
}
impl CitationSpec {
    /// Create a citation with empty descriptive fields.
    pub fn new(id: CitationId, original_range: Range<usize>) -> Self {
        Self {
            id,
            original_range,
            title: String::new(),
            uri: String::new(),
            excerpt: String::new(),
        }
    }
}
/// Current location of an immutable source record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CitationAnchorState {
    /// Live document bytes.
    Live(Range<usize>),
    /// Raw bytes still exist but an endpoint currently splits a CRLF pair.
    BoundarySplit(Range<usize>),
    /// No reliable mapping survives.
    Orphaned,
}
/// Source metadata survives loss of its anchor and resolution of its hunk.
#[derive(Debug)]
pub struct Citation {
    hunk_id: AiHunkId,
    spec: CitationSpec,
    state: CitationAnchorState,
    revision: u64,
    snapshot: RopeId,
}
impl Citation {
    /// Associated edit.
    pub fn hunk_id(&self) -> AiHunkId {
        self.hunk_id
    }
    /// Original metadata and range.
    pub fn spec(&self) -> &CitationSpec {
        &self.spec
    }
    /// Last reconciled position.
    pub fn state(&self) -> &CitationAnchorState {
        &self.state
    }
    pub(crate) fn validate(
        h: &AiHunk,
        spec: &CitationSpec,
        citations: &std::collections::BTreeMap<CitationId, Self>,
    ) -> Result<(), AiError> {
        if citations.contains_key(&spec.id) {
            return Err(AiError::DuplicateCitation(spec.id));
        }
        let r = &spec.original_range;
        if r.is_empty() || !valid_range(h.base_rope(), r) {
            return Err(AiError::InvalidRange);
        }
        Ok(())
    }
    pub(crate) fn from_validated(h: &AiHunk, spec: &CitationSpec) -> Self {
        Self {
            state: CitationAnchorState::Live(spec.original_range.clone()),
            hunk_id: h.id(),
            revision: h.base_revision(),
            snapshot: h.base_rope().id(),
            spec: spec.clone(),
        }
    }
    pub(crate) fn reconcile(&mut self, doc: Option<&Document>) {
        let (CitationAnchorState::Live(r) | CitationAnchorState::BoundarySplit(r)) = &self.state
        else {
            return;
        };
        let mapped = doc.and_then(|d| {
            if d.revision() == self.revision {
                return (d.rope().id() == self.snapshot).then(|| r.clone());
            }
            let log = d.revision_log();
            if !log.matches_snapshot(self.revision, self.snapshot) {
                return None;
            }
            let mut r = r.clone();
            for desc in log.transitions_since(self.revision)? {
                if desc
                    .iter_changed_ranges()
                    .any(|e| e.old_from <= r.start && e.old_to >= r.end)
                {
                    return None;
                }
                let (start, end) = desc.map_range(r.start, r.end, false, false)?;
                r = start..end;
            }
            self.revision = d.revision();
            self.snapshot = d.rope().id();
            Some(r)
        });
        self.state = match mapped {
            Some(r) if doc.is_some_and(|d| valid_range(d.rope(), &r)) => {
                CitationAnchorState::Live(r)
            }
            Some(r) => CitationAnchorState::BoundarySplit(r),
            None => CitationAnchorState::Orphaned,
        };
    }
}
