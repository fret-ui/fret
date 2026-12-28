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
        let mut out = Self::default();
        let mut sections = SectionCursor::new(desc.sections());
        let mut endpoints = desc.map_cursor();
        for chunk in &self.chunks {
            let end = chunk.base + chunk.spans.last().unwrap().end;
            if let Some(base) = sections.map_untouched_chunk(chunk.base, end) {
                out.affects_metrics |= chunk.affects_metrics;
                out.chunks.push(Chunk {
                    base,
                    affects_metrics: chunk.affects_metrics,
                    spans: chunk.spans.clone(),
                });
            } else {
                for s in chunk.spans.iter() {
                    let start = endpoints.map_pos(chunk.base + s.start, MapAssoc::After);
                    let end = endpoints.map_pos(chunk.base + s.end, MapAssoc::Before);
                    if start < end {
                        out.push(HighlightSpan { start, end, ..*s });
                    }
                }
            }
        }
        out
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
