use crate::runtime::MountedBundle;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{Arc, Mutex, PoisonError, Weak},
};

use fret_core::{EventKind, NodeId, OccupantId, TransactionId, UiTree};
use smol_str::SmolStr;

use super::{
    EditorSubmitProvenance, EventRoute, InstanceId,
    text_config::{editor_matches_path, editor_provenance, is_secret_editor},
};
use crate::{DataStore, PathId, PathPrivacy, UiValue, store::StoreId};

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
/// An authorized submit receipt could not be issued or consumed.
#[non_exhaustive]
pub enum SubmitReceiptError {
    #[error("submit route or host grant expired")]
    /// The receipt no longer identifies the latest live draft.
    Expired,
    #[error("submit receipt belongs to a different recipient or transaction")]
    /// The expected identity or transaction differs from the receipt.
    Mismatch,
    #[error("submit transaction was already issued or the receipt was already claimed")]
    /// The receipt has already been consumed.
    Used,
    #[error("too many active grants for this submit route")]
    /// The outstanding submit limit has been reached.
    Capacity,
}

/// A host grant for a live authored submit route and its designated recipient.
#[derive(Debug)]
pub struct SubmitGrant {
    route: SubmitRoute,
    permit: Option<Arc<SubmitPermit>>,
}

/// An opaque, single-use authorization. The draft stays in the store until consumption.
#[derive(Debug)]
pub struct SubmitReceipt {
    permit: Weak<SubmitPermit>,
    tx: TransactionId,
    stamp: SubmitStamp,
    claimed: bool,
}

#[derive(Debug)]
struct SubmitRoute {
    occupant: OccupantId,
    event: EventKind,
    route: EventRoute,
    instance: InstanceId,
    store: StoreId,
    path: PathId,
}

const MAX_PENDING: usize = 32;

#[derive(Debug)]
pub(super) struct SubmitPermit {
    generation: u64,
    occupant: OccupantId,
    editor: Option<EditorSubmitProvenance>,
    path: PathId,
    recipient: SmolStr,
    accepted: Mutex<AcceptedTransactions>,
}

#[derive(Debug, Default)]
struct AcceptedTransactions {
    latest: Option<u64>,
    pending: BTreeMap<u64, SubmitStamp>,
    issued: VecDeque<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SubmitStamp {
    editor: Option<EditorSubmitProvenance>,
    path_revision: u64,
    privacy_generation: u64,
}

impl SubmitPermit {
    pub(super) fn stamp_event(
        &self,
        tree: &UiTree,
        store: &DataStore,
        generation: u64,
        node: NodeId,
    ) -> Option<SubmitStamp> {
        if self.generation != generation
            || self.occupant.node() != node
            || !self.occupant.is_live_in(tree)
            || store.privacy(self.path) != Some(PathPrivacy::Secret)
        {
            return None;
        }
        if let Some(editor) = self.editor
            && editor_provenance(tree, store, editor.editor, self.path) != Some(editor)
        {
            return None;
        }
        Some(SubmitStamp {
            editor: self.editor,
            path_revision: store.revision(self.path)?,
            privacy_generation: store.privacy_generation(),
        })
    }

    pub(super) fn accept(&self, tx: TransactionId, stamp: SubmitStamp) {
        let mut accepted = self.accepted.lock().unwrap_or_else(PoisonError::into_inner);
        if accepted.latest.is_some_and(|latest| latest >= tx.0) {
            return;
        }
        accepted.latest = Some(tx.0);
        if accepted.pending.len() == MAX_PENDING {
            accepted.pending.pop_first();
        }
        accepted.pending.insert(tx.0, stamp);
    }

    fn claim(&self, tx: TransactionId, stamp: SubmitStamp) -> Result<(), SubmitReceiptError> {
        let mut accepted = self.accepted.lock().unwrap_or_else(PoisonError::into_inner);
        if accepted.issued.contains(&tx.0) {
            return Err(SubmitReceiptError::Used);
        }
        if accepted.pending.remove(&tx.0) != Some(stamp) {
            return Err(SubmitReceiptError::Expired);
        }
        if accepted.issued.len() == MAX_PENDING {
            accepted.issued.pop_front();
        }
        accepted.issued.push_back(tx.0);
        Ok(())
    }
}

impl MountedBundle {
    /// Grants the host recipient a submit route for a private draft. Only the host can call this.
    #[allow(clippy::too_many_arguments)]
    pub fn grant_submit(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        node: NodeId,
        event: EventKind,
        path: PathId,
        recipient: impl Into<SmolStr>,
    ) -> Result<SubmitGrant, SubmitReceiptError> {
        let mut editors = self
            .owned_subtree(tree, self.root())
            .filter(|&editor| is_secret_editor(tree, editor));
        let editor = if is_secret_editor(tree, node) {
            Some(node)
        } else if let Some(first) = editors.next() {
            let mut matches = std::iter::once(first)
                .chain(editors)
                .filter(|&editor| editor_matches_path(self, editor, path));
            let editor = matches.next().ok_or(SubmitReceiptError::Expired)?;
            if matches.next().is_some() {
                return Err(SubmitReceiptError::Mismatch);
            }
            Some(editor)
        } else {
            None
        };
        self.grant_submit_route(tree, store, (node, event), editor, path, recipient.into())
    }

