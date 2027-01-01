use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;

use crate::{EditError, Source, TextEdit};

/// Multi-file edit request evaluated against source snapshots.
/// The default empty request leaves every source unchanged.
#[derive(Debug, Default, Deserialize)]
#[non_exhaustive]
#[serde(deny_unknown_fields)]
pub struct SourceEditBatch {
    /// One group of edits per distinct target URI.
    pub files: Vec<FileEdits>,
}

/// Changes to a single revision of a document.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileEdits {
    uri: String,
    version: String,
    edits: Vec<TextEdit>,
}

impl FileEdits {
    /// Groups edits against a single version of a document.
    pub fn new(uri: String, version: String, edits: Vec<TextEdit>) -> Self {
        Self {
            uri,
            version,
            edits,
        }
    }

    /// Logical URI identifying the source snapshot.
    pub fn uri(&self) -> &str {
        &self.uri
    }

    /// SHA-256 of the exact source bytes the offsets refer to.
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Replacements expressed in original source byte offsets.
    pub fn edits(&self) -> &[TextEdit] {
        &self.edits
    }
}

/// Failure planning a complete set of source changes.
#[derive(Debug, thiserror::Error)]
pub enum BatchError {
    /// A target URI occurs more than once.
    #[error("duplicate edit target {0}")]
    Duplicate(String),
    /// A target lacks a supplied source snapshot.
    #[error("edit target {0} has no source snapshot")]
    Missing(String),
    /// A document failed revision or edit validation.
    #[error("{uri}: {error}")]
    Edit {
        /// URI of the rejected document.
        uri: String,
        /// Reason its edits cannot be applied.
        error: EditError,
    },
}

/// Plans a complete batch against caller-supplied snapshots without altering any input.
/// An empty result means the requested edits produced no byte changes.
pub fn plan_source_edits(
    sources: &BTreeMap<String, Source>,
    batch: &SourceEditBatch,
) -> Result<BTreeMap<String, Source>, BatchError> {
    let mut written = BTreeSet::new();
    let mut drafts = BTreeMap::new();
    for file in &batch.files {
        if !written.insert(&file.uri) {
            return Err(BatchError::Duplicate(file.uri.clone()));
        }
        let original = sources
            .get(&file.uri)
            .ok_or_else(|| BatchError::Missing(file.uri.clone()))?;
        let draft = original
            .apply(&file.version, &file.edits)
            .map_err(|error| BatchError::Edit {
                uri: file.uri.clone(),
                error,
            })?;
        if draft.version() != original.version() {
            drafts.insert(file.uri.clone(), draft);
        }
    }
    Ok(drafts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_batch_is_a_no_op() {
        let sources = [(
            "main.fret".to_owned(),
            Source::new("main.fret", "@fret(1)\n"),
        )]
        .into();
        assert!(
            plan_source_edits(&sources, &SourceEditBatch::default())
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn rejects_a_stale_member_after_a_valid_member_without_changing_the_sources() {
        let sources: BTreeMap<_, _> = ["main.fret", "helper.fret"]
            .map(|uri| (uri.to_owned(), Source::new(uri, "@fret(1)\n")))
            .into();
        let batch = SourceEditBatch {
            files: ["main.fret", "helper.fret"]
                .map(|uri| FileEdits {
                    uri: uri.to_owned(),
                    version: if uri == "main.fret" {
                        sources[uri].version().to_owned()
                    } else {
                        String::new()
                    },
                    edits: vec![TextEdit {
                        start: 9,
                        end: 9,
                        replacement: "// draft\n".into(),
                    }],
                })
                .into(),
        };
        assert!(matches!(
            plan_source_edits(&sources, &batch),
            Err(BatchError::Edit {
                error: EditError::Stale,
                ..
            })
        ));
        assert_eq!(sources["main.fret"].text(), "@fret(1)\n");
    }
}
