use fret_base::{BaseRuntime, DraftPhase, EditKey, PartId, WriteOutcome};
use fret_core::{EditPhase, InputEvent, InputResponse, NodeId, UiAction, UiTree, UiValue};
use fret_data::{
    DataStore, PathId, WriterAuthority, frame::PublishedAction, runtime::MountedBundle,
};

#[cfg(feature = "color")]
use crate::ColorEditTarget;
use crate::{
    DocumentEdit, EditHistory, InspectorAction, InspectorController, InspectorDocument,
    InspectorParts, InspectorSkinError, InspectorTargets, ReflectedDocument,
    document::DocumentSink, transaction::rejection,
};

/// A mounted reflection inspector with projected write settlement and document history.
///
/// The caller owns the targets, history, and frame publication. This session keeps the
/// controller and the mount together so receipts can be resolved against their live row bindings.
#[derive(Debug)]
pub struct InspectorSession {
    mount: MountedBundle,
    parts: InspectorParts,
    controller: InspectorController,
    #[cfg(feature = "asset")]
    last_catalog_revision: Option<u64>,
    #[cfg(feature = "asset")]
    catalog_identity: Option<std::sync::Arc<()>>,
    pending_axes: Vec<(EditKey, PathId)>,
}

impl InspectorSession {
    /// Attaches a configured controller to the inspector root in an existing mount.
    pub fn attach(
        tree: &UiTree,
        store: &mut DataStore,
        mount: MountedBundle,
        root: NodeId,
        controller: InspectorController,
    ) -> Result<Self, InspectorSkinError> {
        let parts = InspectorParts::attach(tree, store, &mount, root)?;
        store.register_transactional_row_source(&mount, parts.rows);
        Ok(Self {
            mount,
            parts,
            controller,
            pending_axes: Vec::new(),
            #[cfg(feature = "asset")]
            last_catalog_revision: None,
            #[cfg(feature = "asset")]
            catalog_identity: None,
        })
    }

    /// Borrows the live bundle backing the inspector skin.
    pub fn mount(&self) -> &MountedBundle {
        &self.mount
    }

    /// Borrows the mount for frame publication or in-place reload.
    pub fn mount_mut(&mut self) -> &mut MountedBundle {
        &mut self.mount
    }

    /// Borrows the validated part and port bindings for this session.
    pub fn parts(&self) -> &InspectorParts {
        &self.parts
    }

    /// Borrows the selection, draft, and view state for this inspector.
    pub fn controller(&self) -> &InspectorController {
        &self.controller
    }

    /// Grants exclusive access to update controller state before projecting the skin.
    pub fn controller_mut(&mut self) -> &mut InspectorController {
        &mut self.controller
    }

    #[cfg(feature = "color")]
    pub(crate) fn controller_and_mount(&mut self) -> (&mut InspectorController, &MountedBundle) {
        (&mut self.controller, &self.mount)
    }

    /// Imports reflected values and updates the inspector's target and document command slots.
    pub fn sync_reflection(&mut self, tree: &mut UiTree, targets: &dyn InspectorTargets) {
        self.controller.refresh(targets);
        self.controller
            .sync_command_context(tree, self.parts.root(), targets);
    }

    /// Refreshes the read projection, command context and optional asset inventory.
    pub fn sync_document(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        document: &dyn InspectorDocument,
    ) -> Result<(), InspectorSkinError> {
        self.sync_reflection(tree, document.targets());
        self.publish_document(tree, store, document)
    }

    fn publish_document(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        #[cfg_attr(not(feature = "asset"), allow(unused_variables))]
        document: &dyn InspectorDocument,
    ) -> Result<(), InspectorSkinError> {
        #[cfg(feature = "asset")]
        if let Some(catalog) = document.asset_catalog() {
            return self.publish_with_catalog(tree, store, catalog);
        }
        self.publish(tree, store)
    }

    /// Last inventory version supplied to this session.
    #[cfg(feature = "asset")]
    pub fn last_catalog_revision(&self) -> Option<u64> {
        self.last_catalog_revision
    }

    /// Publish after reflection or inventory changes. Missing IDs stay editable and
    /// survive in the document, even when no reflected value changed this frame.
    #[cfg(feature = "asset")]
    pub fn publish_with_catalog(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        catalog: &crate::asset::AssetCatalog,
    ) -> Result<(), InspectorSkinError> {
        let changed = self.last_catalog_revision != Some(catalog.revision())
            || self
                .catalog_identity
                .as_ref()
                .is_none_or(|id| !std::sync::Arc::ptr_eq(id, catalog.identity()));
        self.controller.sync_assets(catalog, changed);
        if let Err(error) = self.publish(tree, store) {
            self.controller.invalidate_assets();
            return Err(error);
        }
        self.last_catalog_revision = Some(catalog.revision());
        self.catalog_identity = Some(catalog.identity().clone());
        Ok(())
    }

    /// Projects accepted values, drafts, and validation into the authored skin.
    pub fn publish(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
    ) -> Result<(), InspectorSkinError> {
        self.parts
            .publish(&mut self.controller, tree, store, &mut self.mount)
    }

