//! Shared admission for parent-first display runs and repeated keyed rows.
use super::*;
use dirty::Features;

type Seed<'a> = (
    Option<usize>,
    &'a NodeDefaults,
    Option<&'a style::InitialPlan>,
    bool,
);

// The tree transaction is complete before retained ordinals are claimed. Keep
// ownership of *all* roots until the caller has claimed even the final row.
#[must_use]
pub(in crate::runtime::mount) struct DisplayBatch<'a> {
    pub(in crate::runtime::mount) tree: &'a mut UiTree,
    parent: NodeId,
    ids: Vec<NodeId>,
    masks: Vec<u16>,
    next: usize,
}

impl DisplayBatch<'_> {
    pub(in crate::runtime::mount) fn claim(&mut self) -> Result<(NodeId, u16), BundleError> {
        let id = *self.ids.get(self.next).ok_or(rom::INVALID)?;
        let mask = self.masks[self.next % self.masks.len()];
        self.next += 1;
        Ok((id, mask))
    }

    pub(in crate::runtime::mount) fn finish(mut self) -> Result<(), BundleError> {
        if self.next != self.ids.len() {
            return Err(rom::INVALID.into());
        }
        self.ids.clear();
        Ok(())
    }
}

impl Drop for DisplayBatch<'_> {
    fn drop(&mut self) {
        if !self.ids.is_empty() {
            self.ids
                .retain(|&id| self.tree.parent(id) == Some(self.parent));
            let _ = self.tree.remove_child_subtrees(self.parent, &self.ids);
        }
    }
}

impl MountedBundle {
    // Parent offsets are relative to a single copy. A root has no offset.
    pub(in crate::runtime::mount) fn spawn_display_batch<'tree, 'a>(
        &self,
        tree: &'tree mut UiTree,
        parent: NodeId,
        copies: usize,
        seeds: impl ExactSizeIterator<Item = Seed<'a>>,
    ) -> Result<DisplayBatch<'tree>, BundleError> {
        let mut batch = tree
            .begin_subtree_batch(parent, seeds.len())
            .map_err(tree_error)?;
        let mut masks = Vec::with_capacity(seeds.len());
        let mut extras = SmallVec::<[_; 2]>::new();
        for (offset, defaults, initial, item_group) in seeds {
            if defaults.editor.is_some() {
                return Err(rom::INVALID.into());
            }
            let mut mask = 0;
            let (kind, style) = match initial.and_then(|plan| plan.spawn_values(&defaults.kind)) {
                Some(values) => {
                    mask |= Features::SEEDED_STYLE;
                    values
                }
                None => (&defaults.kind, &defaults.style),
            };
            if style.text_color != fret_render::Color::BLACK {
                mask |= Features::TYPOGRAPHY | Features::SEEDED_FOREGROUND;
            }
            let ordinal = batch.spawn_child(offset, kind, style).map_err(tree_error)?;
            if item_group || defaults.semantics.is_some() {
                extras.push((ordinal, item_group, defaults.semantics.as_ref()));
            }
            masks.push(mask);
        }
        let ids = batch.commit_repeated(copies).map_err(tree_error)?;
        let guard = DisplayBatch {
            tree,
            parent,
            ids,
            masks,
            next: 0,
        };
        if !extras.is_empty() {
            for row in guard.ids.chunks_exact(guard.masks.len()) {
                for &(index, group, semantics) in &extras {
                    if let Some(semantics) = semantics {
                        guard
                            .tree
                            .node_mut(row[index])
                            .map_err(tree_error)?
                            .set_semantics(Some(semantics.clone()))
                            .map_err(tree_error)?;
                    }
                    if group {
                        guard.tree.set_item_group(row[index], true);
                    }
                }
            }
        }
        Ok(guard)
    }
}
