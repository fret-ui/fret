use super::*;
use fret_editor_core::ChangeSpec;

// Each operation sees its own input and output, including any temporary
// wrapper, sibling or grid created by an earlier operation in this batch.
pub(crate) fn row_delta(
    before: &DocState,
    after: &DocState,
    steps: &[StepMap],
) -> Result<Option<ChangeDesc>> {
    if steps
        .iter()
        .all(|s| matches!(s, StepMap::Text(..) | StepMap::Mark(..)))
    {
        return Ok(None);
    }
    let remove = |s: &DocState, other: &DocState| {
        ChangeDesc::from_edits(
            s.visible_row_count() as usize,
            affected(s, other, steps)
                .into_iter()
                .map(|r| ChangeSpec::replace(r.start, r.end, 0)),
        )
        .map_err(|_| Schema)
    };
    let old = remove(before, after)?;
    let new = remove(after, before)?;
    if old.is_empty() && new.is_empty() {
        return Ok(None);
    }
    Ok(Some(old.compose(&new.invert()).map_err(|_| Schema)?))
}

pub(crate) fn compose_rows(
    current: &mut Option<ChangeDesc>,
    next: Option<ChangeDesc>,
) -> Result<()> {
    if let Some(d) = next {
        *current = Some(if let Some(old) = current {
            old.compose(&d).map_err(|_| Schema)?
        } else {
            d
        });
    }
    Ok(())
}

// Remove the union of affected subtrees in old coordinates, then splice
// them back in final order. Unrelated rows shift lazily inside the index.
fn affected(s: &DocState, other: &DocState, steps: &[StepMap]) -> Vec<Range<usize>> {
    use StepMap::*;
    let mut spans = vec![];
    let add = |spans: &mut Vec<_>, id| {
        if let Ok(r) = s.visible_subtree_rows(id)
            && !r.is_empty()
        {
            spans.push(r)
        }
    };
    for step in steps {
        match step {
            Text(..) | Mark(..) => {}
            InsertSubtree(id, ..) | DeleteSubtree(id, ..) => {
                // Cells have zero rows. A column change invalidates the owner
                // on both sides of the edit, even where the cell is absent.
                let source = if s.block_by_id(*id).is_ok() { s } else { other };
                if let Ok(ParentId::Block(parent)) = source.parent_of(*id)
                    && source
                        .block_by_id(parent)
                        .is_ok_and(|n| *n.kind() == BlockKind::TableRow)
                {
                    add(&mut spans, parent)
                } else {
                    add(&mut spans, *id)
                }
            }
            Move(id) => add(&mut spans, *id),
            Convert(id, _) => {
                let folded = |state: &DocState| {
                    state
                        .block_by_id(*id)
                        .is_ok_and(|n| matches!(n.kind(), BlockKind::Toggle { collapsed: true }))
                };
                if folded(s) != folded(other)
                    && let Ok(r) = s.visible_subtree_rows(*id)
                    && r.len() > 1
                {
                    spans.push(r.start + 1..r.end);
                }
            }
            Split(a, _, b, _) | Join(a, b, ..) => {
                add(&mut spans, *a);
                add(&mut spans, *b)
            }
            Wrap(id, page) | Unwrap(id, page, _) => {
                if s.block_by_id(*id).is_ok() {
                    add(&mut spans, *id)
                } else if let Some(first) = page.child(0)
                    && let Some(last) = page.child(page.child_count() - 1)
                    && let (Ok(a), Ok(b)) =
                        (s.visible_subtree_rows(first), s.visible_subtree_rows(last))
                    && !a.is_empty()
                    && !b.is_empty()
                {
                    // Wrapping preserves the contiguous sibling interval.
                    spans.push(a.start..b.end);
                }
            }
        }
    }
    spans.sort_unstable_by_key(|r| r.start);
    let mut merged: Vec<Range<usize>> = vec![];
    for r in spans {
        if let Some(last) = merged.last_mut()
            && last.end >= r.start
        {
            last.end = last.end.max(r.end)
        } else {
            merged.push(r)
        }
    }
    merged
}