    /// Resolves a current color row against the inspector's captured target selection.
    #[cfg(feature = "color")]
    pub fn color_edit_target(
        &self,
        tree: &UiTree,
        trigger: NodeId,
        row: &str,
    ) -> Option<ColorEditTarget> {
        self.parts
            .color_edit_target(&self.controller, tree, &self.mount, trigger, row)
    }

    /// Keeps the text of a mixed numeric field empty while its scrub carries a relative draft.
    pub fn sync_relative_draft(
        &self,
        tree: &mut UiTree,
        controls: &BaseRuntime,
        event: &InputEvent,
        response: &InputResponse,
    ) -> Result<(), fret_core::TreeError> {
        if let InputEvent::PointerMove { id, .. } = *event
            && let Some(capture) = tree.pointer_capture_for_device(response.pointer_device, id)
            && self.mount.is_live_node(capture.target())
            && let Some(owner) = controls.part_owner(capture.target())
            && owner.part() == PartId("handle")
            && let Some(control) = controls.state(owner.control())
            && control.accepted_value() == &UiValue::Null
            && control.draft_phase() == Some(DraftPhase::Editing)
            && let Some(input) = control.part(PartId("input"))
            && tree
                .text_content(input)
                .is_some_and(|text| !text.as_str().is_empty())
        {
            tree.node_mut(input)?.set_text("")?;
        }
        Ok(())
    }

    /// Applies one published action using reflection and records its canonical edit in history.
    /// `None` means the action was retired or another axis of the gesture still has to commit.
    /// Forward `InspectorAction::Forward` to the application's other action handlers.
    /// Flush the control runtime and mount after a handled action to present the projection.
    pub fn handle_action<T: From<DocumentEdit>>(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        controls: &mut BaseRuntime,
        published: &PublishedAction,
        targets: &mut dyn InspectorTargets,
        history: &mut EditHistory<T>,
    ) -> Result<Option<InspectorAction>, InspectorSkinError> {
        self.handle_action_with_document(
            tree,
            store,
            controls,
            published,
            &mut ReflectedDocument::new(targets, history),
        )
    }

    /// Routes a published action through the host document and settles projected
    /// control receipts after publishing accepted values or retryable drafts.
    pub fn handle_action_with_document(
        &mut self,
        tree: &mut UiTree,
        store: &mut DataStore,
        controls: &mut BaseRuntime,
        published: &PublishedAction,
        document: &mut dyn InspectorDocument,
    ) -> Result<Option<InspectorAction>, InspectorSkinError> {
        self.pending_axes.retain(|(key, _)| {
            controls
                .state(key.control())
                .and_then(|control| control.edit_key())
                == Some(*key)
        });
        if !published.is_deliverable_in(tree) {
            return Ok(None);
        }
        let action = &published.action;
        let receipt = match (action, published.writer) {
            (
                UiAction::SetPath {
                    phase: EditPhase::Commit,
                    ..
                },
                Some(WriterAuthority::ProjectedHostPath { local, host }),
            ) if host == self.parts.rows => {
                controls.edit_key_for_action(action).map(|key| (key, local))
            }
            _ => None,
        };
        let result = self.parts.handle_published_action(
            &mut self.controller,
            tree,
            store,
            &self.mount,
            published,
            &mut DocumentSink(document),
        );
        if let Some(preview) = self.controller.take_live_preview_edit() {
            document.preview_edit(&preview);
        }
        if let Some(receipt) = receipt {
            self.pending_axes.push(receipt);
            if self.controller.waiting_for_axes(published) {
                return Ok(None);
            }
        } else if result == InspectorAction::Forward {
            return Ok(Some(result));
        }
        if matches!(result, InspectorAction::Applied(_)) {
            self.sync_reflection(tree, document.targets());
        }
        // Project the canonical values or rejected drafts before acknowledging the controls.
        let publish_result = self.publish_document(tree, store, document);
        if let UiAction::SetPath {
            seat,
            tx,
            phase: EditPhase::Commit | EditPhase::Cancel,
            ..
        } = action
        {
            for (key, path) in self
                .pending_axes
                .extract_if(.., |(key, _)| key.seat() == *seat && key.tx() == tx.0)
            {
                let outcome = if publish_result.is_err() {
                    match &result {
                        InspectorAction::Rejected(issue) => WriteOutcome::Rejected(issue.clone()),
                        _ => WriteOutcome::Rejected(rejection(
                            "edit.publish_failed",
                            "The inspector projection could not be updated",
                        )),
                    }
                } else {
                    match &result {
                        InspectorAction::Applied(_) => {
                            match (store.public_value(path), store.revision(path)) {
                                (Some(canonical), Some(revision)) => WriteOutcome::Accepted {
                                    canonical: canonical.clone(),
                                    revision,
                                },
                                _ => WriteOutcome::Rejected(rejection(
                                    "edit.retired",
                                    "The editor was removed",
                                )),
                            }
                        }
                        InspectorAction::Rejected(issue) => WriteOutcome::Rejected(issue.clone()),
                        InspectorAction::Handled | InspectorAction::Forward => {
                            WriteOutcome::Rejected(rejection(
                                "edit.conflict",
                                "The property edit is no longer current",
                            ))
                        }
                    }
                };
                controls.acknowledge_write(tree, store, key, outcome);
            }
        }
        publish_result?;
        Ok(Some(match result {
            InspectorAction::Forward => InspectorAction::Handled,
            result => result,
        }))
    }
}
