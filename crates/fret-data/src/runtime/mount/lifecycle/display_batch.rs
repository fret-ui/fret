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
    tree: &'a mut UiTree,
    parent: NodeId,
    ids: Vec<NodeId>,
    root_offsets: SmallVec<[usize; 2]>,
    masks: Vec<u16>,
    next: usize,
}

impl DisplayBatch<'_> {
    #[cfg(all(test, feature = "source"))]
    pub(in crate::runtime::mount) fn tree(&self) -> &UiTree {
        self.tree
    }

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
        if self.ids.is_empty() {
            return;
        }
        let stride = self.masks.len();
        if stride != 0 {
            let mut attached = Vec::new();
            let mut displaced = Vec::new();
            for row in self.ids.chunks_exact(stride) {
                for &offset in &self.root_offsets {
                    let root = row[offset];
                    if self.tree.parent(root) == Some(self.parent) {
                        attached.push(root);
                    } else if self.tree.kind(root).is_some() {
                        displaced.push(root);
                    }
                }
            }
            if !attached.is_empty()
                && self
                    .tree
                    .remove_child_subtrees(self.parent, &attached)
                    .is_err()
            {
                for root in attached {
                    let _ = self.tree.remove_subtree(root);
                }
            }
            for root in displaced {
                let _ = self.tree.remove_subtree(root);
            }
        }
        for &id in self.ids.iter().rev() {
            if self.tree.kind(id).is_some() {
                let _ = self.tree.remove_subtree(id);
            }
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
        let mut root_offsets = SmallVec::<[usize; 2]>::new();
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
            if offset.is_none() {
                root_offsets.push(ordinal);
            }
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
            root_offsets,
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

#[cfg(all(test, feature = "source"))]
mod tests {
    use super::*;
    use crate::{
        DataStore, UiValue,
        runtime::{BundleMountOptions, FretBundle},
    };

    #[test]
    fn aborted_display_batch_retires_reparented_and_detached_roots() {
        let bundle = FretBundle::compile_single_module(
            r#"@fret(1)
extern readonly items: List<Int>
export component Main() { col { for n in items key n {
    row(w: 40px) { text("item") }
} } }"#,
        )
        .unwrap();
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let items = store.path("items");
        assert!(store.set(items, UiValue::from(vec![UiValue::I64(1)])));
        let mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_extern_paths(&[items]),
            )
            .unwrap();
        let parent = mount.bundle.nodes[0].node;
        let other = tree.spawn(fret_core::NodeKind::Box, fret_core::NodeStyle::default());
        let before_parent = tree.children(parent).to_vec();
        let before_len = tree.len();
        let seeds = (1..3).map(|i| {
            let node = &mount.bundle.nodes[i];
            (
                (i == 2).then_some(0),
                node.defaults.as_ref(),
                node.initial.as_deref(),
                false,
            )
        });
        let (reparented_root, detached_root, detached_child) = {
            let mut batch = mount
                .spawn_display_batch(&mut tree, parent, 3, seeds)
                .unwrap();
            let (root0, _) = batch.claim().unwrap();
            let (child0, _) = batch.claim().unwrap();
            let (root1, _) = batch.claim().unwrap();
            let (child1, _) = batch.claim().unwrap();
            // Simulate a root reparented elsewhere and another root/child detached before abort.
            batch.tree.append_child(other, root0).unwrap();
            batch.tree.detach_subtree(root1).unwrap();
            batch.tree.detach_subtree(child1).unwrap();
            assert_eq!(batch.tree().parent(child0), Some(root0));
            (root0, root1, child1)
        };
        assert_eq!(tree.len(), before_len);
        assert_eq!(tree.children(parent), before_parent);
        assert!(tree.children(other).is_empty());
        assert!(tree.kind(reparented_root).is_none());
        assert!(tree.kind(detached_root).is_none());
        assert!(tree.kind(detached_child).is_none());
    }
}
