use super::*;

/// Logical position in an editable block.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct DocPoint {
    pub(crate) block: RichBlockId,
    pub(crate) offset: usize,
}
impl DocPoint {
    /// Stable block identity.
    pub fn block(&self) -> RichBlockId {
        self.block
    }
    /// UTF-8 byte offset, or 0 and 1 around an atomic block.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Construct a point for subsequent validation against a snapshot.
    pub fn new(block: RichBlockId, offset: usize) -> Self {
        Self { block, offset }
    }
}
/// Effect of a single operation on logical coordinates.
#[derive(Debug, Clone)]
pub enum StepMap {
    /// Block and normalized change ranges.
    Text(RichBlockId, ChangeDesc),
    /// Original, byte cut, new sibling and direct child cut.
    Split(RichBlockId, usize, RichBlockId, usize),
    /// Target, absorbed block, byte cut and child cut.
    Join(RichBlockId, RichBlockId, usize, usize),
    /// Detached root, removed identities and surviving gap.
    DeleteSubtree(RichBlockId, Arc<[RichBlockId]>, DocPoint),
    /// Materialized root, owner and sibling slot.
    InsertSubtree(RichBlockId, ParentId, usize),
    /// Stable identity moved intact.
    Move(RichBlockId),
    /// New wrapper and retained child list.
    Wrap(RichBlockId, Arc<OrderPage>),
    /// Retired wrapper, lifted child list and surviving gap.
    Unwrap(RichBlockId, Arc<OrderPage>, DocPoint),
    /// Converted identity and local coordinate transform.
    Convert(RichBlockId, ChangeDesc),
    /// Mark coverage and input length. Points do not move.
    Mark(RichBlockId, Range<usize>, usize),
}
/// Relative coordinate in a removed segment.
#[derive(Debug, Copy, Clone, PartialEq, Eq)]
pub struct RecoverToken {
    pub(crate) step_idx: usize,
    pub(crate) deleted_seg_idx: usize,
    pub(crate) offset_within_deleted_seg: usize,
    pub(crate) structural_source: RichBlockId,
    pub(crate) side: MapAssoc,
}
impl RecoverToken {
    /// Source step.
    pub fn step_idx(&self) -> usize {
        self.step_idx
    }
    /// Source range in that step.
    pub fn deleted_seg_idx(&self) -> usize {
        self.deleted_seg_idx
    }
    /// Local byte displacement, independent of subsequent prefix edits.
    pub fn offset_within_deleted_seg(&self) -> usize {
        self.offset_within_deleted_seg
    }
    /// Original structural identity.
    pub fn structural_source(&self) -> RichBlockId {
        self.structural_source
    }
    /// Associated side.
    pub fn side(&self) -> MapAssoc {
        self.side
    }
}

/// Deletion evidence along a mapped path.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Deletion {
    /// Associated side removed.
    pub deleted: bool,
    /// Left side removed.
    pub deleted_before: bool,
    /// Right side removed.
    pub deleted_after: bool,
    /// Both sides removed by one edit.
    pub deleted_across: bool,
}
/// Final point, accumulated deletion evidence and last unrecovered token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MapResult {
    pub(crate) point: DocPoint,
    pub(crate) flags: Deletion,
    pub(crate) recover: Option<RecoverToken>,
}
impl MapResult {
    /// Transformed endpoint.
    pub fn point(&self) -> DocPoint {
        self.point
    }
    /// Deletion flags.
    pub fn flags(&self) -> Deletion {
        self.flags
    }
    /// Last unrecovered source segment.
    pub fn recover(&self) -> Option<RecoverToken> {
        self.recover
    }
}

