//! Sorted, disjoint token chunks with absolute bases and relative spans.
use super::{Arc, ChangeDesc, HighlightSpan, OnceLock};
use crate::{MapAssoc, range_set::SectionCursor};

#[derive(Debug, Clone)]
struct Chunk {
    base: usize,
    affects_metrics: bool,
    spans: Arc<Vec<HighlightSpan>>,
}
#[derive(Debug, Default, Clone)]
pub(super) struct Tokens {
    chunks: Vec<Chunk>,
    pub(super) affects_metrics: bool,
    flat: OnceLock<Arc<[HighlightSpan]>>,
}
impl PartialEq for Tokens {
    fn eq(&self, other: &Self) -> bool {
        self.iter().eq(other.iter())
    }
}
impl Eq for Tokens {}
impl Tokens {
    pub(super) fn push(&mut self, mut span: HighlightSpan) {
        if self
            .chunks
            .last()
            .is_none_or(|c| c.spans.len() == 128 || Arc::strong_count(&c.spans) > 1)
        {
            self.chunks.push(Chunk {
                base: span.start,
                affects_metrics: false,
                spans: Arc::new(Vec::new()),
            });
        }
        let chunk = self.chunks.last_mut().unwrap();
        chunk.affects_metrics |= span.style == crate::StyleClass::MetricAffecting;
        self.affects_metrics |= chunk.affects_metrics;
        span.start -= chunk.base;
        span.end -= chunk.base;
        Arc::make_mut(&mut chunk.spans).push(span);
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = HighlightSpan> + '_ {
        self.chunks.iter().flat_map(|c| {
            c.spans.iter().map(|s| HighlightSpan {
                start: c.base + s.start,
                end: c.base + s.end,
                ..*s
            })
        })
    }
    pub(super) fn in_range(
        &self,
        range: std::ops::Range<usize>,
    ) -> impl Iterator<Item = HighlightSpan> + '_ {
        let first = self
            .chunks
            .partition_point(|c| c.base + c.spans.last().unwrap().end <= range.start);
        self.chunks[first..]
            .iter()
            .take_while(move |c| c.base < range.end)
            .flat_map(|c| {
                c.spans.iter().map(|s| HighlightSpan {
                    start: c.base + s.start,
                    end: c.base + s.end,
                    ..*s
                })
            })
            .skip_while(move |s| s.end <= range.start)
            .take_while(move |s| s.start < range.end)
    }
    // Shared chunks contain at most 128 tokens. Charge one step per chunk
    // and copy only the two partial chunks on the edges of a reused range.
    pub(super) async fn reuse(
        &mut self,
        source: &Self,
        bytes: std::ops::Range<usize>,
        meter: &super::Meter,
    ) {
        let first = source
            .chunks
            .partition_point(|c| c.base + c.spans.last().unwrap().end <= bytes.start);
        for c in source.chunks[first..]
            .iter()
            .take_while(|c| c.base < bytes.end)
        {
            meter.work().await;
            if c.base >= bytes.start && c.base + c.spans.last().unwrap().end <= bytes.end {
                self.affects_metrics |= c.affects_metrics;
                self.chunks.push(c.clone());
            } else {
                for span in c.spans.iter() {
                    let start = c.base + span.start;
                    let end = c.base + span.end;
                    if start >= bytes.start && end <= bytes.end {
                        self.push(HighlightSpan {
                            start,
                            end,
                            ..*span
                        });
                    }
                }
            }
        }
    }
    pub(super) fn flat(&self) -> &[HighlightSpan] {
        self.flat.get_or_init(|| self.iter().collect())
    }
    pub(super) fn map(&self, desc: &ChangeDesc) -> Self {
        self.map_budgeted(desc, &mut || true)
            .expect("uninterrupted")
    }
    pub(super) fn map_budgeted(
        &self,
        desc: &ChangeDesc,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Option<Self> {
        let index = crate::ChangeMapIndex::from_desc_budgeted(desc, &mut *checkpoint)?;
        let mut out = Self {
            chunks: Vec::with_capacity(self.chunks.len()),
            affects_metrics: false,
            flat: OnceLock::new(),
        };
        for (i, chunk) in self.chunks.iter().enumerate() {
            if i & 63 == 0 && !checkpoint() {
                return None;
            }
            let end = chunk.base + chunk.spans.last().unwrap().end;
            if !index.touches_range(chunk.base, end) {
                let base = index.map_pos(chunk.base, MapAssoc::After);
                out.affects_metrics |= chunk.affects_metrics;
                out.chunks.push(Chunk {
                    base,
                    affects_metrics: chunk.affects_metrics,
                    spans: chunk.spans.clone(),
                });
            } else {
                for (si, s) in chunk.spans.iter().enumerate() {
                    if si & 63 == 63 && !checkpoint() {
                        return None;
                    }
                    let start = index.map_pos(chunk.base + s.start, MapAssoc::After);
                    let end = index.map_pos(chunk.base + s.end, MapAssoc::Before);
                    if start < end {
                        out.push(HighlightSpan { start, end, ..*s });
                    }
                }
            }
        }
        Some(out)
    }
    pub(super) fn map_in_place(&mut self, desc: &ChangeDesc) {
        let Some(first_change) = desc.iter_changed_ranges().next() else {
            return;
        };
        let start_idx = self
            .chunks
            .partition_point(|c| c.base + c.spans.last().unwrap().end < first_change.old_from);
        if start_idx >= self.chunks.len() {
            return;
        }
        self.flat = OnceLock::new();
        let mut sections = SectionCursor::new(desc.sections());
        let mut endpoints = desc.map_cursor();
        let mut write = start_idx;
        let mut rebuilt_any = false;
        for read in start_idx..self.chunks.len() {
            let base = self.chunks[read].base;
            let end = base + self.chunks[read].spans.last().unwrap().end;
            if let Some(new_base) = sections.map_untouched_chunk(base, end) {
                self.chunks[read].base = new_base;
                if write != read {
                    self.chunks.swap(write, read);
                }
                write += 1;
            } else {
                rebuilt_any = true;
                let spans = Arc::make_mut(&mut self.chunks[read].spans);
                let mut new_base = None;
                let mut affects_metrics = false;
                let mut out_len = 0;
                for i in 0..spans.len() {
                    let s = spans[i];
                    let start = endpoints.map_pos(base + s.start, MapAssoc::After);
                    let end = endpoints.map_pos(base + s.end, MapAssoc::Before);
                    if start < end {
                        let chunk_base = *new_base.get_or_insert(start);
                        affects_metrics |= s.style == crate::StyleClass::MetricAffecting;
                        spans[out_len] = HighlightSpan {
                            start: start - chunk_base,
                            end: end - chunk_base,
                            ..s
                        };
                        out_len += 1;
                    }
                }
                spans.truncate(out_len);
                if let Some(chunk_base) = new_base {
                    self.chunks[read].base = chunk_base;
                    self.chunks[read].affects_metrics = affects_metrics;
                    if write != read {
                        self.chunks.swap(write, read);
                    }
                    write += 1;
                }
            }
        }
        self.chunks.truncate(write);
        if rebuilt_any && self.affects_metrics {
            self.affects_metrics = self.chunks.iter().any(|c| c.affects_metrics);
        }
    }
    /// Splices `patch` (covering `range`) into `self`, sharing all untouched prefix
    /// and suffix chunks via `Arc::clone`. Returns `Ok(None)` if any existing span crosses
    /// `range.start` or `range.end` or if any patch span escapes `range`, and `Err(())` if
    /// `checkpoint` cancels the operation.
    pub(super) fn splice_budgeted(
        &self,
        range: std::ops::Range<usize>,
        patch: &Self,
        checkpoint: &mut dyn FnMut() -> bool,
    ) -> Result<Option<Self>, ()> {
        if range.start > range.end {
            return Ok(None);
        }
        for (i, s) in patch.iter().enumerate() {
            if i & 63 == 63 && !checkpoint() {
                return Err(());
            }
            if s.start < range.start || s.end > range.end {
                return Ok(None);
            }
        }
        let left_full = self
            .chunks
            .partition_point(|c| c.base + c.spans.last().unwrap().end <= range.start);
        let right_idx = self
            .chunks
            .partition_point(|c| c.base + c.spans.last().unwrap().end <= range.end);
        let right_tail_start = if let Some(c) = self.chunks.get(right_idx)
            && c.base < range.end
        {
            right_idx + 1
        } else {
            right_idx
        };
        let cap =
            left_full + patch.chunks.len() + self.chunks.len().saturating_sub(right_tail_start) + 2;
        let mut out = Self {
            chunks: Vec::with_capacity(cap),
            affects_metrics: false,
            flat: OnceLock::new(),
        };
        for (i, c) in self.chunks[..left_full].iter().enumerate() {
            if i & 63 == 0 && !checkpoint() {
                return Err(());
            }
            out.affects_metrics |= c.affects_metrics;
            out.chunks.push(c.clone());
        }
        if let Some(c) = self.chunks.get(left_full)
            && c.base < range.start
        {
            for s in c.spans.iter() {
                let start = c.base + s.start;
                let end = c.base + s.end;
                if start < range.start && end > range.start {
                    return Ok(None);
                }
                if end <= range.start {
                    out.push(HighlightSpan { start, end, ..*s });
                }
            }
        }
        for (i, c) in patch.chunks.iter().enumerate() {
            if i & 63 == 0 && !checkpoint() {
                return Err(());
            }
            out.affects_metrics |= c.affects_metrics;
            out.chunks.push(c.clone());
        }
        if let Some(c) = self.chunks.get(right_idx)
            && c.base < range.end
        {
            for s in c.spans.iter() {
                let start = c.base + s.start;
                let end = c.base + s.end;
                if start < range.end && end > range.end {
                    return Ok(None);
                }
                if start >= range.end {
                    out.push(HighlightSpan { start, end, ..*s });
                }
            }
        }
        for (i, c) in self.chunks[right_tail_start..].iter().enumerate() {
            if i & 63 == 0 && !checkpoint() {
                return Err(());
            }
            out.affects_metrics |= c.affects_metrics;
            out.chunks.push(c.clone());
        }
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        ChangeSet, FoldRange, FoldTree, Rope, SelectionRange, SelectionSet, TextEdit,
        change::SECTION_VISITS,
    };

    #[test]
    fn batch_mapping_visits_linear_sections_and_shares_distant_chunks() {
        for n in [64, 512, 2048] {
            let old = Rope::from_text(&"x\n".repeat(4 * n));
            let mut folds = FoldTree::default();
            folds.fold_all((0..n).map(|i| FoldRange::new(i, 4 * n - i - 1)));
            let mut cursors = SelectionSet::from_ranges(
                (0..n).map(|i| SelectionRange::new(i * 2 + 1, i * 2)),
                0,
                &old,
            );
            let edits = ChangeSet::from_edits(
                old.len_bytes(),
                (0..n).map(|i| TextEdit::insert(i * 2, "y")),
            )
            .unwrap();
            let mut new = old.clone();
            new.apply_change_set(&edits).unwrap();
            let mut tokens = Tokens::default();
            for i in 0..4 * n {
                tokens.push(HighlightSpan::new(2 * i, 2 * i + 1, Default::default()));
            }
            SECTION_VISITS.with(|v| v.set(0));
            cursors.map_owned_in_place(edits.desc());
            folds.apply_change_desc(&old, &new, edits.desc());
            let mapped = tokens.map(edits.desc());
            let visits = SECTION_VISITS.with(|v| v.get());
            assert!(visits <= 20 * n, "{visits} section visits for {n} edits");
            assert_eq!(mapped.iter().count(), 4 * n);
            assert_eq!(cursors.ranges()[n - 1].head, 3 * n - 2);
            assert_eq!(folds.all_collapsed_ranges_including_nested().count(), n);
            assert!(Arc::ptr_eq(
                &tokens.chunks.last().unwrap().spans,
                &mapped.chunks.last().unwrap().spans
            ));
            folds.apply_edits(&old, &new, edits.desc(), true);
            assert_eq!(folds.all_collapsed_ranges_including_nested().count(), 1);
        }
    }
}