    /// Grants submission of a specific retained password editor and its current draft.
    /// The secret path must contain that draft when the grant is issued and used.
    /// Use this when more than one editor can submit to the same host path.
    pub fn grant_editor_submit(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        submit: (NodeId, EventKind),
        (editor, path): (NodeId, PathId),
        recipient: impl Into<SmolStr>,
    ) -> Result<SubmitGrant, SubmitReceiptError> {
        self.grant_submit_route(tree, store, submit, Some(editor), path, recipient.into())
    }

    fn grant_submit_route(
        &self,
        tree: &UiTree,
        store: &mut DataStore,
        (node, event): (NodeId, EventKind),
        editor: Option<NodeId>,
        path: PathId,
        recipient: SmolStr,
    ) -> Result<SubmitGrant, SubmitReceiptError> {
        if !self.owns_live_node(tree, node) {
            return Err(SubmitReceiptError::Expired);
        }
        let route @ EventRoute::Authored(generation) = self
            .event_route(tree, node, &event)
            .ok_or(SubmitReceiptError::Expired)?;
        let occupant = tree.occupant_id(node).ok_or(SubmitReceiptError::Expired)?;
        let editor = editor
            .map(|editor| {
                if !self.owns_live_node(tree, editor) || !editor_matches_path(self, editor, path) {
                    return Err(SubmitReceiptError::Expired);
                }
                tree.occupant_id(editor)
                    .and_then(|editor| editor_provenance(tree, store, editor, path))
                    .ok_or(SubmitReceiptError::Expired)
            })
            .transpose()?;
        let permit = Arc::new(SubmitPermit {
            generation,
            occupant,
            editor,
            path,
            recipient,
            accepted: Mutex::default(),
        });
        let grant = SubmitGrant {
            route: SubmitRoute {
                occupant,
                event,
                route,
                instance: self.instance(node).unwrap_or_else(|| self.root_instance()),
                store: store.id(),
                path,
            },
            permit: Some(permit.clone()),
        };
        grant.stamp(self, tree, store)?;
        store.register_submit(tree, node, &permit)?;
        Ok(grant)
    }
}

impl SubmitGrant {
    /// Returns the editor and revisions recorded by this submit receipt.
    pub fn editor_provenance(&self) -> Option<EditorSubmitProvenance> {
        self.permit.as_ref()?.editor
    }

    /// Revokes the receipt so it can no longer authorize consumption.
    pub fn revoke(&mut self) {
        self.permit = None;
    }

    /// Issues an authorized one-shot receipt for the current submit proposal.
    pub fn issue(
        &mut self,
        mount: &MountedBundle,
        tree: &UiTree,
        store: &mut DataStore,
        tx: TransactionId,
    ) -> Result<SubmitReceipt, SubmitReceiptError> {
        let stamp = self.stamp(mount, tree, store)?;
        let permit = self.permit.as_ref().ok_or(SubmitReceiptError::Expired)?;
        permit.claim(tx, stamp)?;
        Ok(SubmitReceipt {
            permit: Arc::downgrade(permit),
            tx,
            stamp,
            claimed: false,
        })
    }

    /// Consumes the receipt and returns the protected value if provenance still matches.
    pub fn consume<'store>(
        &self,
        receipt: &mut SubmitReceipt,
        mount: &MountedBundle,
        tree: &UiTree,
        store: &'store DataStore,
        recipient: &str,
        tx: TransactionId,
    ) -> Result<&'store UiValue, SubmitReceiptError> {
        if std::mem::replace(&mut receipt.claimed, true) {
            return Err(SubmitReceiptError::Used);
        }
        let permit = self.permit.as_ref().ok_or(SubmitReceiptError::Expired)?;
        if recipient != permit.recipient
            || tx != receipt.tx
            || !receipt.permit.ptr_eq(&Arc::downgrade(permit))
        {
            return Err(SubmitReceiptError::Mismatch);
        }
        if self.stamp(mount, tree, store)? != receipt.stamp {
            return Err(SubmitReceiptError::Expired);
        }
        store
            .get(self.route.path)
            .ok_or(SubmitReceiptError::Expired)
    }

    fn stamp(
        &self,
        mount: &MountedBundle,
        tree: &UiTree,
        store: &DataStore,
    ) -> Result<SubmitStamp, SubmitReceiptError> {
        let route = &self.route;
        let permit = self.permit.as_ref().ok_or(SubmitReceiptError::Expired)?;
        let node = route.occupant.node();
        if mount.ensure_mounted(store).is_err()
            || route.store != store.id()
            || !mount.owns_live_node(tree, node)
            || mount.event_route(tree, node, &route.event) != Some(route.route)
            || mount
                .instance(node)
                .unwrap_or_else(|| mount.root_instance())
                != route.instance
            || permit.editor.is_some_and(|editor| {
                !mount.owns_live_node(tree, editor.editor.node())
                    || !editor_matches_path(mount, editor.editor.node(), route.path)
            })
        {
            return Err(SubmitReceiptError::Expired);
        }
        permit
            .stamp_event(tree, store, permit.generation, node)
            .ok_or(SubmitReceiptError::Expired)
    }
}

impl SubmitReceipt {
    /// Returns the editor provenance associated with this guarded submit.
    pub fn editor_provenance(&self) -> Option<EditorSubmitProvenance> {
        self.stamp.editor
    }
}
