use super::{EditorSubmitProvenance, MountedBlueprint};
use crate::store::SecretFieldAttrGrant;
use crate::{DataStore, PathId, PathPrivacy};
use fret_core::{NodeId, OccupantId, UiTree, semantics::SemanticsFlags};

pub(super) fn is_secret_editor(tree: &UiTree, editor: NodeId) -> bool {
    tree.text_edit(editor)
        .is_some_and(|edit| edit.config().is_some())
        && tree.semantic_flags(editor).contains(SemanticsFlags::SECRET)
}

/// An unbound retained password editor can be paired with a host-owned secret path.
/// A bound editor must agree with the host's selected path.
pub(super) fn editor_matches_path(mount: &MountedBlueprint, editor: NodeId, path: PathId) -> bool {
    if let Some(binding) = mount.write_binding(editor, "value") {
        return binding.path == path;
    }
    mount
        .read_binding(editor, "value")
        .is_none_or(|binding| binding.direct_path() == Some(path))
}

pub(super) fn editor_provenance(
    tree: &UiTree,
    store: &DataStore,
    editor: OccupantId,
    path: PathId,
) -> Option<EditorSubmitProvenance> {
    if !editor.is_live_in(tree)
        || !is_secret_editor(tree, editor.node)
        || store.privacy(path) != Some(PathPrivacy::Secret)
    {
        return None;
    }
    let edit = tree.text_edit(editor.node)?;
    if store.secret_str(path)? != edit.draft() {
        return None;
    }
    Some(EditorSubmitProvenance {
        editor,
        draft_revision: edit.content_revision(),
        path_revision: store.revision(path)?,
    })
}

impl DataStore {
    /// Publishes a protected native change without routing the draft through public actions.
    pub fn commit_secret_editor(
        &mut self,
        tree: &UiTree,
        node: NodeId,
    ) -> Option<EditorSubmitProvenance> {
        let path = tree.secret_change_path(node)?;
        let editor = tree.occupant_id(node)?;
        if !is_secret_editor(tree, node) || self.privacy(path) != Some(PathPrivacy::Secret) {
            return None;
        }
        let _ = self.set_secret_str(path, tree.text_edit(node)?.draft());
        editor_provenance(tree, self, editor, path)
    }
}

impl MountedBlueprint {
    /// Issues an explicit host authorization for a single derived public attribute.
    /// The grant follows the editor and projection target's current occupants.
    pub fn authorize_secret_field_attr(
        &self,
        tree: &UiTree,
        store: &DataStore,
        (editor, path): (NodeId, PathId),
        target: NodeId,
        attribute: &str,
    ) -> Option<SecretFieldAttrGrant> {
        if self.ensure_mounted(store).is_err()
            || !self.owns_live_node(tree, editor)
            || !self.owns_live_node(tree, target)
            || !is_secret_editor(tree, editor)
            || !editor_matches_path(self, editor, path)
            || store.privacy(path) != Some(PathPrivacy::Secret)
            || !attribute.starts_with("data-")
        {
            return None;
        }
        Some(store.authorize_field_attr(
            tree.occupant_id(editor)?,
            path,
            tree.occupant_id(target)?,
            attribute,
        ))
    }
}
