//! Localized accessibility delivery for the InventoryTransfer recipe.
//!
//! Base publishes completed announcements without a control ID. Apply this adapter
//! only to the transfer controller's output on a dedicated surface or during a
//! transfer dispatch. Do not replay its output through UiTree::announce.

use fret_core::{NodeId, UiTree, semantics::LiveAnnouncement};

/// Borrow the current catalog values after the locale update has been flushed.
#[derive(Debug, Clone, Copy)]
pub struct SlotTransferCopy<'a> {
    picked: &'a str,
    rejected: &'a str,
    cancelled: &'a str,
    dropped: &'a str,
    held: &'a str,
}

impl<'a> SlotTransferCopy<'a> {
    /// Read the five messages from the recipe's non-visual copy block.
    pub fn from_recipe(tree: &'a UiTree, root: NodeId) -> Option<Self> {
        let read = |key| {
            let &id = tree
                .children(root)
                .iter()
                .find(|&&id| tree.key(id) == Some(key))?;
            tree.authored_semantics(id)?.label.as_deref()
        };
        Some(Self {
            picked: read("transfer-picked")?,
            rejected: read("transfer-rejected")?,
            cancelled: read("transfer-cancelled")?,
            dropped: read("transfer-dropped")?,
            held: read("transfer-held")?,
        })
    }

    /// Translate in place after a cursor pull, preserving priority and order.
    /// Hosts with their own copy can keep the original delivery path unchanged.
    pub fn localize(self, messages: &mut [LiveAnnouncement]) {
        for message in messages {
            let text = match message.text.as_str() {
                "Item picked up" => self.picked,
                "Drop rejected" => self.rejected,
                "Transfer cancelled" => self.cancelled,
                "Item dropped" => self.dropped,
                _ => continue,
            };
            message.text = text.into();
        }
    }

    /// Translate the picked cell's semantic description for the same adapter.
    pub fn description(self, description: &'a str) -> &'a str {
        match description {
            "Picked up" => self.held,
            "Drop rejected" => self.rejected,
            other => other,
        }
    }
}
