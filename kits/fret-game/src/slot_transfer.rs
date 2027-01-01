//! Localized accessibility delivery for the InventoryTransfer recipe.
//!
//! Install recipe copy on the controller after mounting or flushing a locale change.

use fret_base::{BaseRuntime, SlotTransferCopy as ControllerCopy};
use fret_core::{NodeId, UiTree, semantics::LiveAnnouncement};

/// Loads the recipe's current catalog values into its mounted transfer controller.
/// Returns false if the root or a required copy node is missing.
pub fn install_recipe_copy(runtime: &mut BaseRuntime, tree: &mut UiTree, root: NodeId) -> bool {
    let Some(id) = runtime.control(root) else {
        return false;
    };
    let Some(recipe) = SlotTransferCopy::from_recipe(tree, root) else {
        return false;
    };
    let mut copy = ControllerCopy::default();
    copy.picked = recipe.picked.into();
    copy.dropped = recipe.dropped.into();
    copy.cancelled = recipe.cancelled.into();
    copy.rejected = recipe.rejected.into();
    copy.held = recipe.held.into();
    runtime.set_slot_transfer_copy(tree, id, copy)
}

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

    /// Compatibility adapter for a dedicated cursor that still receives the default copy.
    /// Prefer [install_recipe_copy] for per-controller localization before delivery.
    pub fn localize(self, messages: &mut [LiveAnnouncement]) {
        let english = ControllerCopy::default();
        let replacements = [
            (english.picked, self.picked),
            (english.rejected, self.rejected),
            (english.cancelled, self.cancelled),
            (english.dropped, self.dropped),
        ];
        for message in messages {
            if let Some((_, text)) = replacements.iter().find(|(old, _)| *old == message.text()) {
                *message = LiveAnnouncement::new((*text).into(), message.priority());
            }
        }
    }

    /// Compatibility adapter for a picked cell that still projects the default copy.
    pub fn description(self, description: &'a str) -> &'a str {
        let english = ControllerCopy::default();
        if description == english.held.as_str() {
            self.held
        } else if description == english.rejected.as_str() {
            self.rejected
        } else {
            description
        }
    }
}