impl StepMap {
    /// Transform a point and report deletion independently on either side.
    pub fn map(&self, p: DocPoint, side: MapAssoc) -> MapResult {
        let mut result = MapResult {
            point: p,
            flags: Deletion::default(),
            recover: None,
        };
        let pos = p.offset;
        let token = |i, start| RecoverToken {
            step_idx: 0,
            deleted_seg_idx: i,
            offset_within_deleted_seg: pos - start,
            structural_source: p.block,
            side,
        };
        let detached = |gap| MapResult {
            point: gap,
            flags: Deletion {
                deleted: true,
                deleted_before: true,
                deleted_after: true,
                deleted_across: true,
            },
            recover: Some(token(0, 0)),
        };
        match self {
            Self::Text(id, d) | Self::Convert(id, d) if *id == p.block => {
                result.point.offset = d.map_pos(pos, side);
                for (i, r) in d.iter_changed_ranges().enumerate() {
                    if r.old_from < r.old_to && (r.old_from..=r.old_to).contains(&pos) {
                        let before = pos > r.old_from;
                        let after = pos < r.old_to;
                        let deleted = if side == MapAssoc::Before {
                            before
                        } else {
                            after
                        };
                        result.flags = Deletion {
                            deleted,
                            deleted_before: before,
                            deleted_after: after,
                            deleted_across: before && after,
                        };
                        if deleted {
                            result.recover = Some(token(i, r.old_from))
                        }
                        break;
                    }
                }
            }
            Self::Split(id, cut, into, _)
                if p.block == *id && (pos > *cut || pos == *cut && side == MapAssoc::After) =>
            {
                result.point = DocPoint::new(*into, pos - cut)
            }
            Self::Join(id, removed, cut, _) if p.block == *removed => {
                result.point = DocPoint::new(*id, cut.saturating_add(pos))
            }
            Self::DeleteSubtree(_, ids, gap) if ids.contains(&p.block) => return detached(*gap),
            Self::Unwrap(id, _, gap) if *id == p.block => return detached(*gap),
            _ => {}
        }
        result
    }
}
#[derive(Debug, Clone)]
struct Mirror {
    target: usize,
    segments: Vec<Option<(usize, usize)>>,
}
/// Ordered map chain with explicitly paired restoration steps.
#[derive(Debug, Clone, Default)]
pub struct Mapping {
    pub(crate) steps: Vec<StepMap>,
    mirrors: std::collections::BTreeMap<usize, Mirror>,
}
impl Mapping {
    /// Normalized maps in execution order.
    pub fn steps(&self) -> &[StepMap] {
        &self.steps
    }
    /// Append an edit and return its index.
    pub fn push(&mut self, step: StepMap) -> usize {
        self.steps.push(step);
        self.steps.len() - 1
    }
    fn install_mirror(&mut self, source: usize, mirror: Mirror) -> bool {
        // Several segments of this source may share one target range. A
        // different source cannot claim any part of a previously paired range.
        let claimed: std::collections::HashSet<_> = self
            .mirrors
            .iter()
            .filter(|(index, m)| **index != source && m.target == mirror.target)
            .flat_map(|(_, m)| m.segments.iter().flatten().map(|&(i, _)| i))
            .collect();
        if mirror
            .segments
            .iter()
            .flatten()
            .any(|(i, _)| claimed.contains(i))
        {
            return false;
        }
        self.mirrors.insert(source, mirror);
        true
    }
    /// Pair a deletion with a caller-identified restoration. Prove each range's
    /// target placement through intervening edits, including coalesced gaps.
    /// Failed validation preserves any previous binding for the source.
    pub fn link_mirror(&mut self, source: usize, target: usize) -> bool {
        if source >= target || target >= self.steps.len() {
            return false;
        }
        let (StepMap::Text(id, from), StepMap::Text(dest, to)) =
            (&self.steps[source], &self.steps[target])
        else {
            if let (StepMap::DeleteSubtree(a, ids, _), StepMap::InsertSubtree(b, ..)) =
                (&self.steps[source], &self.steps[target])
                && a == b
            {
                let mut removed: std::collections::HashSet<_> = ids.iter().copied().collect();
                removed.insert(*a);
                let overlaps = |id: &RichBlockId| removed.contains(id);
                for middle in &self.steps[source + 1..target] {
                    let conflict = match middle {
                        StepMap::DeleteSubtree(root, subtree, _) => {
                            overlaps(root) || subtree.iter().any(overlaps)
                        }
                        StepMap::InsertSubtree(root, parent, _) => {
                            overlaps(root) || matches!(parent,ParentId::Block(id) if overlaps(id))
                        }
                        StepMap::Split(from, _, into, _) | StepMap::Join(from, into, _, _) => {
                            overlaps(from) || overlaps(into)
                        }
                        StepMap::Unwrap(id, ..)
                        | StepMap::Wrap(id, ..)
                        | StepMap::Convert(id, _)
                        | StepMap::Move(id)
                        | StepMap::Text(id, _) => overlaps(id),
                        StepMap::Mark(id, ..) => overlaps(id),
                    };
                    if conflict {
                        return false;
                    }
                }
                return self.install_mirror(
                    source,
                    Mirror {
                        target,
                        segments: vec![Some((0, 0))],
                    },
                );
            }
            return false;
        };
        if id != dest {
            return false;
        }
        let ranges: Vec<_> = to.iter_changed_ranges().collect();
        let mut used = vec![0usize; ranges.len()];
        let mut segments = Vec::new();
        let mut valid = true;
        for r in from.iter_changed_ranges() {
            let len = r.old_to - r.old_from;
            let mut gap = r.new_from..r.new_to;
            let mut base = from.new_length();
            let mut proven = true;
            for mid in &self.steps[source + 1..target] {
                match mid {
                    StepMap::Text(block, d) if block == id => {
                        if d.length() != base
                            || d.iter_changed_ranges().any(|e| {
                                e.old_from < gap.end && e.old_to > gap.start
                                    || e.old_from == e.old_to
                                        && (gap.start..=gap.end).contains(&e.old_from)
                            })
                        {
                            proven = false;
                            break;
                        }
                        base = d.new_length();
                        gap = d.map_pos(gap.start, MapAssoc::After)
                            ..d.map_pos(gap.end, MapAssoc::Before);
                        if gap.start > gap.end {
                            proven = false;
                            break;
                        }
                    }
                    StepMap::Text(..)
                    | StepMap::Mark(..)
                    | StepMap::Move(..)
                    | StepMap::InsertSubtree(..) => {}
                    _ => {
                        proven = false;
                        break;
                    }
                }
            }
            let link = ranges
                .iter()
                .position(|t| {
                    proven && base == to.length() && t.old_from == gap.start && t.old_to == gap.end
                })
                .and_then(|i| {
                    let offset = used[i];
                    used[i] = offset.checked_add(len)?;
                    Some((i, offset))
                });
            valid &= link.is_some();
            segments.push(link);
        }
        for link in &mut segments {
            if let Some((i, _)) = *link
                && used[i] != ranges[i].new_to - ranges[i].new_from
            {
                *link = None;
                valid = false
            }
        }
        valid && self.install_mirror(source, Mirror { target, segments })
    }
    fn recover(&self, t: RecoverToken) -> Option<(usize, DocPoint)> {
        let m = self.mirrors.get(&t.step_idx)?;
        let (idx, base) = m.segments[t.deleted_seg_idx]?;
        let point = match &self.steps[m.target] {
            StepMap::Text(id, d) => {
                let r = d.iter_changed_ranges().nth(idx)?;
                DocPoint::new(*id, r.new_from + base + t.offset_within_deleted_seg)
            }
            StepMap::InsertSubtree(..) => {
                DocPoint::new(t.structural_source, t.offset_within_deleted_seg)
            }
            _ => return None,
        };
        Some((m.target + 1, point))
    }
    /// Apply the chain, skipping only proven mirror intervals.
    pub fn map(&self, point: DocPoint, side: MapAssoc) -> MapResult {
        let mut out = MapResult {
            point,
            flags: Deletion::default(),
            recover: None,
        };
        let mut i = 0;
        while i < self.steps.len() {
            let r = self.steps[i].map(out.point, side);
            if let Some(mut t) = r.recover {
                t.step_idx = i;
                if let Some((next, p)) = self.recover(t) {
                    out.recover = None;
                    i = next;
                    out.point = p;
                    continue;
                }
                out.recover = Some(t)
            }
            out.point = r.point;
            out.flags.deleted |= r.flags.deleted;
            out.flags.deleted_before |= r.flags.deleted_before;
            out.flags.deleted_after |= r.flags.deleted_after;
            out.flags.deleted_across |= r.flags.deleted_across;
            i += 1;
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_claim_conflict_preserves_both_existing_bindings() {
        let id = RichBlockId(NonZeroU64::MIN);
        let delete = ChangeSet::from_edits(3, [TextEdit::replace(0, 2, "")]).unwrap();
        let mut mapping = Mapping::default();
        for _ in 0..2 {
            mapping.push(StepMap::Text(id, delete.desc().clone()));
            mapping.push(StepMap::Text(id, delete.desc().invert()));
        }
        assert!(mapping.link_mirror(0, 1));
        assert!(mapping.link_mirror(2, 3));
        // Exercise the claim check independently of the intervening edit proof.
        let claimed = mapping.mirrors[&2].clone();
        assert!(!mapping.install_mirror(0, claimed));
        assert!(!mapping.link_mirror(0, 3));
        assert_eq!(mapping.mirrors[&0].target, 1);
        assert_eq!(mapping.mirrors[&2].target, 3);
        let p = DocPoint::new(id, 1);
        assert_eq!(mapping.map(p, MapAssoc::After).point(), p);
    }
}
