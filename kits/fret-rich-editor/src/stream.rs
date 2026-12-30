use super::*;
use doc::StreamRegion;

/// One contiguous stream. Only published blocks have identities. During IME
/// retain bytes instead of predicting identifiers for speculative transactions.
pub(super) struct RichMarkdownStream {
    region: StreamRegion,
    parent: ParentId,
    anchor_index: usize,
    left: Option<Id>,
    right: Option<Id>,
    stamps: Vec<u64>,
    descendants: Vec<(Id, Id, u64)>,
    live_ids: Vec<Id>,
    revision: u64,
    pub(super) pending: Vec<u8>,
    stable: usize,
    // Prefix sums indexed by the number of stable top-level blocks.
    descendant_ends: Vec<usize>,
    byte_limit: usize,
    finishing: bool,
}
impl RichMarkdownStream {
    fn relocate(&mut self, s: &DocState) -> Result<(), DocError> {
        if self.revision == s.revision() {
            return Ok(());
        }
        let stale = DocError::StalePatch;
        let index = |id| {
            (s.parent_of(id) == Ok(self.parent))
                .then(|| s.sibling_index(id).ok())
                .flatten()
        };
        let count = s.child_count(self.parent).map_err(|_| stale)?;
        if let ParentId::Block(id) = self.parent
            && !s.block_by_id(id)?.kind().container()
        {
            return Err(stale);
        }
        self.anchor_index = if let Some(&id) = self.live_ids.first() {
            index(id).ok_or(stale)?
        } else if let Some(right) = self.right.and_then(index) {
            right
        } else if let Some(left) = self.left.and_then(index) {
            left + 1
        } else if self.left.is_none() {
            0
        } else if self.right.is_none() {
            count
        } else {
            return Err(stale);
        };
        let mut children = self.descendants.iter();
        for (i, (&id, &stamp)) in self.live_ids.iter().zip(&self.stamps).enumerate() {
            if s.child(self.parent, self.anchor_index + i) != Some(id)
                || s.block_by_id(id)?.content_stamp() != stamp
                || !verify_children(s, id, &mut children)?
            {
                return Err(stale);
            }
        }
        if children.next().is_some() {
            return Err(stale);
        }
        self.revision = s.revision();
        Ok(())
    }
}
// A container stamp covers its header only. Check descendants in preorder
// as well so user edits inside a streamed list or table survive finish.
fn verify_children<'a>(
    s: &DocState,
    id: Id,
    expected: &mut impl Iterator<Item = &'a (Id, Id, u64)>,
) -> Result<bool, DocError> {
    for i in 0..s.block_by_id(id)?.child_count() {
        let child = s
            .child(ParentId::Block(id), i)
            .ok_or(DocError::StalePatch)?;
        if expected.next() != Some(&(id, child, s.block_by_id(child)?.content_stamp()))
            || !verify_children(s, child, expected)?
        {
            return Ok(false);
        }
    }
    Ok(true)
}
fn remember_children(
    s: &DocState,
    id: Id,
    stamps: &mut Vec<(Id, Id, u64)>,
) -> Result<(), DocError> {
    for i in 0..s.block_by_id(id)?.child_count() {
        let child = s
            .child(ParentId::Block(id), i)
            .ok_or(DocError::MissingBlock)?;
        stamps.push((id, child, s.block_by_id(child)?.content_stamp()));
        remember_children(s, child, stamps)?;
    }
    Ok(())
}
impl RichEditorView {
    /// Whether a Markdown region is active, including deferred completion.
    pub fn is_streaming_markdown(&self) -> bool {
        self.markdown.is_some()
    }
    /// Discard unpublished bytes and leave previously published blocks in place.
    pub fn cancel_markdown_stream(&mut self) -> bool {
        self.markdown.take().is_some()
    }

