//! Snapshot-bound completion batches. Budget wire strings before typed decoding or expansion.
use crate::{LspClientError, LspRequestContext, codec};
use fret_editor_core::{DocumentKey, Rope, RopeId, StoreId};
use ls_types::{CompletionItem, CompletionTextEdit};
use serde_json::Value;
use std::sync::Weak;

/// Maximum menu rows ingested from a single provider response.
pub const MAX_COMPLETION_ITEMS: usize = 1024;
/// Aggregate UTF-8 bytes of all raw strings in a completion response.
pub const MAX_COMPLETION_BYTES: usize = 8 * 1024 * 1024;

/// Maximum aggregate JSON values, including empty containers and numbers.
pub const MAX_COMPLETION_NODES: usize = 131_072;

/// Raw, validated candidates belonging to one editor snapshot.
#[derive(Debug)]
pub struct CompletionBatch {
    pub(crate) items: Vec<CompletionItem>,
    // Only edits occupy space, in primary/replace/additional wire order.
    #[cfg(feature = "editor-view")]
    pub(crate) ranges: Vec<std::ops::Range<usize>>,
    pub(crate) store: StoreId,
    pub(crate) key: DocumentKey,
    pub(crate) uri: ls_types::Uri,
    pub(crate) connection_gen: u64,
    pub(crate) open_gen: u64,
    pub(crate) provider_gen: u64,
    pub(crate) request_id: crate::JsonRpcId,
    pub(crate) authority: Weak<()>,
    pub(crate) request_byte: usize,
    pub(crate) revision: u64,
    pub(crate) rope_id: RopeId,
}
impl std::ops::Deref for CompletionBatch {
    type Target = [CompletionItem];
    fn deref(&self) -> &Self::Target {
        &self.items
    }
}
impl CompletionBatch {
    /// Strictly decoded request position in the original snapshot.
    pub fn request_byte(&self) -> usize {
        self.request_byte
    }
    /// Document revision at request time.
    pub fn revision(&self) -> u64 {
        self.revision
    }
    /// Persistent snapshot underlying all validated ranges.
    pub fn rope_id(&self) -> RopeId {
        self.rope_id
    }
    pub(crate) fn decode(
        mut value: Value,
        ctx: &LspRequestContext,
        authority: Weak<()>,
    ) -> Result<Self, LspClientError> {
        fn charge(v: &Value, left: &mut usize, nodes: &mut usize) -> Option<()> {
            *nodes = nodes.checked_sub(1)?;
            match v {
                Value::String(s) => *left = left.checked_sub(s.len())?,
                Value::Array(a) => {
                    for child in a {
                        charge(child, left, nodes)?;
                    }
                }
                Value::Object(o) => {
                    for (key, child) in o {
                        *left = left.checked_sub(key.len())?;
                        charge(child, left, nodes)?;
                    }
                }
                _ => (),
            }
            Some(())
        }
        if value.is_object() {
            value = value["items"].take();
        }
        let rows = value.as_array_mut().ok_or(LspClientError::InvalidEdit)?;
        let mut left = MAX_COMPLETION_BYTES;
        let mut nodes = MAX_COMPLETION_NODES;
        let count = rows
            .iter()
            .take(MAX_COMPLETION_ITEMS)
            .take_while(|v| charge(v, &mut left, &mut nodes).is_some())
            .count();
        rows.truncate(count);
        let items: Vec<CompletionItem> = serde_json::from_value(value)?;
        let request_byte = ctx.request_byte().ok_or(LspClientError::InvalidEdit)?;
        #[cfg(feature = "editor-view")]
        let mut ranges = Vec::new();
        for item in &items {
            validate_completion(&ctx.base_rope_snapshot, item, request_byte, |_range| {
                #[cfg(feature = "editor-view")]
                ranges.push(_range);
            })
            .ok_or(LspClientError::InvalidEdit)?;
        }
        Ok(Self {
            items,
            #[cfg(feature = "editor-view")]
            ranges,
            store: ctx.store,
            key: ctx.doc_key,
            uri: ctx.uri.clone(),
            connection_gen: ctx.connection_gen,
            open_gen: ctx.open_gen,
            provider_gen: ctx.provider_gen,
            request_id: ctx.request_id.clone(),
            authority,
            request_byte,
            revision: ctx.revision,
            rope_id: ctx.base_rope_snapshot.id(),
        })
    }
}

fn validate_completion(
    rope: &Rope,
    item: &CompletionItem,
    at: usize,
    mut record: impl FnMut(std::ops::Range<usize>),
) -> Option<()> {
    let mut primary_range = |r: ls_types::Range| {
        let bytes = codec::write_range(rope, r)?;
        record(bytes.clone());
        (r.start.line == r.end.line && (bytes.start..=bytes.end).contains(&at)).then_some(bytes)
    };
    let primary = match &item.text_edit {
        Some(CompletionTextEdit::Edit(e)) => Some(primary_range(e.range)?),
        Some(CompletionTextEdit::InsertAndReplace(e)) => {
            if e.insert.start != e.replace.start || e.insert.end > e.replace.end {
                return None;
            }
            primary_range(e.insert)?;
            Some(primary_range(e.replace)?)
        }
        None => None,
    };
    // Completion edits have stricter disjointness than general TextEdit arrays.
    let mut ranges = item
        .additional_text_edits
        .iter()
        .flatten()
        .map(|e| codec::write_range(rope, e.range).inspect(|range| record(range.clone())))
        .collect::<Option<Vec<_>>>()?;
    ranges.extend(primary);
    ranges.sort_unstable_by_key(|r| r.start);
    ranges
        .windows(2)
        .all(|p| p[0].start != p[1].start && p[0].end <= p[1].start)
        .then_some(())
}
