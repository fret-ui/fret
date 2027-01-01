//! Staged text windows. Only the projection pass can consume pending run nodes.
use super::*;
use fret_core::text::{TextA11ySource, TextInputError};
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Debug)]
pub(super) struct Slot {
    pub identity: ExposureIdentity,
    writable: bool,
    revoked: AtomicBool,
    pub adapter: TextA11yAdapter,
    pub parent: AccessId,
    shell: Node,
    pub(super) runs: Nodes,
    touched: bool,
    pub committed: bool,
}

impl Slot {
    fn host(tree: &UiTree, node: NodeId) -> Option<(ExposureIdentity, bool)> {
        let rights = tree.text_capabilities(
            tree.interaction_root(node),
            fret_core::SeatId::PRIMARY,
            node,
        );
        if !rights.can_export() {
            return None;
        }
        let opening = tree.containing_opening(tree.interaction_root(node), node);
        Some((
            ExposureIdentity::current(tree, node, opening, tree.semantic_flags(node))?,
            rights.can_edit(),
        ))
    }
    pub fn current(&self, tree: &UiTree, node: NodeId) -> bool {
        // Action routing borrows the adapter. Once a live check fails, restoring
        // the host flags cannot resurrect the original action addresses.
        if Self::host(tree, node) != Some((self.identity, self.writable)) {
            self.revoked.store(true, Ordering::Relaxed);
        }
        !self.revoked.load(Ordering::Relaxed)
    }
    pub fn graft(
        &mut self,
        node: &mut Node,
        children: &mut Vec<AccessId>,
        origin: Rect,
        out: &mut Nodes,
    ) {
        let shell = &self.shell;
        node.set_role(shell.role());
        node.clear_value();
        node.clear_text_selection();
        if let Some(selection) = shell.text_selection() {
            node.set_text_selection(*selection);
        }
        if !self.writable || shell.is_read_only() {
            node.set_read_only();
        }
        for action in [
            Action::SetTextSelection,
            Action::ReplaceSelectedText,
            Action::SetValue,
        ] {
            node.remove_action(action);
            if shell.supports_action(action) && !node.is_disabled() && !node.is_read_only() {
                node.add_action(action);
            }
        }
        if !node.is_disabled() {
            node.add_action(Action::ScrollIntoView);
        }
        children.extend_from_slice(shell.children());
        // Source geometry is surface-local. The retained slot already carries the host transform.
        if self.committed {
            return;
        }
        self.committed = true;
        for (id, mut run) in self.runs.iter().cloned() {
            if let Some(mut b) = run.bounds() {
                b.x0 -= f64::from(origin.x);
                b.x1 -= f64::from(origin.x);
                b.y0 -= f64::from(origin.y);
                b.y1 -= f64::from(origin.y);
                run.set_bounds(b);
            }
            out.push((id, run));
        }
    }
}

impl Accessibility {
    /// Start a complete list of custom text slots for this surface.
    pub fn begin_custom_text_publish(&mut self, tree: &UiTree, root: NodeId, tree_id: TreeId) {
        // Consumed runs only exist in the original consumer. Node IDs can recur in other trees.
        if !self.presents(tree, root, tree_id) {
            self.custom.clear();
            self.custom_dirty.clear();
        }
        for slot in self.custom.values_mut() {
            slot.touched = false;
        }
    }

    /// Reuse an unchanged window. The caller must also check geometry and scroll changes.
    pub fn retain_custom_text(
        &mut self,
        tree: &UiTree,
        node: NodeId,
        source: &dyn TextA11ySource,
    ) -> bool {
        // Interrupted subtree delivery rebuilds from scratch, including consumed runs.
        if self.cursor.is_none() {
            return false;
        }
        let Some(slot) = self.custom.get_mut(&node) else {
            return false;
        };
        if !slot.current(tree, node) {
            self.clear_custom_text(node);
            return false;
        }
        if !slot.adapter.matches(source) {
            return false;
        }
        slot.touched = true;
        true
    }

    /// Stage a bounded text window for a retained leaf. A malformed source revokes its slot.
    pub fn publish_custom_text(
        &mut self,
        tree: &UiTree,
        node: NodeId,
        source: &dyn TextA11ySource,
    ) -> Result<(), TextInputError> {
        self.custom_dirty.insert(node);
        let previous = self.custom.remove(&node);
        let Some((identity, writable)) = Slot::host(tree, node) else {
            return Ok(());
        };
        let mut adapter = previous
            .filter(|slot| {
                !slot.revoked.load(Ordering::Relaxed)
                    && slot.identity == identity
                    && slot.writable == writable
            })
            .map(|slot| slot.adapter)
            .unwrap_or_default();
        let projection = adapter.publish(source)?;
        let mut nodes = projection.into_nodes().into_iter();
        let (parent, shell) = nodes.next().expect("text window has a parent");
        self.custom.insert(
            node,
            Slot {
                identity,
                writable,
                adapter,
                revoked: AtomicBool::new(false),
                parent,
                shell,
                runs: nodes.collect(),
                touched: true,
                committed: false,
            },
        );
        Ok(())
    }

    /// Revoke a slot and restore the retained semantics on the next accepted update.
    pub fn clear_custom_text(&mut self, node: NodeId) {
        if self.custom.remove(&node).is_some() {
            self.custom_dirty.insert(node);
        }
    }

    /// Retire slots absent from the latest publication.
    pub fn finish_custom_text_publish(&mut self) {
        self.custom.retain(|id, slot| {
            if !slot.touched {
                self.custom_dirty.insert(*id);
            }
            slot.touched
        });
    }
}