    /// Begin an insertion at a sibling gap. Only one Markdown region is active per view.
    pub fn begin_markdown_stream(
        &mut self,
        parent: ParentId,
        anchor_index: usize,
        limits: doc::DecodeLimits,
    ) -> Result<(), DocError> {
        if self.markdown.is_some() {
            return Err(DocError::StalePatch);
        }
        if let ParentId::Block(id) = parent
            && !self.state().block_by_id(id)?.kind().container()
        {
            return Err(DocError::Schema);
        }
        if anchor_index > self.state().child_count(parent)? {
            return Err(DocError::InvalidBoundary);
        }
        self.markdown = Some(RichMarkdownStream {
            region: StreamRegion::new(limits),
            parent,
            anchor_index,
            stamps: vec![],
            descendants: vec![],
            left: anchor_index
                .checked_sub(1)
                .and_then(|i| self.state().child(parent, i)),
            right: self.state().child(parent, anchor_index),
            live_ids: vec![],
            revision: self.state().revision(),
            pending: vec![],
            stable: 0,
            descendant_ends: vec![0],
            byte_limit: limits.max_bytes,
            finishing: false,
        });
        Ok(())
    }
    /// Feed arbitrary UTF-8 fragments. Composition buffers input up to the pending byte limit.
    pub fn push_markdown_stream_bytes(&mut self, bytes: &[u8]) -> Result<(), DocError> {
        self.feed_markdown(bytes, false)
    }
    /// Resolve nonlocal Markdown syntax. During composition publication waits
    /// for the end of the native input batch, like queued text steps.
    pub fn finish_markdown_stream(&mut self) -> Result<(), DocError> {
        self.feed_markdown(&[], true)
    }
    pub(super) fn flush_markdown(&mut self) -> Result<(), DocError> {
        if let Some(m) = &self.markdown
            && (!m.pending.is_empty() || m.finishing)
        {
            self.feed_markdown(&[], m.finishing)?;
        }
        Ok(())
    }
    fn feed_markdown(&mut self, bytes: &[u8], finish: bool) -> Result<(), DocError> {
        if self.markdown.is_none() {
            return Err(DocError::StalePatch);
        }
        self.flush_pending_text();
        if self.ime.stale_queue || (!self.is_composing() && !self.ime.pending.is_empty()) {
            return Err(DocError::StalePatch);
        }
        if self.is_composing() {
            let m = self.markdown.as_mut().ok_or(DocError::StalePatch)?;
            if m.finishing {
                return Err(DocError::StalePatch);
            }
            let bytes_after = m.pending.len().saturating_add(bytes.len());
            if bytes_after > m.byte_limit.saturating_sub(m.region.stats().total_bytes) {
                return Err(DocError::Clipboard);
            }
            if bytes_after
                > self
                    .config
                    .max_pending_bytes
                    .saturating_sub(self.ime.pending_bytes)
            {
                return Err(DocError::CapacityExhausted);
            }
            m.pending.extend_from_slice(bytes);
            m.finishing = finish;
            return Ok(());
        }
        let m = self.markdown.as_mut().ok_or(DocError::StalePatch)?;
        if m.finishing && !finish {
            return Err(DocError::StalePatch);
        }
        m.relocate(self.doc.state())?;
        let mut m = self.markdown.take().ok_or(DocError::StalePatch)?;
        if !m.pending.is_empty() {
            m.pending.extend_from_slice(bytes);
        }
        let input = if m.pending.is_empty() {
            bytes
        } else {
            &m.pending
        };
        let preview = m.region.push_bytes(input)?;
        m.pending.clear();
        if finish {
            let blocks = m.region.finish()?;
            let steps = StreamRegion::reconcile_steps(
                self.state(),
                m.parent,
                m.anchor_index,
                &m.live_ids,
                &blocks,
            );
            if !steps.is_empty() {
                self.queue_or_apply_stream_steps(steps)?;
            }
            return Ok(());
        }
        if preview.change() == doc::StreamChange::Unchanged {
            m.stable = preview.stable_len();
            self.markdown = Some(m);
            return Ok(());
        }
        if let Some(step) = m.live_ids.last().and_then(|id| preview.code_append(*id)) {
            self.queue_or_apply_stream_steps(vec![step])?;
            if let Some((&id, stamp)) = m.live_ids.last().zip(m.stamps.last_mut()) {
                *stamp = self.state().block_by_id(id)?.content_stamp();
            }
        } else {
            let steps = StreamRegion::reconcile_steps(
                self.state(),
                m.parent,
                m.anchor_index + m.stable,
                &m.live_ids[m.stable..],
                &preview.blocks()[m.stable..],
            );
            if !steps.is_empty() {
                self.queue_or_apply_stream_steps(steps)?;
                m.live_ids.truncate(m.stable);
                m.stamps.truncate(m.stable);
                m.descendants.truncate(m.descendant_ends[m.stable]);
                m.descendant_ends.truncate(m.stable + 1);
                for i in m.stable..preview.blocks().len() {
                    let id = self
                        .state()
                        .child(m.parent, m.anchor_index + i)
                        .ok_or(DocError::MissingBlock)?;
                    m.live_ids.push(id);
                    m.stamps.push(self.state().block_by_id(id)?.content_stamp());
                    remember_children(self.state(), id, &mut m.descendants)?;
                    m.descendant_ends.push(m.descendants.len());
                }
            }
        }
        m.stable = preview.stable_len();
        m.revision = self.state().revision();
        self.markdown = Some(m);
        Ok(())
    }
}
